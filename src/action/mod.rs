//! Action plans, Approval policy, safe execution, and append-only Action journal undo (ADR 0005).
//!
//! Only reversible Actions (`Move`, `Rename`, `Archive`, `Export`, `Tag`) are permitted at the Action boundary.
//! Permanent deletion is explicitly rejected.

pub mod policy;

pub use policy::{ApprovalMode, ApprovalPolicy, AutoApproveRule, DecisionRequirement};

use crate::catalog::{Catalog, CatalogError, ItemLocatorUpdate, now_epoch_ms};
use crate::connector::{
    Connector, ConnectorError, IcloudDriveConnector, ItemSnapshot, ItemStatus,
    LocalFolderConnector, PHOTOS_SCHEME, RCLONE_SCHEME, RcloneConnector, SourceKind,
};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fmt;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use thiserror::Error;

static PLAN_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Error)]
pub enum ActionError {
    #[error("permanent deletion is forbidden at the Action boundary (ADR 0005): '{0}'")]
    PermanentDeleteForbidden(String),
    #[error("unknown action kind: '{0}' (allowed: move, rename, archive, export, tag)")]
    UnknownActionKind(String),
    #[error("invalid action: {0}")]
    InvalidAction(String),
    #[error("invalid approval policy: {0}")]
    InvalidPolicy(String),
    #[error("item not found in catalog: {0}")]
    ItemNotFound(String),
    #[error("action plan not found: {0}")]
    PlanNotFound(String),
    #[error("action journal entry not found: {0}")]
    JournalEntryNotFound(i64),
    #[error(
        "action plan '{plan_id}' requires explicit Owner confirmation ({unapproved_actions} action(s) not auto-approved by Approval policy)"
    )]
    ApprovalRequired {
        plan_id: String,
        unapproved_actions: usize,
    },
    #[error("action plan '{plan_id}' cannot be executed in status '{status}'")]
    InvalidPlanState { plan_id: String, status: PlanStatus },
    #[error("pre-flight verification failed for plan '{plan_id}' ({} conflict(s)): {}", conflicts.len(), format_preflight_conflicts(conflicts))]
    PreflightFailed {
        plan_id: String,
        conflicts: Vec<PreflightConflict>,
    },
    #[error("nothing to undo in the Action journal")]
    NothingToUndo,
    #[error("action journal entry #{0} has already been reversed or is a reversal record")]
    AlreadyReversed(i64),
    #[error("undo aborted to prevent data loss ({} conflict(s)): {}", conflicts.len(), format_undo_conflicts(conflicts))]
    UndoConflict { conflicts: Vec<UndoConflict> },
    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("catalog error: {0}")]
    Catalog(#[from] CatalogError),
    #[error("connector error: {0}")]
    Connector(#[from] ConnectorError),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

pub type Result<T> = std::result::Result<T, ActionError>;

pub const TAG_SCHEME: &str = "tag:";

/// Strictly reversible Action kinds permitted by ADR 0005.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionKind {
    Move,
    Rename,
    Archive,
    Export,
    Tag,
}

impl ActionKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            ActionKind::Move => "move",
            ActionKind::Rename => "rename",
            ActionKind::Archive => "archive",
            ActionKind::Export => "export",
            ActionKind::Tag => "tag",
        }
    }

    pub fn parse(raw: &str) -> Result<Self> {
        let normalized = raw.trim().to_ascii_lowercase().replace('-', "_");
        match normalized.as_str() {
            "move" | "mv" => Ok(ActionKind::Move),
            "rename" => Ok(ActionKind::Rename),
            "archive" => Ok(ActionKind::Archive),
            "export" | "copy_out" => Ok(ActionKind::Export),
            "tag" => Ok(ActionKind::Tag),
            "delete" | "del" | "remove" | "rm" | "unlink" | "purge" | "destroy"
            | "permanent_delete" | "permanently_delete" | "erase" | "wipe" => {
                Err(ActionError::PermanentDeleteForbidden(raw.to_string()))
            }
            _ => Err(ActionError::UnknownActionKind(raw.to_string())),
        }
    }
}

impl fmt::Display for ActionKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for ActionKind {
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        ActionKind::parse(&raw).map_err(serde::de::Error::custom)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanStatus {
    Staged,
    Executed,
    Undone,
    PartiallyUndone,
}

impl PlanStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            PlanStatus::Staged => "staged",
            PlanStatus::Executed => "executed",
            PlanStatus::Undone => "undone",
            PlanStatus::PartiallyUndone => "partially_undone",
        }
    }

    pub fn parse(raw: &str) -> Result<Self> {
        match raw {
            "staged" => Ok(PlanStatus::Staged),
            "executed" => Ok(PlanStatus::Executed),
            "undone" => Ok(PlanStatus::Undone),
            "partially_undone" => Ok(PlanStatus::PartiallyUndone),
            other => Err(ActionError::InvalidAction(format!(
                "unknown plan status '{other}'"
            ))),
        }
    }
}

impl fmt::Display for PlanStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionApprovalStatus {
    AutoApproved,
    RequiresConfirmation,
}

impl ActionApprovalStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            ActionApprovalStatus::AutoApproved => "auto_approved",
            ActionApprovalStatus::RequiresConfirmation => "requires_confirmation",
        }
    }

    pub fn parse(raw: &str) -> Result<Self> {
        match raw {
            "auto_approved" => Ok(ActionApprovalStatus::AutoApproved),
            "requires_confirmation" => Ok(ActionApprovalStatus::RequiresConfirmation),
            other => Err(ActionError::InvalidAction(format!(
                "unknown approval status '{other}'"
            ))),
        }
    }
}

impl fmt::Display for ActionApprovalStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProposedAction {
    pub kind: ActionKind,
    pub before_locator: String,
    pub after_locator: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl ProposedAction {
    pub fn move_item(before: impl AsRef<Path>, after: impl AsRef<Path>) -> Self {
        Self {
            kind: ActionKind::Move,
            before_locator: before.as_ref().to_string_lossy().into_owned(),
            after_locator: after.as_ref().to_string_lossy().into_owned(),
            reason: None,
        }
    }

    pub fn export(before: impl AsRef<Path>, after: impl AsRef<Path>) -> Self {
        Self {
            kind: ActionKind::Export,
            before_locator: before.as_ref().to_string_lossy().into_owned(),
            after_locator: after.as_ref().to_string_lossy().into_owned(),
            reason: None,
        }
    }

    pub fn tag(before: impl AsRef<Path>, tag: &str) -> Result<Self> {
        let trimmed = tag
            .trim()
            .strip_prefix(TAG_SCHEME)
            .unwrap_or(tag.trim())
            .trim();
        if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
            return Err(ActionError::InvalidAction(format!(
                "tag '{tag}' must be a non-empty printable tag name"
            )));
        }
        Ok(Self {
            kind: ActionKind::Tag,
            before_locator: before.as_ref().to_string_lossy().into_owned(),
            after_locator: format!("{TAG_SCHEME}{trimmed}"),
            reason: None,
        })
    }

    pub fn rename(before: impl AsRef<Path>, new_name: &str) -> Result<Self> {
        let trimmed = new_name.trim();
        if trimmed.is_empty()
            || trimmed == "."
            || trimmed == ".."
            || trimmed.contains('/')
            || trimmed.contains('\\')
        {
            return Err(ActionError::InvalidAction(format!(
                "rename target '{new_name}' must be a single file name without path separators"
            )));
        }
        let before_str = before.as_ref().to_string_lossy().into_owned();
        let after_locator = if is_uri_locator(&before_str) {
            let parent = locator_parent(&before_str).ok_or_else(|| {
                ActionError::InvalidAction(format!(
                    "cannot derive parent locator for '{before_str}'"
                ))
            })?;
            join_locator(&parent, trimmed)
        } else {
            let before_path = before.as_ref();
            let parent = before_path.parent().ok_or_else(|| {
                ActionError::InvalidAction(format!(
                    "cannot derive parent directory for '{}'",
                    before_path.display()
                ))
            })?;
            parent.join(trimmed).to_string_lossy().into_owned()
        };
        Ok(Self {
            kind: ActionKind::Rename,
            before_locator: before_str,
            after_locator,
            reason: None,
        })
    }

    pub fn archive(before: impl AsRef<Path>, archive_dir: impl AsRef<Path>) -> Result<Self> {
        let before_str = before.as_ref().to_string_lossy().into_owned();
        let file_name = locator_file_name(&before_str).ok_or_else(|| {
            ActionError::InvalidAction(format!("cannot derive file name for '{before_str}'"))
        })?;
        let dir_str = archive_dir.as_ref().to_string_lossy().into_owned();
        if dir_str.trim().is_empty() {
            return Err(ActionError::InvalidAction(
                "archive destination directory must not be empty".to_string(),
            ));
        }
        let after_locator = if is_uri_locator(&dir_str) {
            join_locator(&dir_str, &file_name)
        } else {
            archive_dir
                .as_ref()
                .join(&file_name)
                .to_string_lossy()
                .into_owned()
        };
        Ok(Self {
            kind: ActionKind::Archive,
            before_locator: before_str,
            after_locator,
            reason: None,
        })
    }

