//! Build proposals from metadata. Only an approved proposal becomes a Source.
mod schema;
use super::{
    App, LocalFolderConnector, Result, Session, failed, identifier, installed, mapped_root,
    mapping_path, query, table,
};
use serde::Serialize;
use serde_json::{Map, Value, json};
use std::{fs, io::Write};

/// Owner-supplied scope for automatic mapping.
#[derive(Default)]
pub struct ExecutorSetup {
    pub app: String,
    pub name: Option<String>,
    pub tool: Option<String>,
    pub sample: bool,
    pub document_tool: Option<String>,
    pub input: Map<String, Value>,
    pub tables: bool,
    pub table: Option<String>,
    pub filter: Map<String, Value>,
}

/// Some apps need permission to read a response before fields can be inferred.
pub enum ExecutorPreview {
    Choices(Vec<ExecutorPlan>),
    Sample {
        tools: Vec<String>,
        hints: Vec<String>,
    },
}

/// A reviewable selection tied to one installation and deployment.
#[derive(Serialize)]
pub struct ExecutorPlan {
    name: String,
    mapping: Value,
    approval: String,
    #[serde(skip)]
    app_id: String,
    #[serde(skip)]
    deployment: Option<String>,
}

impl ExecutorPlan {
    fn new(app: &App, name: &str, mapping: Value) -> Self {
        let approval = LocalFolderConnector::hash_str(
            &json!([
                app.id,
                app.active_deployment,
                app.host_deployment,
                name,
                mapping
            ])
            .to_string(),
        );
        Self {
            name: name.to_owned(),
            mapping,
            approval,
            app_id: app.id.clone(),
            deployment: app
                .host_deployment
                .clone()
                .or_else(|| app.active_deployment.clone()),
        }
    }

    pub fn name(&self) -> &str {
        &self.name
    }
    pub fn mapping(&self) -> &Value {
        &self.mapping
    }
    pub fn approval(&self) -> &str {
        &self.approval
    }
    pub(crate) fn root(&self) -> String {
        mapped_root(
            &self.name,
            &LocalFolderConnector::hash_str(&self.mapping.to_string()),
            &self.app_id,
            self.deployment.as_deref(),
        )
    }

    pub(crate) fn save(&self) -> Result<()> {
        let path = mapping_path(&self.name)?;
        let dir = path.parent().expect("mapping directory");
        fs::create_dir_all(dir)?;
        let mut file = tempfile::NamedTempFile::new_in(dir)?;
        writeln!(
            file,
            "{}",
            serde_json::to_string_pretty(&self.mapping).expect("JSON value")
        )?;
        file.as_file().sync_all()?;
        // Never overwrite a manual mapping or follow an existing link.
        match file.persist_noclobber(&path) {
            Ok(_) => Ok(()),
            Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => {
                if fs::symlink_metadata(&path)?.is_file()
                    && serde_json::from_slice::<Value>(&fs::read(&path)?)
                        .ok()
                        .as_ref()
                        == Some(&self.mapping)
                {
                    return Ok(());
                }
                Err(failed(
                    "Executor mapping already exists. Choose another --name.",
                ))
            }
            Err(e) => Err(e.error.into()),
        }
    }
}

const IDS: &[&str] = &["id", "uuid", "key", "identifier", "guid"];
const TEXT: &[&str] = &[
    "title",
    "name",
    "subject",
    "headline",
    "summary",
    "snippet",
    "description",
    "body",
    "content",
    "text",
    "message",
    "quote",
    "note",
    "notes",
    "from",
    "to",
    "author",
    "status",
    "url",
];

fn select_fields<'a>(
    collection: &str,
    columns: impl Iterator<Item = &'a str>,
) -> Option<(&'a str, Vec<&'a str>)> {
    let columns: Vec<_> = columns.collect();
    let find = |key: &&str| {
        columns
            .iter()
            .copied()
            .find(|c| c.eq_ignore_ascii_case(key))
    };
    let id = IDS.iter().find_map(find).or_else(|| {
        // A files collection can use fileId. An arbitrary *Id may identify
        // a related object shared by several rows, such as their owner.
        let stem = collection.strip_suffix('s').filter(|s| !s.is_empty())?;
        let mut matches = columns.iter().copied().filter(|key| {
            key.strip_suffix("Id")
                .or_else(|| key.strip_suffix("ID"))
                .or_else(|| key.strip_suffix("_id"))
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case(stem))
        });
        let id = matches.next()?;
        matches.next().is_none().then_some(id)
    })?;
    let fields: Vec<_> = TEXT.iter().filter_map(find).collect();
    (!fields.is_empty()).then_some((id, fields))
}

