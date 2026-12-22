//! Read-only Executor app queries. Complete and validate an inventory before
//! handing it to Sync so a failed call cannot retire previously indexed Items.
use super::{
    ConnectorError, LocalFolderConnector, SourceKind,
    native::{self, Inventory, NativeSource},
};
mod mapping;
mod session;
pub use mapping::{ExecutorPlan, ExecutorPreview, ExecutorSetup, discover};
use serde::Deserialize;
use serde_json::{Value, json};
use session::Session;
use std::cell::RefCell;
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

#[derive(Deserialize)]
struct App {
    slug: String,
    id: String,
    #[serde(rename = "copiedFrom")]
    origin: Option<Value>,
    #[serde(rename = "activeDeployment")]
    active_deployment: Option<String>,
    #[serde(rename = "hostDeployment")]
    host_deployment: Option<String>,
}

enum Scope {
    Board,
    RecentDocs(String),
}

impl Scope {
    fn parse(root: &str) -> Result<Self, ConnectorError> {
        if root == "board" {
            return Ok(Self::Board);
        }
        if let Some(email) = root.strip_prefix("drive-recent/")
            && let Some((user, domain)) = email.split_once('@')
            && !user.is_empty()
            && !domain.is_empty()
            && !domain.contains('@')
            && !email.contains(['/', '#', '?', '\\'])
            && !email.chars().any(|c| c.is_control() || c.is_whitespace())
        {
            return Ok(Self::RecentDocs(email.to_lowercase()));
        }
        Err(ConnectorError::InvalidRoot(
            "expected board, drive-recent/you@example.com or map/NAME".into(),
        ))
    }

    fn app_id(&self, session: &mut Session) -> Result<String, ConnectorError> {
        let (slug, package) = match self {
            Self::Board => ("board", "@executor.sh/board"),
            Self::RecentDocs(_) => (
                "google-drive",
                "@palmcode-solutions.executor.community/google-drive",
            ),
        };
        let apps: Vec<App> = session.call("tools.executor.appManagement.list", json!({}))?;
        apps.into_iter()
            .find(|app| {
                app.slug == slug
                    && app
                        .origin
                        .as_ref()
                        .is_some_and(|origin| origin["name"] == package)
                    && app.id.starts_with("app_")
                    && app
                        .id
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
            })
            .map(|app| app.id)
            .ok_or_else(|| {
                failed(format!(
                    "expected {package} installed as {slug} in Executor"
                ))
            })
    }
}

pub(crate) fn resolve_root(root: &str) -> Result<(String, &str), ConnectorError> {
    if let Some(name) = root.trim().strip_prefix("map/") {
        return Ok((mapping::resolve(name)?, name));
    }
    let scope = Scope::parse(root.trim())?;
    let id = scope.app_id(&mut Session::connect()?)?;
    Ok(match scope {
        Scope::Board => (format!("executor://board/{id}"), "board"),
        Scope::RecentDocs(account) => (
            format!("executor://drive-recent/{account}/{id}"),
            "drive-recent",
        ),
    })
}

pub(crate) struct ExecutorConnector {
    root: String,
    cache: RefCell<Option<Inventory>>,
}

impl ExecutorConnector {
    pub(crate) fn new(root: &str) -> Self {
        Self {
            root: root.into(),
            cache: RefCell::default(),
        }
    }
}

impl NativeSource for ExecutorConnector {
    const KIND: SourceKind = SourceKind::Executor;
    fn cache(&self) -> &RefCell<Option<Inventory>> {
        &self.cache
    }
    fn load(&self) -> Result<Inventory, ConnectorError> {
        let (root, expected) = self
            .root
            .strip_prefix("executor://")
            .and_then(|s| s.rsplit_once('/'))
            .ok_or_else(|| failed("invalid Executor Source"))?;
        if let Some(mapped) = root.strip_prefix("map/") {
            return mapping::load(mapped, expected, &self.root);
        }
        let scope = Scope::parse(root)?;
        let mut session = Session::connect()?;
        if scope.app_id(&mut session)? != expected {
            return Err(failed(
                "Executor app changed. Restore the original profile or register a new Source.",
            ));
        }
        match &scope {
            Scope::Board => board(&mut session, &self.root),
            Scope::RecentDocs(account) => recent_docs(&mut session, account, expected),
        }
    }
}

fn failed(message: impl Into<String>) -> ConnectorError {
    ConnectorError::CommandFailed {
        command: "executor".into(),
        message: message.into(),
    }
}