    pub fn with_reason(mut self, reason: impl Into<String>) -> Self {
        self.reason = Some(reason.into());
        self
    }
}

/// JSON input schema for `--plan-file` and agent callers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionPlanInput {
    pub note: Option<String>,
    pub actions: Vec<ProposedAction>,
}

#[derive(Debug, Deserialize)]
struct RawActionInput {
    #[serde(alias = "action_kind")]
    kind: String,
    #[serde(alias = "source", alias = "from", alias = "locator")]
    before_locator: String,
    #[serde(default, alias = "destination", alias = "to")]
    after_locator: Option<String>,
    #[serde(default)]
    new_name: Option<String>,
    #[serde(default, alias = "destination_dir", alias = "dest")]
    archive_dir: Option<String>,
    #[serde(default)]
    tag: Option<String>,
    #[serde(default)]
    reason: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum RawPlanFile {
    Wrapped {
        #[serde(default)]
        note: Option<String>,
        actions: Vec<RawActionInput>,
    },
    List(Vec<RawActionInput>),
}

impl ActionPlanInput {
    pub fn from_json_str(raw: &str) -> Result<Self> {
        let parsed: RawPlanFile = serde_json::from_str(raw)
            .map_err(|err| ActionError::InvalidAction(format!("invalid plan JSON: {err}")))?;
        let (note, raw_actions) = match parsed {
            RawPlanFile::Wrapped { note, actions } => (note, actions),
            RawPlanFile::List(actions) => (None, actions),
        };
        let mut actions = Vec::with_capacity(raw_actions.len());
        for item in raw_actions {
            let kind = ActionKind::parse(&item.kind)?;
            let mut action = match kind {
                ActionKind::Move => {
                    let after = item.after_locator.ok_or_else(|| {
                        ActionError::InvalidAction(
                            "move action requires 'after_locator' (or 'destination'/'to')"
                                .to_string(),
                        )
                    })?;
                    ProposedAction::move_item(&item.before_locator, &after)
                }
                ActionKind::Rename => {
                    if let Some(ref new_name) = item.new_name {
                        ProposedAction::rename(&item.before_locator, new_name)?
                    } else if let Some(ref after) = item.after_locator {
                        let after_path = Path::new(after);
                        let new_name =
                            after_path
                                .file_name()
                                .and_then(|n| n.to_str())
                                .ok_or_else(|| {
                                    ActionError::InvalidAction(format!(
                                        "invalid rename destination '{after}'"
                                    ))
                                })?;
                        if after_path
                            .parent()
                            .is_some_and(|p| !p.as_os_str().is_empty())
                        {
                            ProposedAction {
                                kind: ActionKind::Rename,
                                before_locator: item.before_locator.clone(),
                                after_locator: after.clone(),
                                reason: None,
                            }
                        } else {
                            ProposedAction::rename(&item.before_locator, new_name)?
                        }
                    } else {
                        return Err(ActionError::InvalidAction(
                            "rename action requires 'new_name' or 'after_locator'".to_string(),
                        ));
                    }
                }
                ActionKind::Archive => {
                    if let Some(ref dir) = item.archive_dir {
                        ProposedAction::archive(&item.before_locator, dir)?
                    } else if let Some(ref after) = item.after_locator {
                        ProposedAction {
                            kind: ActionKind::Archive,
                            before_locator: item.before_locator.clone(),
                            after_locator: after.clone(),
                            reason: None,
                        }
                    } else {
                        return Err(ActionError::InvalidAction(
                            "archive action requires 'archive_dir' (or 'dest'/'after_locator')"
                                .to_string(),
                        ));
                    }
                }
                ActionKind::Export => {
                    let after = item.after_locator.ok_or_else(|| {
                        ActionError::InvalidAction(
                            "export action requires 'after_locator' (or 'destination'/'to')"
                                .to_string(),
                        )
                    })?;
                    ProposedAction::export(&item.before_locator, &after)
                }
                ActionKind::Tag => {
                    let tag_name = item
                        .tag
                        .as_deref()
                        .or(item.after_locator.as_deref())
                        .ok_or_else(|| {
                            ActionError::InvalidAction(
                                "tag action requires 'tag' (or 'after_locator' as 'tag:<name>')"
                                    .to_string(),
                            )
                        })?;
                    ProposedAction::tag(&item.before_locator, tag_name)?
                }
            };
            if let Some(reason) = item.reason {
                action = action.with_reason(reason);
            }
            actions.push(action);
        }
        Ok(Self { note, actions })
    }

    pub fn load_from_path(path: impl AsRef<Path>) -> Result<Self> {
        let raw = std::fs::read_to_string(path)?;
        Self::from_json_str(&raw)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionPlanItem {
    pub action_index: usize,
    pub kind: ActionKind,
    pub item_id: i64,
    pub source_id: i64,
    pub source_name: String,
    pub before_locator: String,
    pub after_locator: String,
    pub expected_size_bytes: u64,
    pub expected_modified_ns: i64,
    pub expected_content_hash: String,
    pub approval_status: ActionApprovalStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matched_rule: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionPlan {
    pub id: String,
    pub status: PlanStatus,
    pub created_at_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub executed_at_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    pub all_auto_approved: bool,
    pub requires_confirmation: bool,
    pub approved_by_owner: bool,
    pub actions: Vec<ActionPlanItem>,
}

pub(crate) fn is_uri_locator(locator: &str) -> bool {
    locator.starts_with("rclone://")
        || locator.starts_with(PHOTOS_SCHEME)
        || locator.starts_with(TAG_SCHEME)
}

pub fn parse_tag_locator(locator: &str) -> Option<&str> {
    locator
        .strip_prefix(TAG_SCHEME)
        .map(str::trim)
        .filter(|t| !t.is_empty() && !t.chars().any(char::is_control))
}

pub(crate) fn normalize_locator(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some(tag) = parse_tag_locator(trimmed) {
        return format!("{TAG_SCHEME}{tag}");
    }
    if let Some(rest) = trimmed.strip_prefix("rclone://") {
        let mut parts = Vec::new();
        for seg in rest.split('/') {
            if !seg.is_empty() && seg != "." {
                parts.push(seg);
            }
        }
        return format!("rclone://{}", parts.join("/"));
    }
    if trimmed.starts_with(PHOTOS_SCHEME) {
        return trimmed.trim_end_matches('/').to_string();
    }
    normalize_locator_path(Path::new(trimmed))
        .to_string_lossy()
        .into_owned()
}

fn locator_parent(locator: &str) -> Option<String> {
    if let Some(scheme) = ["rclone://", PHOTOS_SCHEME]
        .into_iter()
        .find(|s| locator.starts_with(s))
    {
        let rest = locator.strip_prefix(scheme)?;
        let (parent, _) = rest.rsplit_once('/')?;
        if parent.is_empty() {
            return None;
        }
        return Some(format!("{scheme}{parent}"));
    }
    Path::new(locator)
        .parent()
        .map(|p| p.to_string_lossy().into_owned())
}

fn locator_file_name(locator: &str) -> Option<String> {
    if let Some(scheme) = ["rclone://", PHOTOS_SCHEME]
        .into_iter()
        .find(|s| locator.starts_with(s))
    {
        let rest = locator.strip_prefix(scheme)?;
        let name = rest.rsplit('/').next()?;
        if name.is_empty() {
            return None;
        }
        return Some(name.to_string());
    }
    Path::new(locator)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
}

fn join_locator(base: &str, name: &str) -> String {
    let trimmed_base = base.trim_end_matches('/');
    let trimmed_name = name.trim_start_matches('/');
    format!("{trimmed_base}/{trimmed_name}")
}

/// Normalize a path by canonicalizing its deepest existing ancestor (resolving macOS `/var` -> `/private/var`)
/// and resolving lexical `.` and `..` segments without creating or mutating anything on disk.
pub(crate) fn normalize_locator_path(path: &Path) -> PathBuf {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(path)
    };

    if let Ok(canon) = std::fs::canonicalize(&abs) {
        return canon;
    }

    let mut tail_components = Vec::new();
    let mut cursor = abs.as_path();
    let mut base: Option<PathBuf> = None;

    while let Some(parent) = cursor.parent() {
        if let Some(name) = cursor.file_name() {
            tail_components.push(name.to_os_string());
        }
        if parent.exists()
            && let Ok(canon_parent) = std::fs::canonicalize(parent)
        {
            base = Some(canon_parent);
            break;
        }
        if parent == cursor {
            break;
        }
        cursor = parent;
    }

    let mut out = base.unwrap_or_else(|| PathBuf::from("/"));
    for comp in tail_components.into_iter().rev() {
        out.push(comp);
    }

    lexical_clean(&out)
}

fn lexical_clean(path: &Path) -> PathBuf {
    let mut cleaned = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                cleaned.pop();
            }
            other => cleaned.push(other.as_os_str()),
        }
    }
    cleaned
}