impl ExecutorSetup {
    /// Inspect a trusted installation without creating configuration or a Catalog.
    pub fn preview(&self, approval: Option<&str>) -> Result<ExecutorPreview> {
        let name = self.name.as_deref().unwrap_or(&self.app);
        mapping_path(name)?;
        let mut session = Session::connect()?;
        let app = installed(&mut session, &self.app)?;
        if !self.tables && self.table.is_none() {
            if !self.filter.is_empty() {
                return Err(failed("Use --tables or --table with --filter"));
            }
            return self.queries(&mut session, &app, name, approval);
        }
        if self.tool.is_some()
            || self.document_tool.is_some()
            || self.sample
            || !self.input.is_empty()
        {
            return Err(failed("Use --filter for table selections"));
        }
        let schema = table::discover(&mut session, &app)?;
        let mut choices = Vec::new();
        for (table, cols) in schema.as_object().expect("table schema") {
            let lower = table.to_ascii_lowercase();
            if !identifier(table)
                || self.table.as_ref().is_some_and(|t| t != table)
                || lower.starts_with("apps_")
                || lower.starts_with("cluster_")
                || lower.contains("_fts")
            {
                continue;
            }
            let columns: Vec<_> = cols
                .as_array()
                .expect("columns")
                .iter()
                .filter_map(Value::as_str)
                .collect();
            if !self
                .filter
                .keys()
                .all(|key| identifier(key) && columns.contains(&key.as_str()))
            {
                continue;
            }
            if let Some((id, fields)) = select_fields(table, columns.into_iter()) {
                let mut mapping = json!({"app":app.slug,"table":table,"id":id,"fields":fields});
                if !self.filter.is_empty() {
                    mapping["filter"] = json!(self.filter);
                }
                choices.push(ExecutorPlan::new(&app, name, mapping));
            }
        }
        if choices.is_empty() {
            return Err(failed(
                "No matching table with an ID, text fields and the requested filter columns. Inspect executor discover APP --tables.",
            ));
        }
        Ok(ExecutorPreview::Choices(choices))
    }

    fn queries(
        &self,
        session: &mut Session,
        app: &App,
        name: &str,
        approval: Option<&str>,
    ) -> Result<ExecutorPreview> {
        if self.sample && self.tool.is_none() {
            return Err(failed("Select a specific --tool to sample"));
        }
        // Check the approved request before sending inputs to a potentially switched profile.
        let sample_prefix = if self.sample {
            let scope = json!([
                app.id,
                app.host_deployment,
                app.active_deployment,
                self.tool,
                self.input,
                name
            ]);
            let prefix = format!("{}.", LocalFolderConnector::hash_str(&scope.to_string()));
            if approval.is_some_and(|token| !token.starts_with(&prefix)) {
                return Err(failed("Sample scope changed. Preview again."));
            }
            prefix
        } else {
            String::new()
        };
        let mut choices = Vec::new();
        let mut hints = Vec::new();
        let mut samples = Vec::new();
        let reads = query::reads(session, app)?;
        if let Some(document) = &self.document_tool
            && (self.tool.is_none() || !reads.iter().any(|r| r["tool"] == *document))
        {
            return Err(failed(
                "Select a list tool and a confirmed document read tool",
            ));
        }
        for tool in reads {
            let operation = tool["tool"].as_str().expect("confirmed tool");
            if self.tool.as_ref().is_some_and(|s| s != operation) {
                continue;
            }
            let input = &tool["inputSchema"];
            let missing: Vec<_> = input["required"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .filter(|key| !self.input.contains_key(*key))
                .map(|key| format!("--input {}=VALUE", json!(key)))
                .collect();
            if !missing.is_empty() {
                hints.push(format!("{operation} needs {}", missing.join(" ")));
                continue;
            }
            if input["additionalProperties"] == false
                && self
                    .input
                    .keys()
                    .any(|key| input["properties"].get(key).is_none())
            {
                hints.push(format!("Unknown input for {operation}"));
                continue;
            }
            let sampled;
            let output = if self.sample {
                let page: Value = session.call(
                    &query::path(app, operation),
                    Value::Object(self.input.clone()),
                )?;
                query::check_response(&page)?;
                sampled = schema::shape(&page);
                &sampled
            } else {
                &tool["outputSchema"]
            };
            let mappings = schema::mappings(&app.slug, &tool, output, &self.input);
            if mappings.is_empty() {
                if self.sample {
                    hints.push(format!(
                        "No mappable rows in the first response from {operation}"
                    ));
                } else {
                    samples.push(operation.to_owned());
                }
            }
            for mut mapping in mappings {
                if let Some(document) = &self.document_tool {
                    if mapping["fields"] != json!(["/name"])
                        || mapping["id"] != "/id"
                        || !self.input.get("account").is_some_and(Value::is_string)
                    {
                        return Err(failed("Document tools require account, id and name"));
                    }
                    mapping["document_tool"] = json!(document);
                }
                let mut plan = ExecutorPlan::new(app, name, mapping);
                plan.approval.insert_str(0, &sample_prefix);
                choices.push(plan);
            }
        }
        if choices.is_empty() && !samples.is_empty() {
            return Ok(ExecutorPreview::Sample {
                tools: samples,
                hints,
            });
        }
        if choices.is_empty() {
            return Err(failed(format!(
                "No confirmed query with an ID and text fields. {}",
                hints.join(". ")
            )));
        }
        Ok(ExecutorPreview::Choices(choices))
    }
}
