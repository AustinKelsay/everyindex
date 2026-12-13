//! Voice Memos recording metadata with a local-file fallback for partial backups.
use super::{
    ConnectorError, ItemMediaKind, LocalFolderConnector, MediaHints, SourceKind,
    native::{self, Inventory, NativeSource},
    sqlite_ro::{core_data_secs_to_unix_ns, marked, projection, snapshot, table_columns},
};
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
};

pub const VOICEMEMOS_SCHEME: &str = "voicememos://";

pub struct AppleVoiceMemosConnector {
    root: PathBuf,
    cache: RefCell<Option<Inventory>>,
}

impl AppleVoiceMemosConnector {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            cache: Default::default(),
        }
    }

    pub fn default_root() -> Option<PathBuf> {
        let library = native::library()?;
        let shared = library.join("Group Containers/group.com.apple.VoiceMemos.shared/Recordings");
        // Do not mistake a privacy denial on the current store for an absent store.
        match fs::metadata(&shared) {
            Ok(meta) if meta.is_dir() => Some(shared),
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => Some(shared),
            _ => Some(library.join("Application Support/com.apple.voicememos/Recordings")),
        }
    }
}

#[derive(Default)]
struct Memo {
    id: Option<String>,
    title: Option<String>,
    hints: MediaHints,
}

fn recordings(path: &Path) -> Result<HashMap<String, Option<Memo>>, ConnectorError> {
    let mut rows = HashMap::new();
    if !path.try_exists()? {
        return Ok(rows);
    }
    let db = snapshot(path)?;
    let cols = table_columns(&db, "ZCLOUDRECORDING")?;
    if !cols.contains("ZPATH") && !cols.contains("ZUNIQUEID") {
        return Err(ConnectorError::Database(
            "unrecognized Voice Memos schema".into(),
        ));
    }
    let fields = projection(
        &cols,
        &[
            "ZUNIQUEID",
            "ZPATH",
            "ZCUSTOMLABEL",
            "ZCUSTOMLABELFORSORTING",
            "ZENCRYPTEDTITLE",
            "ZDATE",
            "ZDURATION",
            "ZDELETED",
            "ZEVICTIONDATE",
            "ZDELETIONDATE",
            "ZMARKEDFORDELETION",
        ],
    );
    let mut stmt = db.prepare(&format!("SELECT {fields} FROM ZCLOUDRECORDING"))?;
    let mut query = stmt.query([])?;
    while let Some(r) = query.next()? {
        let text = |k: &str| r.get::<_, String>(k).ok().filter(|s| !s.trim().is_empty());
        let number = |k: &str| r.get::<_, f64>(k).ok().filter(|v| v.is_finite());
        let id = text("ZUNIQUEID").filter(|s| !s.contains(['/', '#']));
        // A DB path can be absolute, from another Mac or from a backup. It
        // is a lookup key only. Never open it or follow it out of Recordings.
        let Some(name) = text("ZPATH")
            .and_then(|s| {
                let path = url::Url::parse(&s)
                    .ok()
                    .and_then(|url| url.to_file_path().ok())
                    .unwrap_or_else(|| PathBuf::from(s));
                path.file_name()?.to_str().map(str::to_owned)
            })
            .or_else(|| id.as_ref().map(|s| format!("{s}.m4a")))
        else {
            continue;
        };
        let key = name.to_lowercase();
        if [
            "ZDELETED",
            "ZEVICTIONDATE",
            "ZDELETIONDATE",
            "ZMARKEDFORDELETION",
        ]
        .iter()
        .any(|k| marked(r, k))
        {
            // Keep tombstones so the filesystem fallback cannot revive these.
            rows.insert(key, None);
            continue;
        }
        let title = ["ZCUSTOMLABEL", "ZCUSTOMLABELFORSORTING", "ZENCRYPTEDTITLE"]
            .into_iter()
            .find_map(text);
        let hints = MediaHints {
            duration_ms: number("ZDURATION")
                .filter(|v| *v >= 0.)
                .map(|v| (v * 1000.).round() as i64),
            captured_at_ns: number("ZDATE")
                .map(core_data_secs_to_unix_ns)
                .filter(|v| *v > 0),
            ..Default::default()
        };
        rows.entry(key).or_insert(Some(Memo { id, title, hints }));
    }
    Ok(rows)
}

impl NativeSource for AppleVoiceMemosConnector {
    const KIND: SourceKind = SourceKind::AppleVoiceMemos;
    fn cache(&self) -> &RefCell<Option<Inventory>> {
        &self.cache
    }

    fn load(&self) -> Result<Inventory, ConnectorError> {
        let prefix = format!("{VOICEMEMOS_SCHEME}{}", native::root_id(&self.root)?);
        let mut rows = recordings(&self.root.join("CloudRecordings.db"))?;
        let mut inventory = Inventory::default();
        let mut seen = HashSet::new();
        for entry in fs::read_dir(&self.root)? {
            let entry = entry?;
            let path = entry.path();
            if !entry.file_type()?.is_file()
                || !path
                    .extension()
                    .is_some_and(|e| e.eq_ignore_ascii_case("m4a"))
            {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            let memo = match rows.get_mut(&name.to_lowercase()) {
                Some(None) => continue,
                Some(Some(memo)) => std::mem::take(memo),
                None => Memo::default(),
            };
            let id = memo
                .id
                .unwrap_or_else(|| LocalFolderConnector::hash_str(&name));
            if !seen.insert(id.clone()) {
                continue;
            }
            let title = memo.title.as_deref().unwrap_or_else(|| {
                path.file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("Recording")
            });
            let relative_path = format!("{}.m4a", native::component(title));
            let mut note = format!(
                "Title: {title}\nDate: {}",
                native::date(memo.hints.captured_at_ns)
            );
            if let Some(ms) = memo.hints.duration_ms {
                note.push_str(&format!("\nDuration: {ms} ms"));
            }
            inventory.local(
                format!("{prefix}/{id}"),
                relative_path,
                path,
                ItemMediaKind::Audio,
                memo.hints,
                Some(note),
            )?;
        }
        Ok(inventory)
    }
}