fn generate_plan_id(now_ms: i64) -> String {
    let seq = PLAN_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    format!("plan-{now_ms}-{pid}-{seq}")
}

/// Stage a batch of proposed Actions in SQLite without touching disk.
pub fn propose_action_plan(
    catalog: &Catalog,
    actions: &[ProposedAction],
    policy: &ApprovalPolicy,
    note: Option<&str>,
) -> Result<ActionPlan> {
    if actions.is_empty() {
        return Err(ActionError::InvalidAction(
            "action plan must contain at least one Action".to_string(),
        ));
    }

    let now_ms = now_epoch_ms();
    let plan_id = generate_plan_id(now_ms);
    let mut staged_items = Vec::with_capacity(actions.len());

    for (idx, proposed) in actions.iter().enumerate() {
        let before_str = normalize_locator(&proposed.before_locator);

        let item = catalog
            .lookup_item_for_action(&proposed.before_locator)?
            .or_else(|| catalog.lookup_item_for_action(&before_str).ok().flatten())
            .ok_or_else(|| ActionError::ItemNotFound(proposed.before_locator.clone()))?;

        if proposed.kind == ActionKind::Tag {
            let tag = parse_tag_locator(&proposed.after_locator).ok_or_else(|| {
                ActionError::InvalidAction(format!(
                    "tag action {idx} has invalid tag locator '{}'",
                    proposed.after_locator
                ))
            })?;
            let after_str = format!("{TAG_SCHEME}{tag}");
            let decisions = catalog.load_item_decisions(item.id)?;
            let (approval_status, matched_rule) =
                policy.evaluate_action(proposed.kind, &item.source_name, &after_str, &decisions);
            staged_items.push(ActionPlanItem {
                action_index: idx,
                kind: proposed.kind,
                item_id: item.id,
                source_id: item.source_id,
                source_name: item.source_name,
                before_locator: item.locator,
                after_locator: after_str,
                expected_size_bytes: item.size_bytes,
                expected_modified_ns: item.modified_ns,
                expected_content_hash: item.content_hash,
                approval_status,
                matched_rule,
                reason: proposed.reason.clone(),
            });
            continue;
        }

        if item.source_kind == SourceKind::IcloudDrive
            && IcloudDriveConnector::is_cloud_only_path(Path::new(&item.locator))
        {
            return Err(ActionError::Connector(ConnectorError::CloudOnlyItem(
                item.locator,
            )));
        }

        let after_str = normalize_locator(&proposed.after_locator);
        if after_str.is_empty() {
            return Err(ActionError::InvalidAction(format!(
                "action {idx} has an empty destination locator"
            )));
        }
        if after_str == item.locator {
            return Err(ActionError::InvalidAction(format!(
                "action {idx} destination equals source locator '{}'",
                item.locator
            )));
        }

        // Apple Photos libraries are strictly read-only for in-library mutation.
        let targets_apple_photos = after_str.starts_with(PHOTOS_SCHEME)
            || catalog
                .find_matching_source_for_locator(&after_str)?
                .is_some_and(|s| s.kind == SourceKind::ApplePhotos);
        if targets_apple_photos {
            return Err(ActionError::Connector(ConnectorError::UnsupportedMutation(
                format!(
                    "Apple Photos libraries are read-only; cannot write to destination '{after_str}'"
                ),
            )));
        }
        if item.source_kind == SourceKind::ApplePhotos && proposed.kind != ActionKind::Export {
            return Err(ActionError::Connector(ConnectorError::UnsupportedMutation(
                format!(
                    "Apple Photos libraries are read-only; '{}' is forbidden for '{}'. Use an export action to copy out to a local folder instead.",
                    proposed.kind, item.locator
                ),
            )));
        }
        if proposed.kind == ActionKind::Export && is_uri_locator(&after_str) {
            return Err(ActionError::InvalidAction(format!(
                "export action {idx} destination must be a local filesystem path, got '{after_str}'"
            )));
        }

        if proposed.kind == ActionKind::Rename {
            let before_parent = locator_parent(&item.locator);
            let after_parent = locator_parent(&after_str);
            if before_parent != after_parent {
                return Err(ActionError::InvalidAction(format!(
                    "rename action {idx} must keep the Item in the same directory ('{}' -> '{}')",
                    item.locator, after_str
                )));
            }
        }

        let decisions = catalog.load_item_decisions(item.id)?;
        let (approval_status, matched_rule) =
            policy.evaluate_action(proposed.kind, &item.source_name, &after_str, &decisions);

        staged_items.push(ActionPlanItem {
            action_index: idx,
            kind: proposed.kind,
            item_id: item.id,
            source_id: item.source_id,
            source_name: item.source_name,
            before_locator: item.locator,
            after_locator: after_str,
            expected_size_bytes: item.size_bytes,
            expected_modified_ns: item.modified_ns,
            expected_content_hash: item.content_hash,
            approval_status,
            matched_rule,
            reason: proposed.reason.clone(),
        });
    }

    let all_auto_approved = staged_items
        .iter()
        .all(|a| a.approval_status == ActionApprovalStatus::AutoApproved);
    let policy_json =
        serde_json::to_string(policy).map_err(|err| ActionError::InvalidPolicy(err.to_string()))?;

    let conn = catalog.conn();
    conn.execute_batch("BEGIN IMMEDIATE")?;
    let persist_res: std::result::Result<(), rusqlite::Error> = (|| {
        conn.execute(
            "INSERT INTO action_plans (
                 id, status, created_at_ms, executed_at_ms, note, policy_json, all_auto_approved, approved_by_owner
             ) VALUES (?1, ?2, ?3, NULL, ?4, ?5, ?6, 0)",
            params![
                plan_id,
                PlanStatus::Staged.as_str(),
                now_ms,
                note,
                policy_json,
                if all_auto_approved { 1i64 } else { 0i64 }
            ],
        )?;

        for item in &staged_items {
            conn.execute(
                "INSERT INTO action_plan_items (
                     plan_id, action_index, action_kind, item_id, source_id, source_name,
                     before_locator, after_locator, expected_size_bytes, expected_modified_ns,
                     expected_content_hash, approval_status, matched_rule, reason
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
                params![
                    plan_id,
                    item.action_index as i64,
                    item.kind.as_str(),
                    item.item_id,
                    item.source_id,
                    item.source_name,
                    item.before_locator,
                    item.after_locator,
                    item.expected_size_bytes as i64,
                    item.expected_modified_ns,
                    item.expected_content_hash,
                    item.approval_status.as_str(),
                    item.matched_rule,
                    item.reason,
                ],
            )?;
        }
        Ok(())
    })();

    if let Err(err) = persist_res {
        let _ = conn.execute_batch("ROLLBACK");
        return Err(ActionError::Sqlite(err));
    }
    conn.execute_batch("COMMIT")?;

    Ok(ActionPlan {
        id: plan_id,
        status: PlanStatus::Staged,
        created_at_ms: now_ms,
        executed_at_ms: None,
        note: note.map(str::to_string),
        all_auto_approved,
        requires_confirmation: !all_auto_approved,
        approved_by_owner: false,
        actions: staged_items,
    })
}

struct PlanHeaderRow {
    id: String,
    status_str: String,
    created_at_ms: i64,
    executed_at_ms: Option<i64>,
    note: Option<String>,
    all_auto_approved: bool,
    approved_by_owner: bool,
}

struct ReadSnapshotGuard<'a> {
    conn: &'a rusqlite::Connection,
    started: bool,
}

impl<'a> ReadSnapshotGuard<'a> {
    fn begin(conn: &'a rusqlite::Connection) -> std::result::Result<Self, rusqlite::Error> {
        if conn.is_autocommit() {
            conn.execute_batch("BEGIN DEFERRED")?;
            Ok(Self {
                conn,
                started: true,
            })
        } else {
            Ok(Self {
                conn,
                started: false,
            })
        }
    }
}

impl Drop for ReadSnapshotGuard<'_> {
    fn drop(&mut self) {
        if self.started {
            let _ = self.conn.execute_batch("ROLLBACK");
        }
    }
}

