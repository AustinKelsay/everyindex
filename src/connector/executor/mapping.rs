//! Owner-selected fields from one installed app. Bind the selection and
//! installation at registration so a profile or mapping edit cannot redirect Sync.
mod document;
mod generate;
pub use generate::{ExecutorPlan, ExecutorPreview, ExecutorSetup};
mod query;
mod table;

use super::{App, ConnectorError, Inventory, LocalFolderConnector, Session, failed, native};
use serde::Deserialize;
use serde_json::{Value, json};

type Result<T> = std::result::Result<T, ConnectorError>;

fn identifier(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

fn apps(session: &mut Session) -> Result<Vec<App>> {
    let apps: Vec<App> = session.call("tools.executor.appManagement.list", json!({}))?;
    Ok(apps
        .into_iter()
        .filter(|a| {
            a.slug != "executor"
                && identifier(&a.slug)
                && a.id.starts_with("app_")
                && identifier(&a.id)
        })
        .collect())
}

fn installed(session: &mut Session, slug: &str) -> Result<App> {
    let mut matching = apps(session)?.into_iter().filter(|app| app.slug == slug);
    match (matching.next(), matching.next()) {
        (Some(app), None) => Ok(app),
        _ => Err(failed("expected one installed Executor app with this slug")),
    }
}

/// Return installed app names or metadata for one app, without reading Items.
pub fn discover(slug: Option<&str>, tables: bool) -> std::result::Result<Value, ConnectorError> {
    let mut session = Session::connect()?;
    let Some(slug) = slug else {
        return Ok(json!(
            apps(&mut session)?
                .into_iter()
                .map(|a| a.slug)
                .collect::<Vec<_>>()
        ));
    };
    let app = installed(&mut session, slug)?;
    if tables {
        table::discover(&mut session, &app)
    } else {
        Ok(json!(query::reads(&mut session, &app)?))
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Mapping {
    Table(table::Table),
    Query(Box<query::Query>),
}

fn mapping_path(name: &str) -> Result<std::path::PathBuf> {
    if !identifier(name) {
        return Err(failed(
            "expected map/NAME with letters, digits, hyphens or underscores",
        ));
    }
    Ok(crate::config::default_config_path()
        .ok_or_else(|| failed("missing Executor mapping directory"))?
        .with_file_name("executor")
        .join(format!("{name}.json")))
}

fn mapping(name: &str) -> Result<(Mapping, String)> {
    let path = mapping_path(name)?;
    let bytes = std::fs::read(path).map_err(|_| {
        failed(format!(
            "cannot read executor/{name}.json in the Everyindex configuration directory"
        ))
    })?;
    let invalid = || {
        failed(
            "invalid Executor mapping. Expected app, table or tool, id and fields. See docs/executor.md",
        )
    };
    let value: Value = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
    let digest = LocalFolderConnector::hash_str(&value.to_string());
    let mapping = serde_json::from_value(value).map_err(|_| invalid())?;
    Ok((mapping, digest))
}

impl Mapping {
    fn app(&self) -> &str {
        match self {
            Self::Table(t) => &t.app,
            Self::Query(q) => &q.app,
        }
    }
}

pub(super) fn resolve(name: &str) -> Result<String> {
    let (mapping, digest) = mapping(name)?;
    let mut session = Session::connect()?;
    let app = installed(&mut session, mapping.app())?;
    match mapping {
        Mapping::Table(t) => t.validate(&mut session, &app)?,
        Mapping::Query(q) => q.validate(&mut session, &app)?,
    }
    let deployment = app
        .host_deployment
        .as_deref()
        .or(app.active_deployment.as_deref());
    Ok(mapped_root(name, &digest, &app.id, deployment))
}

fn mapped_root(name: &str, digest: &str, id: &str, deployment: Option<&str>) -> String {
    match deployment {
        Some(dep) if identifier(dep) => format!("executor://map/{name}/{digest}/{id}@{dep}"),
        _ => format!("executor://map/{name}/{digest}/{id}"),
    }
}

pub(super) fn load(mapped: &str, expected: &str, root: &str) -> Result<Inventory> {
    let (name, pin) = mapped
        .split_once('/')
        .ok_or_else(|| failed("invalid mapped Source"))?;
    let (mapping, digest) = mapping(name)?;
    if digest != pin {
        return Err(failed(
            "Executor mapping changed. Restore it or register a new Source.",
        ));
    }
    let mut session = Session::connect()?;
    let app = installed(&mut session, mapping.app())?;
    let (expected_app, expected_deployment) = match expected.split_once('@') {
        Some((id, dep)) => (id, Some(dep)),
        None => (expected, None),
    };
    if app.id != expected_app {
        return Err(failed(
            "Executor app changed. Restore the original profile or register a new Source.",
        ));
    }
    if let Some(pinned_dep) = expected_deployment {
        let current_dep = app
            .host_deployment
            .as_deref()
            .or(app.active_deployment.as_deref());
        if current_dep != Some(pinned_dep) {
            return Err(failed(
                "Executor app deployment changed since registration. Review and register a new Source.",
            ));
        }
    }
    match mapping {
        Mapping::Table(t) => t.load(&mut session, &app, root),
        Mapping::Query(q) => q.load(session, &app, root),
    }
}

fn validate_id(id: &Value) -> Result<()> {
    if !(id.is_i64() || id.is_u64() || id.as_str().is_some_and(|s| !s.trim().is_empty())) {
        return Err(failed("expected a stable string or integer Item ID"));
    }
    Ok(())
}

fn format_text(fields: Vec<&Value>) -> Result<(String, String)> {
    let parts: Vec<_> = fields
        .into_iter()
        .filter(|v| !v.is_null())
        .map(|v| {
            v.as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| v.to_string())
        })
        .filter(|s| !s.trim().is_empty())
        .collect();
    let title = parts
        .first()
        .ok_or_else(|| failed("mapped Item has no text"))?;
    // Keep the display filename within the filesystem's 255-byte component limit.
    let line = title.lines().next().unwrap_or_default();
    let name =
        crate::interpreter::text::truncate_utf8_to_max_bytes(line.to_owned(), 255 - ".txt".len());
    Ok((
        format!("{}.txt", native::component(&name)),
        parts.join("\n"),
    ))
}

fn raw_id_string(id: &Value) -> String {
    id.as_str()
        .map(str::to_owned)
        .unwrap_or_else(|| id.to_string())
}

fn insert(
    inventory: &mut Inventory,
    app: &str,
    root: &str,
    id: &Value,
    fields: Vec<&Value>,
) -> Result<()> {
    validate_id(id)?;
    let raw_id = raw_id_string(id);
    let locator = format!("{root}/{}", LocalFolderConnector::hash_str(&id.to_string()));
    if inventory.contains(&locator) || inventory.has_executor_ref_id(&raw_id) {
        return Err(failed("duplicate mapped Item ID"));
    }
    let (name, text) = format_text(fields)?;
    inventory.set_executor_ref(locator.clone(), app.to_owned(), raw_id);
    inventory.text(locator, name, text, None, None);
    Ok(())
}
