//! One inventory per scan. Sync materializes exactly the rendered bytes it
//! fingerprinted, without reopening a live database for every Item.
use super::{
    Connector, ConnectorError, ExecutorRef, IcloudDriveConnector, ItemMediaKind,
    LocalFolderConnector, MaterializedItem, MediaHints, Participants, ScannedItem, SourceKind,
};
use std::{
    cell::RefCell,
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

/// The process umask alone can leave temporary directories world-readable.
pub(super) fn private_dir() -> std::io::Result<tempfile::TempDir> {
    let mut builder = tempfile::Builder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(fs::Permissions::from_mode(0o700));
    }
    builder.tempdir()
}

pub(super) fn temporary(name: &str, bytes: &[u8]) -> Result<MaterializedItem, ConnectorError> {
    let dir = private_dir()?;
    let path = dir.path().join(name);
    fs::write(&path, bytes)?;
    Ok(MaterializedItem::temporary(path, dir))
}

pub(super) fn library() -> Option<PathBuf> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(|h| PathBuf::from(h).join("Library"))
}

pub(super) fn root_id(root: &Path) -> Result<String, ConnectorError> {
    Ok(LocalFolderConnector::hash_str(&root.canonicalize()?.to_string_lossy())[..24].to_owned())
}

pub(super) fn component(name: &str) -> String {
    let clean = name.trim().replace(['/', '\\', '\n', '\r', '\0'], " ");
    match clean.as_str() {
        "" | "." | ".." => "Untitled".to_owned(),
        _ => clean,
    }
}

pub(super) fn date(ns: Option<i64>) -> String {
    ns.and_then(|v| OffsetDateTime::from_unix_timestamp_nanos(v.into()).ok())
        .and_then(|dt| dt.format(&Rfc3339).ok())
        .unwrap_or_else(|| "unknown".into())
}

// Database filenames and persisted locators are untrusted. Check each ancestor
// before looking at the next one, including when reusing a cached preview.
pub(super) fn local_path(root: &Path, relative: &Path) -> std::io::Result<Option<PathBuf>> {
    Ok(local_entry(root, relative)?.filter(|path| path.is_file()))
}

pub(super) fn local_entry(root: &Path, relative: &Path) -> std::io::Result<Option<PathBuf>> {
    let mut path = root.to_owned();
    for component in relative.components() {
        let std::path::Component::Normal(name) = component else {
            return Ok(None);
        };
        path.push(name);
        let meta = match fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                ) =>
            {
                return Ok(None);
            }
            Err(e) => return Err(e),
        };
        if meta.is_symlink() || IcloudDriveConnector::is_dataless_metadata(&meta) {
            return Ok(None);
        }
    }
    Ok((path != root).then_some(path))
}

pub(super) fn media_kind(path: &Path) -> Option<ItemMediaKind> {
    LocalFolderConnector::classify_extension(path).filter(|kind| {
        *kind != ItemMediaKind::Text || super::DocumentFormat::from_path(path).is_some()
    })
}

enum Content {
    Text(String),
    Local(PathBuf),
    Deferred(Box<dyn Fn() -> Result<MaterializedItem, ConnectorError>>),
}

#[derive(Default)]
pub(super) struct Inventory {
    pub(super) uncertain_absence: Option<&'static str>,
    root: Option<PathBuf>,
    items: Vec<ScannedItem>,
    content: HashMap<String, Content>,
    hints: HashMap<String, MediaHints>,
    pub(super) people: Participants,
    executor_refs: HashMap<String, ExecutorRef>,
    executor_facts: HashMap<String, Vec<(String, String)>>,
}

impl Inventory {
    pub(super) fn under(root: &Path) -> Self {
        Self {
            root: Some(root.to_owned()),
            ..Default::default()
        }
    }

    pub(super) fn contains(&self, locator: &str) -> bool {
        self.content.contains_key(locator)
    }

    pub(super) fn has_executor_ref_id(&self, id: &str) -> bool {
        self.executor_refs.values().any(|r| r.id == id)
    }

    pub(super) fn set_executor_ref(&mut self, locator: String, app: String, id: String) {
        self.executor_refs.insert(locator, ExecutorRef { app, id });
    }

    pub(super) fn set_executor_facts(&mut self, locator: String, facts: Vec<(String, String)>) {
        self.executor_facts.insert(locator, facts);
    }

    pub(super) fn deferred(
        &mut self,
        item: ScannedItem,
        load: impl Fn() -> Result<MaterializedItem, ConnectorError> + 'static,
    ) {
        self.content
            .insert(item.locator.clone(), Content::Deferred(Box::new(load)));
        self.items.push(item);
    }