fn get_action_plan_in_snapshot(conn: &rusqlite::Connection, plan_id: &str) -> Result<ActionPlan> {
    let header: Option<PlanHeaderRow> = conn
        .query_row(
            "SELECT id, status, created_at_ms, executed_at_ms, note, all_auto_approved, approved_by_owner
             FROM action_plans
             WHERE id = ?1",
            params![plan_id],
            |row| {
                Ok(PlanHeaderRow {
                    id: row.get(0)?,
                    status_str: row.get(1)?,
                    created_at_ms: row.get(2)?,
                    executed_at_ms: row.get(3)?,
                    note: row.get(4)?,
                    all_auto_approved: row.get::<_, i64>(5)? != 0,
                    approved_by_owner: row.get::<_, i64>(6)? != 0,
                })
            },
        )
        .optional()?;

    let Some(header) = header else {
        return Err(ActionError::PlanNotFound(plan_id.to_string()));
    };

    let status = PlanStatus::parse(&header.status_str)?;
    let actions = load_plan_items(conn, &header.id)?;
    Ok(ActionPlan {
        id: header.id,
        status,
        created_at_ms: header.created_at_ms,
        executed_at_ms: header.executed_at_ms,
        note: header.note,
        all_auto_approved: header.all_auto_approved,
        requires_confirmation: !header.all_auto_approved,
        approved_by_owner: header.approved_by_owner,
        actions,
    })
}

pub fn get_action_plan(catalog: &Catalog, plan_id: &str) -> Result<ActionPlan> {
    let conn = catalog.conn();
    let _snapshot = ReadSnapshotGuard::begin(conn)?;
    get_action_plan_in_snapshot(conn, plan_id)
}