fn timestamp(s: &str) -> Result<i64, ConnectorError> {
    OffsetDateTime::parse(s, &Rfc3339)
        .ok()
        .and_then(|t| t.unix_timestamp_nanos().try_into().ok())
        .ok_or_else(|| failed("invalid Executor modification time"))
}

#[derive(Deserialize)]
struct Board {
    tasks: Vec<Task>,
    total: usize,
}

#[derive(Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct Task {
    id: u64,
    identifier: String,
    title: String,
    status: String,
    updated_at: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Detail {
    #[serde(flatten)]
    task: Task,
    description: String,
    comment_list: Vec<Comment>,
}
#[derive(Deserialize)]
struct Comment {
    body: String,
}

fn board(session: &mut Session, root: &str) -> Result<Inventory, ConnectorError> {
    let list: Board = session.call(
        "tools.board.list_tasks",
        json!({"status":"all","limit":1000}),
    )?;
    if list.tasks.len() != list.total {
        return Err(failed(
            "incomplete Board listing (list_tasks returns at most 1000 tasks)",
        ));
    }
    let mut inventory = Inventory::default();
    for task in list.tasks {
        let locator = format!("{root}/{}", task.id);
        if task.identifier.trim().is_empty() || inventory.contains(&locator) {
            return Err(failed("missing or duplicate Board identity"));
        }
        let detail: Detail =
            session.call("tools.board.get_task", json!({"task":task.identifier}))?;
        if detail.task != task {
            return Err(failed("Board task changed during Sync. Retry Sync."));
        }
        let mut text = format!(
            "{} {}\n{}\n{}",
            task.identifier, task.title, task.status, detail.description
        );
        for comment in detail.comment_list {
            text.push('\n');
            text.push_str(&comment.body);
        }
        inventory.set_executor_ref(locator.clone(), "board".into(), task.identifier.clone());
        inventory.text(
            locator,
            format!("{}.txt", native::component(&task.identifier)),
            text,
            None,
            Some(timestamp(&task.updated_at)?),
        );
    }
    Ok(inventory)
}

#[derive(Deserialize)]
struct DriveResults {
    #[serde(rename = "incompleteSearch")]
    incomplete: Option<bool>,
    files: Vec<Doc>,
    errors: Vec<Value>,
}

#[derive(Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct Doc {
    account: String,
    file_id: String,
    name: String,
    modified: String,
    #[serde(rename = "type")]
    kind: String,
}

#[derive(Deserialize)]
struct DocContents {
    #[serde(flatten)]
    file: Doc,
    text: String,
    truncated: bool,
}

// This app returns one newest-first window. It has no continuation token.
// The stock app drops incompleteSearch. Absence alone cannot confirm removal.
fn recent_docs(
    session: &mut Session,
    account: &str,
    app_id: &str,
) -> Result<Inventory, ConnectorError> {
    let list: DriveResults = session.call(
        r#"tools["google-drive"].search"#,
        json!({"account":account,"type":"doc","max":100}),
    )?;
    if !list.errors.is_empty() || list.incomplete == Some(true) {
        return Err(failed(
            "Drive search was incomplete or reported account errors",
        ));
    }
    let scope = LocalFolderConnector::hash_str(account);
    let mut inventory = Inventory::default();
    if list.incomplete.is_none() {
        inventory.uncertain_absence = Some(
            "Drive search did not report completeness. Previously indexed Docs missing from this window remain searchable.",
        );
    }
    for file in list.files {
        let locator = format!("executor://drive-recent/{app_id}/{scope}/{}", file.file_id);
        if file.account.to_lowercase() != account
            || file.kind != "doc"
            || file.file_id.is_empty()
            || !file
                .file_id
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
            || inventory.contains(&locator)
        {
            return Err(failed("unexpected or duplicate Drive document"));
        }
        let detail: DocContents = session.call(
            r#"tools["google-drive"].read"#,
            json!({"account":account,"fileId":file.file_id}),
        )?;
        if detail.file != file || detail.truncated {
            return Err(failed(
                "Drive document changed during Sync or the app truncated its text",
            ));
        }
        inventory.set_executor_ref(locator.clone(), "google-drive".into(), file.file_id.clone());
        inventory.text(
            locator,
            format!("{}.txt", native::component(&file.name)),
            format!("{}\n{}", file.name, detail.text),
            None,
            Some(timestamp(&file.modified)?),
        );
    }
    Ok(inventory)
}