    pub(super) fn text(
        &mut self,
        locator: String,
        relative_path: String,
        text: String,
        captured_at_ns: Option<i64>,
        modified: Option<i64>,
    ) -> &mut MediaHints {
        self.items.push(ScannedItem {
            locator: locator.clone(),
            relative_path,
            media_kind: ItemMediaKind::Text,
            size_bytes: text.len() as u64,
            modified_ns: modified.or(captured_at_ns).unwrap_or_default(),
            content_hash_hint: Some(LocalFolderConnector::hash_str(&text)),
            metadata_note: None,
            cloud_only: false,
            still_preview: false,
            document_format: None,
        });
        self.content.insert(locator.clone(), Content::Text(text));
        self.hints
            .entry(locator)
            .insert_entry(MediaHints {
                captured_at_ns,
                ..Default::default()
            })
            .into_mut()
    }

    pub(super) fn local(
        &mut self,
        locator: String,
        relative_path: String,
        path: PathBuf,
        media_kind: ItemMediaKind,
        hints: MediaHints,
        metadata_note: Option<String>,
    ) -> Result<(), ConnectorError> {
        let meta = match fs::symlink_metadata(&path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            result => result?,
        };
        if !meta.is_file() || IcloudDriveConnector::is_dataless_metadata(&meta) {
            return Ok(());
        }
        self.items.push(ScannedItem {
            locator: locator.clone(),
            relative_path,
            media_kind,
            size_bytes: meta.len(),
            modified_ns: meta
                .modified()?
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos() as i64,
            content_hash_hint: None,
            metadata_note,
            cloud_only: false,
            still_preview: false,
            document_format: None,
        });
        self.hints.insert(locator.clone(), hints);
        self.content.insert(locator, Content::Local(path));
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn text_values(&self) -> Vec<&str> {
        self.items
            .iter()
            .filter_map(|item| match self.content.get(&item.locator) {
                Some(Content::Text(s)) => Some(s.as_str()),
                _ => None,
            })
            .collect()
    }

    fn materialize(&self, locator: &str) -> Result<MaterializedItem, ConnectorError> {
        match self.content.get(locator) {
            Some(Content::Text(text)) => temporary("item.txt", text.as_bytes()),
            Some(Content::Deferred(load)) => load(),
            Some(Content::Local(path)) => {
                let local = if let Some(root) = &self.root {
                    let relative = path
                        .strip_prefix(root)
                        .map_err(|_| ConnectorError::InvalidLocator(locator.into()))?;
                    local_path(root, relative)?.is_some()
                } else {
                    fs::symlink_metadata(path)?.is_file()
                };
                if !local || IcloudDriveConnector::is_cloud_only_path(path) {
                    return Err(ConnectorError::SourceMissing(locator.into()));
                }
                Ok(MaterializedItem::borrowed(path))
            }
            _ => Err(ConnectorError::SourceMissing(locator.into())),
        }
    }
}

pub(super) trait NativeSource {
    const KIND: SourceKind;
    fn cache(&self) -> &RefCell<Option<Inventory>>;
    fn load(&self) -> Result<Inventory, ConnectorError>;
}

impl<T: NativeSource> Connector for T {
    fn kind(&self) -> SourceKind {
        T::KIND
    }

    fn uncertain_absence(&self) -> Option<&'static str> {
        self.cache()
            .borrow()
            .as_ref()
            .and_then(|inventory| inventory.uncertain_absence)
    }

    fn scan(&self) -> Result<Vec<ScannedItem>, ConnectorError> {
        self.cache().take();
        let mut inventory = self.load()?;
        let mut items = std::mem::take(&mut inventory.items);
        items.sort_unstable_by(|a, b| a.locator.cmp(&b.locator));
        self.cache().replace(Some(inventory));
        Ok(items)
    }

    fn materialize(&self, locator: &str) -> Result<MaterializedItem, ConnectorError> {
        match self.cache().borrow().as_ref() {
            Some(inventory) => inventory.materialize(locator),
            None => self.load()?.materialize(locator),
        }
    }

    fn participants(&self) -> Result<Participants, ConnectorError> {
        match self.cache().borrow().as_ref() {
            Some(inventory) => Ok(inventory.people.clone()),
            None => Ok(self.load()?.people),
        }
    }

    fn media_hints(&self) -> Result<HashMap<String, MediaHints>, ConnectorError> {
        match self.cache().borrow().as_ref() {
            Some(inventory) => Ok(inventory.hints.clone()),
            None => Ok(self.load()?.hints),
        }
    }

    fn executor_refs(&self) -> Result<HashMap<String, ExecutorRef>, ConnectorError> {
        match self.cache().borrow().as_ref() {
            Some(inventory) => Ok(inventory.executor_refs.clone()),
            None => Ok(self.load()?.executor_refs),
        }
    }

    fn executor_facts(&self) -> Result<HashMap<String, Vec<(String, String)>>, ConnectorError> {
        match self.cache().borrow().as_ref() {
            Some(inventory) => Ok(inventory.executor_facts.clone()),
            None => Ok(self.load()?.executor_facts),
        }
    }
}