pub fn list_action_plans(catalog: &Catalog) -> Result<Vec<ActionPlan>> {
    let conn = catalog.conn();
    let _snapshot = ReadSnapshotGuard::begin(conn)?;
    let mut stmt =
        conn.prepare("SELECT id FROM action_plans ORDER BY created_at_ms DESC, rowid DESC")?;
    let ids: Vec<String> = stmt
        .query_map([], |row| row.get(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    drop(stmt);

    let mut plans = Vec::with_capacity(ids.len());
    for id in ids {
        plans.push(get_action_plan_in_snapshot(conn, &id)?);
    }
    Ok(plans)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreflightConflict {
    pub action_index: usize,
    pub before_locator: String,
    pub after_locator: String,
    pub reason: String,
}

fn format_preflight_conflicts(conflicts: &[PreflightConflict]) -> String {
    conflicts
        .iter()
        .map(|c| {
            format!(
                "[action #{} '{}' -> '{}': {}]",
                c.action_index, c.before_locator, c.after_locator, c.reason
            )
        })
        .collect::<Vec<_>>()
        .join("; ")
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionJournalEntry {
    pub id: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_id: Option<String>,
    pub action_kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item_id: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_id: Option<i64>,
    pub before_locator: String,
    pub after_locator: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_hash: Option<String>,
    pub status: String,
    pub reversed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reverses_journal_id: Option<i64>,
    pub executed_at_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub undone_at_ms: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UndoConflict {
    pub journal_id: i64,
    pub original_locator: String,
    pub current_locator: String,
    pub reason: String,
}

fn format_undo_conflicts(conflicts: &[UndoConflict]) -> String {
    conflicts
        .iter()
        .map(|c| {
            format!(
                "[journal #{} '{}' -> '{}': {}]",
                c.journal_id, c.current_locator, c.original_locator, c.reason
            )
        })
        .collect::<Vec<_>>()
        .join("; ")
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UndoReport {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_id: Option<String>,
    pub restored_count: usize,
    pub restored: Vec<ActionJournalEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecutionReport {
    pub plan_id: String,
    pub status: PlanStatus,
    pub approved_by_owner: bool,
    pub auto_approved: bool,
    pub executed_count: usize,
    pub journal_entries: Vec<ActionJournalEntry>,
}

/// Execute a staged Action plan after checking ApprovalPolicy / Owner confirmation.
pub fn execute_plan(
    catalog: &mut Catalog,
    plan_id: &str,
    approved_by_owner: bool,
) -> Result<ExecutionReport> {
    execute_plan_with_policy(catalog, plan_id, approved_by_owner, None)
}

/// Execute a staged Action plan, optionally enforcing a caller-supplied current `ApprovalPolicy`
/// instead of the policy snapshot persisted when the plan was proposed.
pub fn execute_plan_with_policy(
    catalog: &mut Catalog,
    plan_id: &str,
    approved_by_owner: bool,
    policy_override: Option<&ApprovalPolicy>,
) -> Result<ExecutionReport> {
    let _mutation_guard = catalog.acquire_mutation_lock()?;
    let plan = get_action_plan(catalog, plan_id)?;
    if plan.status != PlanStatus::Staged {
        return Err(ActionError::InvalidPlanState {
            plan_id: plan.id,
            status: plan.status,
        });
    }

    let mut execution_action_approvals: Option<Vec<(usize, ActionApprovalStatus, Option<String>)>> =
        None;
    let executed_auto_approved = if !approved_by_owner {
        let owned_policy;
        let active_policy: &ApprovalPolicy = if let Some(current_policy) = policy_override {
            current_policy
        } else {
            if !plan.all_auto_approved {
                let unapproved = plan
                    .actions
                    .iter()
                    .filter(|a| a.approval_status != ActionApprovalStatus::AutoApproved)
                    .count();
                return Err(ActionError::ApprovalRequired {
                    plan_id: plan.id,
                    unapproved_actions: unapproved.max(1),
                });
            }
            // Re-verify persisted ApprovalPolicy against live Catalog Decisions before executing without explicit Owner confirmation.
            let policy_json: Option<String> = catalog.conn().query_row(
                "SELECT policy_json FROM action_plans WHERE id = ?1",
                params![plan.id],
                |row| row.get(0),
            )?;
            owned_policy = match policy_json {
                Some(raw) => ApprovalPolicy::from_json_str(&raw)?,
                None => ApprovalPolicy::confirm_all(),
            };
            &owned_policy
        };
        let mut unapproved_now = 0usize;
        let mut approvals = Vec::with_capacity(plan.actions.len());
        for action in &plan.actions {
            let decisions = catalog.load_item_decisions(action.item_id)?;
            let (status, matched_rule) = active_policy.evaluate_action(
                action.kind,
                &action.source_name,
                &action.after_locator,
                &decisions,
            );
            if status != ActionApprovalStatus::AutoApproved {
                unapproved_now += 1;
            }
            approvals.push((action.action_index, status, matched_rule));
        }
        if unapproved_now > 0 {
            return Err(ActionError::ApprovalRequired {
                plan_id: plan.id,
                unapproved_actions: unapproved_now,
            });
        }
        execution_action_approvals = Some(approvals);
        true
    } else {
        plan.all_auto_approved
    };

    // Pre-flight conflict verification: inspect EVERY action before mutating ANY file on disk.
    verify_plan_preflight(catalog, &plan)?;

    // Resolve destination Source + relative_path metadata for each planned action.
    let mut target_meta: Vec<(i64, String)> = Vec::with_capacity(plan.actions.len());
    for action in &plan.actions {
        let (target_source_id, target_rel) = resolve_target_source_and_relative_path(
            catalog,
            action.source_id,
            &action.after_locator,
        )?;
        target_meta.push((target_source_id, target_rel));
    }

    let now_ms = now_epoch_ms();
    let mut journal_entries = Vec::with_capacity(plan.actions.len());

    // Execute each Action via its Connector (or local Catalog for Tag) and IMMEDIATELY commit
    // its Catalog update + action_journal row atomically so a mid-plan failure never leaves an unjournaled change.
    for (action, (target_source_id, target_rel)) in plan.actions.iter().zip(target_meta.iter()) {
        if action.kind == ActionKind::Tag {
            let tag = parse_tag_locator(&action.after_locator).ok_or_else(|| {
                ActionError::InvalidAction(format!(
                    "invalid tag locator '{}' in action plan '{}'",
                    action.after_locator, plan.id
                ))
            })?;
            let tx = catalog.conn_mut().transaction()?;
            Catalog::add_item_tag_in_tx(&tx, action.item_id, tag, now_ms)?;
            tx.execute(
                "INSERT INTO action_journal (
                     plan_id, action_kind, item_id, source_id, before_locator, after_locator,
                     size_bytes, content_hash, status, reversed, reverses_journal_id, executed_at_ms, undone_at_ms
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'executed', 0, NULL, ?9, NULL)",
                params![
                    plan.id,
                    action.kind.as_str(),
                    action.item_id,
                    action.source_id,
                    action.before_locator,
                    action.after_locator,
                    action.expected_size_bytes as i64,
                    action.expected_content_hash,
                    now_ms
                ],
            )?;
            let journal_id = tx.last_insert_rowid();
            tx.commit()?;

            journal_entries.push(ActionJournalEntry {
                id: journal_id,
                plan_id: Some(plan.id.clone()),
                action_kind: action.kind.as_str().to_string(),
                item_id: Some(action.item_id),
                source_id: Some(action.source_id),
                before_locator: action.before_locator.clone(),
                after_locator: action.after_locator.clone(),
                size_bytes: Some(action.expected_size_bytes),
                content_hash: Some(action.expected_content_hash.clone()),
                status: "executed".to_string(),
                reversed: false,
                reverses_journal_id: None,
                executed_at_ms: now_ms,
                undone_at_ms: None,
            });
            continue;
        }

        let snap = if action.kind == ActionKind::Export {
            execute_export_action(
                catalog,
                action.item_id,
                &action.before_locator,
                &action.after_locator,
            )?
        } else {
            execute_move_locator(catalog, &action.before_locator, &action.after_locator)?
        };

        let tx = catalog.conn_mut().transaction()?;
        if action.kind != ActionKind::Export {
            Catalog::update_item_locator_in_tx(
                &tx,
                &ItemLocatorUpdate {
                    item_id: action.item_id,
                    source_id: *target_source_id,
                    new_locator: &action.after_locator,
                    new_relative_path: target_rel,
                    size_bytes: snap.size_bytes,
                    modified_ns: snap.modified_ns,
                    content_hash: &snap.content_hash,
                    now_ms,
                },
            )?;
        }

        tx.execute(
            "INSERT INTO action_journal (
                 plan_id, action_kind, item_id, source_id, before_locator, after_locator,
                 size_bytes, content_hash, status, reversed, reverses_journal_id, executed_at_ms, undone_at_ms
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'executed', 0, NULL, ?9, NULL)",
            params![
                plan.id,
                action.kind.as_str(),
                action.item_id,
                action.source_id,
                action.before_locator,
                action.after_locator,
                snap.size_bytes as i64,
                snap.content_hash,
                now_ms
            ],
        )?;
        let journal_id = tx.last_insert_rowid();
        tx.commit()?;

        journal_entries.push(ActionJournalEntry {
            id: journal_id,
            plan_id: Some(plan.id.clone()),
            action_kind: action.kind.as_str().to_string(),
            item_id: Some(action.item_id),
            source_id: Some(action.source_id),
            before_locator: action.before_locator.clone(),
            after_locator: action.after_locator.clone(),
            size_bytes: Some(snap.size_bytes),
            content_hash: Some(snap.content_hash.clone()),
            status: "executed".to_string(),
            reversed: false,
            reverses_journal_id: None,
            executed_at_ms: now_ms,
            undone_at_ms: None,
        });
    }

    let tx = catalog.conn_mut().transaction()?;
    if let Some(current_policy) = policy_override
        && !approved_by_owner
    {
        let current_policy_json = serde_json::to_string(current_policy)
            .map_err(|err| ActionError::InvalidPolicy(err.to_string()))?;
        tx.execute(
            "UPDATE action_plans
             SET status = ?1, executed_at_ms = ?2, approved_by_owner = ?3, all_auto_approved = ?4, policy_json = ?5
             WHERE id = ?6",
            params![
                PlanStatus::Executed.as_str(),
                now_ms,
                0i64,
                if executed_auto_approved { 1i64 } else { 0i64 },
                current_policy_json,
                plan.id
            ],
        )?;
    } else {
        tx.execute(
            "UPDATE action_plans
             SET status = ?1, executed_at_ms = ?2, approved_by_owner = ?3, all_auto_approved = ?4
             WHERE id = ?5",
            params![
                PlanStatus::Executed.as_str(),
                now_ms,
                if approved_by_owner { 1i64 } else { 0i64 },
                if executed_auto_approved { 1i64 } else { 0i64 },
                plan.id
            ],
        )?;
    }
    if let Some(ref approvals) = execution_action_approvals {
        for (action_index, status, matched_rule) in approvals {
            tx.execute(
                "UPDATE action_plan_items
                 SET approval_status = ?1, matched_rule = ?2
                 WHERE plan_id = ?3 AND action_index = ?4",
                params![
                    status.as_str(),
                    matched_rule.as_deref(),
                    plan.id,
                    *action_index as i64
                ],
            )?;
        }
    }
    tx.commit()?;

    Ok(ExecutionReport {
        plan_id: plan.id,
        status: PlanStatus::Executed,
        approved_by_owner,
        auto_approved: executed_auto_approved,
        executed_count: journal_entries.len(),
        journal_entries,
    })
}

const JOURNAL_SELECT_SQL: &str = "
    SELECT
        j.id, j.plan_id, j.action_kind, j.item_id, j.source_id, j.before_locator, j.after_locator,
        j.size_bytes, j.content_hash, j.status,
        CASE
            WHEN j.reversed != 0 OR EXISTS (
                SELECT 1 FROM action_journal rev
                WHERE rev.reverses_journal_id = j.id AND rev.status = 'reversal'
            ) THEN 1
            ELSE 0
        END AS derived_reversed,
        j.reverses_journal_id,
        j.executed_at_ms,
        COALESCE(
            (SELECT rev.executed_at_ms FROM action_journal rev
             WHERE rev.reverses_journal_id = j.id AND rev.status = 'reversal'
             ORDER BY rev.id ASC LIMIT 1),
            j.undone_at_ms
        ) AS derived_undone_at_ms
    FROM action_journal j
";

/// List entries from the append-only Action journal (all entries or filtered to a single plan).
pub fn list_action_journal(
    catalog: &Catalog,
    plan_id: Option<&str>,
) -> Result<Vec<ActionJournalEntry>> {
    let conn = catalog.conn();
    let mut entries = Vec::new();
    if let Some(pid) = plan_id {
        let sql = format!("{JOURNAL_SELECT_SQL} WHERE j.plan_id = ?1 ORDER BY j.id ASC");
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(params![pid], row_to_journal_entry)?;
        for row in rows {
            entries.push(row?);
        }
    } else {
        let sql = format!("{JOURNAL_SELECT_SQL} ORDER BY j.id ASC");
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map([], row_to_journal_entry)?;
        for row in rows {
            entries.push(row?);
        }
    }
    Ok(entries)
}

/// Undo the most recently executed Action plan that still has un-reversed Actions.
pub fn undo_last_plan(catalog: &mut Catalog) -> Result<UndoReport> {
    let _mutation_guard = catalog.acquire_mutation_lock()?;
    let latest_plan_id: Option<String> = catalog
        .conn()
        .query_row(
            "SELECT j.plan_id
             FROM action_journal j
             WHERE j.status = 'executed'
               AND j.reversed = 0
               AND j.plan_id IS NOT NULL
               AND NOT EXISTS (
                   SELECT 1 FROM action_journal rev
                   WHERE rev.reverses_journal_id = j.id AND rev.status = 'reversal'
               )
             ORDER BY j.executed_at_ms DESC, j.id DESC
             LIMIT 1",
            [],
            |row| row.get(0),
        )
        .optional()?;

    let Some(plan_id) = latest_plan_id else {
        return Err(ActionError::NothingToUndo);
    };
    undo_plan_locked(catalog, &plan_id)
}

/// Undo all un-reversed executed Actions belonging to a specific Action plan in reverse order.
pub fn undo_plan(catalog: &mut Catalog, plan_id: &str) -> Result<UndoReport> {
    let _mutation_guard = catalog.acquire_mutation_lock()?;
    undo_plan_locked(catalog, plan_id)
}

fn undo_plan_locked(catalog: &mut Catalog, plan_id: &str) -> Result<UndoReport> {
    // Verify the plan exists.
    let _ = get_action_plan(catalog, plan_id)?;

    let entries = {
        let sql = format!(
            "{JOURNAL_SELECT_SQL}
             WHERE j.plan_id = ?1
               AND j.status = 'executed'
               AND j.reversed = 0
               AND NOT EXISTS (
                   SELECT 1 FROM action_journal rev
                   WHERE rev.reverses_journal_id = j.id AND rev.status = 'reversal'
               )
             ORDER BY j.id DESC"
        );
        let mut stmt = catalog.conn().prepare(&sql)?;
        let rows = stmt.query_map(params![plan_id], row_to_journal_entry)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        out
    };

    if entries.is_empty() {
        return Err(ActionError::NothingToUndo);
    }

    undo_entries(catalog, Some(plan_id.to_string()), &entries)
}

/// Undo a single executed Action journal entry by its ID.
pub fn undo_action(catalog: &mut Catalog, journal_id: i64) -> Result<UndoReport> {
    let _mutation_guard = catalog.acquire_mutation_lock()?;
    let sql = format!("{JOURNAL_SELECT_SQL} WHERE j.id = ?1");
    let entry: Option<ActionJournalEntry> = catalog
        .conn()
        .query_row(&sql, params![journal_id], row_to_journal_entry)
        .optional()?;

    let Some(entry) = entry else {
        return Err(ActionError::JournalEntryNotFound(journal_id));
    };
    if entry.status != "executed" || entry.reversed {
        return Err(ActionError::AlreadyReversed(journal_id));
    }

    let plan_id = entry.plan_id.clone();
    undo_entries(catalog, plan_id, &[entry])
}

fn undo_entries(
    catalog: &mut Catalog,
    plan_id: Option<String>,
    entries: &[ActionJournalEntry],
) -> Result<UndoReport> {
    // Pre-flight check BEFORE mutating disk so we never clobber newly created files or leave partial chaos.
    let mut conflicts = Vec::new();
    let mut vacated: HashSet<String> = HashSet::new();
    let mut restored_targets: HashSet<String> = HashSet::new();

    for entry in entries {
        if entry.action_kind == ActionKind::Tag.as_str() {
            let Some(tag) = parse_tag_locator(&entry.after_locator) else {
                conflicts.push(UndoConflict {
                    journal_id: entry.id,
                    original_locator: entry.before_locator.clone(),
                    current_locator: entry.after_locator.clone(),
                    reason: "invalid tag locator in journal entry".to_string(),
                });
                continue;
            };
            let item_id = match entry.item_id {
                Some(id) if catalog.lookup_item_by_id(id)?.is_some() => Some(id),
                _ => catalog
                    .lookup_item_for_action(&entry.before_locator)?
                    .map(|r| r.id),
            };
            match item_id {
                None => {
                    conflicts.push(UndoConflict {
                        journal_id: entry.id,
                        original_locator: entry.before_locator.clone(),
                        current_locator: entry.after_locator.clone(),
                        reason: "tagged Item no longer exists in Catalog".to_string(),
                    });
                }
                Some(id) => {
                    if !catalog.item_has_tag(id, tag)? {
                        conflicts.push(UndoConflict {
                            journal_id: entry.id,
                            original_locator: entry.before_locator.clone(),
                            current_locator: entry.after_locator.clone(),
                            reason: format!("tag '{tag}' is no longer present on Item #{id}"),
                        });
                    }
                }
            }
            continue;
        }

        if entry.action_kind == ActionKind::Export.as_str() {
            let exported_path = Path::new(&entry.after_locator);
            match LocalFolderConnector::inspect_item(exported_path) {
                Err(ConnectorError::SourceMissing(_)) => {
                    conflicts.push(UndoConflict {
                        journal_id: entry.id,
                        original_locator: entry.before_locator.clone(),
                        current_locator: entry.after_locator.clone(),
                        reason: "exported file is missing on disk; cannot reverse export"
                            .to_string(),
                    });
                }
                Err(err) => {
                    conflicts.push(UndoConflict {
                        journal_id: entry.id,
                        original_locator: entry.before_locator.clone(),
                        current_locator: entry.after_locator.clone(),
                        reason: format!("failed to inspect exported file: {err}"),
                    });
                }
                Ok(snap) => {
                    if let Some(ref expected_hash) = entry.content_hash
                        && &snap.content_hash != expected_hash
                    {
                        conflicts.push(UndoConflict {
                            journal_id: entry.id,
                            original_locator: entry.before_locator.clone(),
                            current_locator: entry.after_locator.clone(),
                            reason: "exported file was modified after export; refusing to remove Owner edits".to_string(),
                        });
                    }
                }
            }
            continue;
        }

        if !entry.after_locator.starts_with(RCLONE_SCHEME)
            && IcloudDriveConnector::is_cloud_only_path(Path::new(&entry.after_locator))
        {
            conflicts.push(UndoConflict {
                journal_id: entry.id,
                original_locator: entry.before_locator.clone(),
                current_locator: entry.after_locator.clone(),
                reason: "current Item is an evicted cloud-only iCloud placeholder; refusing to move without download"
                    .to_string(),
            });
            continue;
        }

        if !locator_exists(catalog, &entry.after_locator)? {
            conflicts.push(UndoConflict {
                journal_id: entry.id,
                original_locator: entry.before_locator.clone(),
                current_locator: entry.after_locator.clone(),
                reason: "current file is missing; cannot restore".to_string(),
            });
        }

        if locator_exists(catalog, &entry.before_locator)?
            && !vacated.contains(&entry.before_locator)
        {
            conflicts.push(UndoConflict {
                journal_id: entry.id,
                original_locator: entry.before_locator.clone(),
                current_locator: entry.after_locator.clone(),
                reason: "original path already exists; refusing to silently overwrite".to_string(),
            });
        }

        if !restored_targets.insert(entry.before_locator.clone()) {
            conflicts.push(UndoConflict {
                journal_id: entry.id,
                original_locator: entry.before_locator.clone(),
                current_locator: entry.after_locator.clone(),
                reason: "multiple undo entries target the same original locator".to_string(),
            });
        }

        vacated.insert(entry.after_locator.clone());
    }

    if !conflicts.is_empty() {
        return Err(ActionError::UndoConflict { conflicts });
    }

    // Resolve restored Source + relative_path metadata before starting the DB transaction.
    let mut restore_meta: Vec<(Option<i64>, i64, String)> = Vec::with_capacity(entries.len());
    for entry in entries {
        let fallback_source_id = entry.source_id.unwrap_or(1);
        let (target_source_id, target_rel) = resolve_target_source_and_relative_path(
            catalog,
            fallback_source_id,
            &entry.before_locator,
        )?;
        let resolved_item_id = match entry.item_id {
            Some(id) if catalog.lookup_item_by_id(id)?.is_some() => Some(id),
            _ => catalog
                .lookup_item_for_action(&entry.after_locator)?
                .map(|r| r.id),
        };
        restore_meta.push((resolved_item_id, target_source_id, target_rel));
    }

    let now_ms = now_epoch_ms();
    let mut reversal_entries = Vec::with_capacity(entries.len());

    // Reverse each entry via its Connector and IMMEDIATELY commit its Catalog update +
    // append-only reversal journal row + plan status update atomically.
    for (entry, (resolved_item_id, target_source_id, target_rel)) in
        entries.iter().zip(restore_meta.iter())
    {
        if entry.action_kind == ActionKind::Tag.as_str() {
            let tag = parse_tag_locator(&entry.after_locator).ok_or_else(|| {
                ActionError::InvalidAction(format!(
                    "invalid tag locator '{}' in journal entry #{}",
                    entry.after_locator, entry.id
                ))
            })?;
            let item_id = match resolved_item_id {
                Some(id) => *id,
                None => catalog
                    .lookup_item_for_action(&entry.before_locator)?
                    .map(|r| r.id)
                    .ok_or_else(|| ActionError::ItemNotFound(entry.before_locator.clone()))?,
            };
            let tx = catalog.conn_mut().transaction()?;
            Catalog::remove_item_tag_in_tx(&tx, item_id, tag)?;
            let undo_kind = format!("undo_{}", entry.action_kind);
            tx.execute(
                "INSERT INTO action_journal (
                     plan_id, action_kind, item_id, source_id, before_locator, after_locator,
                     size_bytes, content_hash, status, reversed, reverses_journal_id, executed_at_ms, undone_at_ms
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'reversal', 0, ?9, ?10, NULL)",
                params![
                    entry.plan_id,
                    undo_kind,
                    Some(item_id),
                    *target_source_id,
                    entry.after_locator,
                    entry.before_locator,
                    entry.size_bytes.map(|s| s as i64),
                    entry.content_hash,
                    entry.id,
                    now_ms
                ],
            )?;
            let rev_id = tx.last_insert_rowid();
            if let Some(ref pid) = entry.plan_id {
                refresh_plan_status_in_tx(&tx, pid)?;
            }
            tx.commit()?;

            reversal_entries.push(ActionJournalEntry {
                id: rev_id,
                plan_id: entry.plan_id.clone(),
                action_kind: undo_kind,
                item_id: Some(item_id),
                source_id: Some(*target_source_id),
                before_locator: entry.after_locator.clone(),
                after_locator: entry.before_locator.clone(),
                size_bytes: entry.size_bytes,
                content_hash: entry.content_hash.clone(),
                status: "reversal".to_string(),
                reversed: false,
                reverses_journal_id: Some(entry.id),
                executed_at_ms: now_ms,
                undone_at_ms: None,
            });
            continue;
        }

        let snap = if entry.action_kind == ActionKind::Export.as_str() {
            let exported_path = Path::new(&entry.after_locator);
            let snap = LocalFolderConnector::inspect_item(exported_path)?;
            std::fs::remove_file(exported_path)?;
            snap
        } else {
            execute_move_locator(catalog, &entry.after_locator, &entry.before_locator)?
        };

        let tx = catalog.conn_mut().transaction()?;
        if entry.action_kind != ActionKind::Export.as_str()
            && let Some(item_id) = resolved_item_id
        {
            Catalog::update_item_locator_in_tx(
                &tx,
                &ItemLocatorUpdate {
                    item_id: *item_id,
                    source_id: *target_source_id,
                    new_locator: &entry.before_locator,
                    new_relative_path: target_rel,
                    size_bytes: snap.size_bytes,
                    modified_ns: snap.modified_ns,
                    content_hash: &snap.content_hash,
                    now_ms,
                },
            )?;
        }

        // Strictly append-only: NEVER UPDATE or DELETE existing rows in action_journal.
        // Reversal state is derived dynamically from the appended `status = 'reversal'` row.
        let undo_kind = format!("undo_{}", entry.action_kind);
        tx.execute(
            "INSERT INTO action_journal (
                 plan_id, action_kind, item_id, source_id, before_locator, after_locator,
                 size_bytes, content_hash, status, reversed, reverses_journal_id, executed_at_ms, undone_at_ms
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'reversal', 0, ?9, ?10, NULL)",
            params![
                entry.plan_id,
                undo_kind,
                *resolved_item_id,
                *target_source_id,
                entry.after_locator,
                entry.before_locator,
                snap.size_bytes as i64,
                snap.content_hash,
                entry.id,
                now_ms
            ],
        )?;
        let rev_id = tx.last_insert_rowid();

        if let Some(ref pid) = entry.plan_id {
            refresh_plan_status_in_tx(&tx, pid)?;
        }

        tx.commit()?;

        reversal_entries.push(ActionJournalEntry {
            id: rev_id,
            plan_id: entry.plan_id.clone(),
            action_kind: undo_kind,
            item_id: *resolved_item_id,
            source_id: Some(*target_source_id),
            before_locator: entry.after_locator.clone(),
            after_locator: entry.before_locator.clone(),
            size_bytes: Some(snap.size_bytes),
            content_hash: Some(snap.content_hash.clone()),
            status: "reversal".to_string(),
            reversed: false,
            reverses_journal_id: Some(entry.id),
            executed_at_ms: now_ms,
            undone_at_ms: None,
        });
    }

    Ok(UndoReport {
        plan_id,
        restored_count: reversal_entries.len(),
        restored: reversal_entries,
    })
}

fn refresh_plan_status_in_tx(
    tx: &rusqlite::Transaction<'_>,
    plan_id: &str,
) -> rusqlite::Result<()> {
    let (total_executed, reversed_count): (i64, i64) = tx.query_row(
        "SELECT
             COUNT(*),
             COALESCE(SUM(CASE
                 WHEN j.reversed != 0 OR EXISTS (
                     SELECT 1 FROM action_journal rev
                     WHERE rev.reverses_journal_id = j.id AND rev.status = 'reversal'
                 ) THEN 1 ELSE 0 END), 0)
         FROM action_journal j
         WHERE j.plan_id = ?1 AND j.status = 'executed'",
        params![plan_id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let new_status = if total_executed > 0 && reversed_count >= total_executed {
        PlanStatus::Undone
    } else if reversed_count > 0 {
        PlanStatus::PartiallyUndone
    } else {
        PlanStatus::Executed
    };
    tx.execute(
        "UPDATE action_plans SET status = ?1 WHERE id = ?2",
        params![new_status.as_str(), plan_id],
    )?;
    Ok(())
}

fn row_to_journal_entry(row: &rusqlite::Row<'_>) -> rusqlite::Result<ActionJournalEntry> {
    let size_opt: Option<i64> = row.get(7)?;
    let reversed_int: i64 = row.get(10)?;
    Ok(ActionJournalEntry {
        id: row.get(0)?,
        plan_id: row.get(1)?,
        action_kind: row.get(2)?,
        item_id: row.get(3)?,
        source_id: row.get(4)?,
        before_locator: row.get(5)?,
        after_locator: row.get(6)?,
        size_bytes: size_opt.map(|s| s as u64),
        content_hash: row.get(8)?,
        status: row.get(9)?,
        reversed: reversed_int != 0,
        reverses_journal_id: row.get(11)?,
        executed_at_ms: row.get(12)?,
        undone_at_ms: row.get(13)?,
    })
}

fn verify_plan_preflight(catalog: &Catalog, plan: &ActionPlan) -> Result<()> {
    let mut conflicts = Vec::new();
    let mut seen_sources: HashSet<String> = HashSet::with_capacity(plan.actions.len());
    let mut seen_targets: HashSet<String> = HashSet::with_capacity(plan.actions.len());
    let mut seen_item_tags: HashSet<(i64, String)> = HashSet::new();

    for action in &plan.actions {
        if action.kind == ActionKind::Tag {
            let Some(tag) = parse_tag_locator(&action.after_locator) else {
                conflicts.push(PreflightConflict {
                    action_index: action.action_index,
                    before_locator: action.before_locator.clone(),
                    after_locator: action.after_locator.clone(),
                    reason: "invalid tag locator".to_string(),
                });
                continue;
            };
            if !seen_item_tags.insert((action.item_id, tag.to_string())) {
                conflicts.push(PreflightConflict {
                    action_index: action.action_index,
                    before_locator: action.before_locator.clone(),
                    after_locator: action.after_locator.clone(),
                    reason: format!(
                        "duplicate tag '{tag}' on the same Item in the same Action plan"
                    ),
                });
            }
            match catalog.lookup_item_by_id(action.item_id)? {
                None => {
                    conflicts.push(PreflightConflict {
                        action_index: action.action_index,
                        before_locator: action.before_locator.clone(),
                        after_locator: action.after_locator.clone(),
                        reason: "source Item no longer exists in the Catalog".to_string(),
                    });
                }
                Some(record) => {
                    if record.status != ItemStatus::Active {
                        conflicts.push(PreflightConflict {
                            action_index: action.action_index,
                            before_locator: action.before_locator.clone(),
                            after_locator: action.after_locator.clone(),
                            reason: format!(
                                "source Item is '{}' in Catalog (expected 'active'); re-sync before executing",
                                record.status
                            ),
                        });
                    } else if record.locator != action.before_locator {
                        conflicts.push(PreflightConflict {
                            action_index: action.action_index,
                            before_locator: action.before_locator.clone(),
                            after_locator: action.after_locator.clone(),
                            reason: format!(
                                "source Item locator changed in Catalog to '{}'",
                                record.locator
                            ),
                        });
                    } else if catalog.item_has_tag(action.item_id, tag)? {
                        conflicts.push(PreflightConflict {
                            action_index: action.action_index,
                            before_locator: action.before_locator.clone(),
                            after_locator: action.after_locator.clone(),
                            reason: format!("Item already has tag '{tag}'"),
                        });
                    }
                }
            }
            continue;
        }

        if !seen_sources.insert(action.before_locator.clone()) {
            conflicts.push(PreflightConflict {
                action_index: action.action_index,
                before_locator: action.before_locator.clone(),
                after_locator: action.after_locator.clone(),
                reason: "duplicate source Item appears more than once in the same Action plan"
                    .to_string(),
            });
        }

        if !seen_targets.insert(action.after_locator.clone()) {
            conflicts.push(PreflightConflict {
                action_index: action.action_index,
                before_locator: action.before_locator.clone(),
                after_locator: action.after_locator.clone(),
                reason:
                    "duplicate destination locator collides with another Action in the same plan"
                        .to_string(),
            });
        }

        match catalog.lookup_item_by_id(action.item_id)? {
            None => {
                conflicts.push(PreflightConflict {
                    action_index: action.action_index,
                    before_locator: action.before_locator.clone(),
                    after_locator: action.after_locator.clone(),
                    reason: "source Item no longer exists in the Catalog".to_string(),
                });
                continue;
            }
            Some(record) => {
                if record.status != ItemStatus::Active {
                    conflicts.push(PreflightConflict {
                        action_index: action.action_index,
                        before_locator: action.before_locator.clone(),
                        after_locator: action.after_locator.clone(),
                        reason: format!(
                            "source Item is '{}' in Catalog (expected 'active'); re-sync before executing",
                            record.status
                        ),
                    });
                } else if record.locator != action.before_locator {
                    conflicts.push(PreflightConflict {
                        action_index: action.action_index,
                        before_locator: action.before_locator.clone(),
                        after_locator: action.after_locator.clone(),
                        reason: format!(
                            "source Item locator changed in Catalog to '{}'",
                            record.locator
                        ),
                    });
                }
            }
        }

        match inspect_source_item(catalog, action.item_id, &action.before_locator) {
            Err(ConnectorError::SourceMissing(_)) => {
                conflicts.push(PreflightConflict {
                    action_index: action.action_index,
                    before_locator: action.before_locator.clone(),
                    after_locator: action.after_locator.clone(),
                    reason: "source Item is missing".to_string(),
                });
            }
            Err(err) => {
                conflicts.push(PreflightConflict {
                    action_index: action.action_index,
                    before_locator: action.before_locator.clone(),
                    after_locator: action.after_locator.clone(),
                    reason: format!("failed to inspect source Item: {err}"),
                });
            }
            Ok(snap) => {
                if snap.size_bytes != action.expected_size_bytes
                    || snap.modified_ns != action.expected_modified_ns
                    || snap.content_hash != action.expected_content_hash
                {
                    conflicts.push(PreflightConflict {
                        action_index: action.action_index,
                        before_locator: action.before_locator.clone(),
                        after_locator: action.after_locator.clone(),
                        reason: format!(
                            "source Item changed since indexing (indexed size={} hash={}.., current size={} hash={}..)",
                            action.expected_size_bytes,
                            &action.expected_content_hash[..action.expected_content_hash.len().min(12)],
                            snap.size_bytes,
                            &snap.content_hash[..snap.content_hash.len().min(12)],
                        ),
                    });
                }
            }
        }

        if locator_exists(catalog, &action.after_locator)? {
            conflicts.push(PreflightConflict {
                action_index: action.action_index,
                before_locator: action.before_locator.clone(),
                after_locator: action.after_locator.clone(),
                reason: "destination path already exists".to_string(),
            });
        } else if let Some(other) = catalog.lookup_item_for_action(&action.after_locator)?
            && other.id != action.item_id
        {
            conflicts.push(PreflightConflict {
                action_index: action.action_index,
                before_locator: action.before_locator.clone(),
                after_locator: action.after_locator.clone(),
                reason: format!(
                    "destination locator is already occupied in Catalog by item #{}",
                    other.id
                ),
            });
        }
    }

    if !conflicts.is_empty() {
        return Err(ActionError::PreflightFailed {
            plan_id: plan.id.clone(),
            conflicts,
        });
    }
    Ok(())
}

fn inspect_source_item(
    catalog: &Catalog,
    item_id: i64,
    locator: &str,
) -> std::result::Result<ItemSnapshot, ConnectorError> {
    if let Ok(Some(source)) = catalog.load_source_for_item(item_id)
        && let Ok(connector) = catalog.connector_for_source(&source)
    {
        return connector.inspect(locator);
    }
    LocalFolderConnector::inspect_item(Path::new(locator))
}

fn locator_exists(catalog: &Catalog, locator: &str) -> Result<bool> {
    if locator.starts_with(RCLONE_SCHEME) {
        let rclone = rclone_connector_for_locator(catalog, locator)?;
        return rclone.exists(locator).map_err(ActionError::Connector);
    }
    Ok(LocalFolderConnector::path_exists(Path::new(locator)))
}

fn rclone_connector_for_locator(catalog: &Catalog, locator: &str) -> Result<RcloneConnector> {
    let (remote, _) = RcloneConnector::parse_locator(locator).ok_or_else(|| {
        ActionError::Connector(ConnectorError::InvalidLocator(locator.to_string()))
    })?;
    let root = format!("{remote}:");
    Ok(RcloneConnector::new(root).with_binary(catalog.rclone_bin()))
}

fn execute_move_locator(
    catalog: &Catalog,
    from_locator: &str,
    to_locator: &str,
) -> Result<ItemSnapshot> {
    if from_locator.starts_with(PHOTOS_SCHEME) || to_locator.starts_with(PHOTOS_SCHEME) {
        return Err(ActionError::Connector(ConnectorError::UnsupportedMutation(
            format!(
                "Apple Photos libraries are read-only; refusing move '{from_locator}' -> '{to_locator}'"
            ),
        )));
    }

    let from_is_rclone = from_locator.starts_with(RCLONE_SCHEME);
    let to_is_rclone = to_locator.starts_with(RCLONE_SCHEME);

    if !from_is_rclone && IcloudDriveConnector::is_cloud_only_path(Path::new(from_locator)) {
        return Err(ActionError::Connector(ConnectorError::CloudOnlyItem(
            from_locator.to_string(),
        )));
    }

    match (from_is_rclone, to_is_rclone) {
        (true, true) => {
            let rclone = rclone_connector_for_locator(catalog, from_locator)?;
            rclone
                .move_within(from_locator, to_locator)
                .map_err(ActionError::Connector)
        }
        (true, false) => {
            let rclone = rclone_connector_for_locator(catalog, from_locator)?;
            rclone
                .move_to_local(from_locator, Path::new(to_locator))
                .map_err(ActionError::Connector)
        }
        (false, true) => {
            let rclone = rclone_connector_for_locator(catalog, to_locator)?;
            rclone
                .move_from_local(Path::new(from_locator), to_locator)
                .map_err(ActionError::Connector)
        }
        (false, false) => {
            if let Some(source) = catalog.find_matching_source_for_locator(from_locator)? {
                let connector = catalog.connector_for_source(&source)?;
                return connector
                    .move_within(from_locator, to_locator)
                    .map_err(ActionError::Connector);
            }
            let local_root = Path::new(from_locator)
                .parent()
                .unwrap_or_else(|| Path::new("."));
            LocalFolderConnector::new(local_root)
                .move_within(from_locator, to_locator)
                .map_err(ActionError::Connector)
        }
    }
}

fn execute_export_action(
    catalog: &Catalog,
    item_id: i64,
    before_locator: &str,
    after_locator: &str,
) -> Result<ItemSnapshot> {
    let dest = Path::new(after_locator);
    if LocalFolderConnector::path_exists(dest) {
        return Err(ActionError::Connector(ConnectorError::DestinationExists(
            after_locator.to_string(),
        )));
    }
    let source = catalog
        .load_source_for_item(item_id)?
        .ok_or_else(|| ActionError::ItemNotFound(before_locator.to_string()))?;
    let connector = catalog.connector_for_source(&source)?;
    let materialized = connector.materialize(before_locator)?;
    if let Some(parent) = dest.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::copy(materialized.path(), dest)?;
    drop(materialized);
    LocalFolderConnector::inspect_item(dest).map_err(ActionError::Connector)
}

fn resolve_target_source_and_relative_path(
    catalog: &Catalog,
    fallback_source_id: i64,
    locator: &str,
) -> Result<(i64, String)> {
    if let Some(src) = catalog.find_matching_source_for_locator(locator)? {
        if src.kind == SourceKind::Rclone
            && let Some((_, full_rel)) = RcloneConnector::parse_locator(locator)
            && let Some((_, src_sub)) = RcloneConnector::split_remote_root(&src.root_locator)
        {
            let rel = if src_sub.is_empty() {
                full_rel.to_string()
            } else {
                full_rel
                    .strip_prefix(&format!("{src_sub}/"))
                    .unwrap_or(full_rel)
                    .to_string()
            };
            return Ok((src.id, rel));
        }
        let rel = Path::new(locator)
            .strip_prefix(Path::new(&src.root_locator))
            .unwrap_or_else(|_| Path::new(locator))
            .to_string_lossy()
            .replace('\\', "/");
        return Ok((src.id, rel));
    }
    Ok((fallback_source_id, locator.replace('\\', "/")))
}

fn load_plan_items(conn: &rusqlite::Connection, plan_id: &str) -> Result<Vec<ActionPlanItem>> {
    let mut stmt = conn.prepare(
        "SELECT action_index, action_kind, item_id, source_id, source_name,
                before_locator, after_locator, expected_size_bytes, expected_modified_ns,
                expected_content_hash, approval_status, matched_rule, reason
         FROM action_plan_items
         WHERE plan_id = ?1
         ORDER BY action_index ASC",
    )?;
    let rows = stmt.query_map(params![plan_id], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, i64>(2)?,
            row.get::<_, i64>(3)?,
            row.get::<_, String>(4)?,
            row.get::<_, String>(5)?,
            row.get::<_, String>(6)?,
            row.get::<_, i64>(7)?,
            row.get::<_, i64>(8)?,
            row.get::<_, String>(9)?,
            row.get::<_, String>(10)?,
            row.get::<_, Option<String>>(11)?,
            row.get::<_, Option<String>>(12)?,
        ))
    })?;

    let mut items = Vec::new();
    for row in rows {
        let (
            action_index,
            kind_str,
            item_id,
            source_id,
            source_name,
            before_locator,
            after_locator,
            expected_size_bytes,
            expected_modified_ns,
            expected_content_hash,
            approval_str,
            matched_rule,
            reason,
        ) = row?;
        items.push(ActionPlanItem {
            action_index: action_index as usize,
            kind: ActionKind::parse(&kind_str)?,
            item_id,
            source_id,
            source_name,
            before_locator,
            after_locator,
            expected_size_bytes: expected_size_bytes as u64,
            expected_modified_ns,
            expected_content_hash,
            approval_status: ActionApprovalStatus::parse(&approval_str)?,
            matched_rule,
            reason,
        });
    }
    Ok(items)
}
