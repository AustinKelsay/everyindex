//! Apple Notes. Only active, unlocked notes are eligible for body decoding.
use super::{
    ConnectorError, ItemMediaKind, LocalFolderConnector, MediaHints, SourceKind,
    native::{self, Inventory, NativeSource},
    sqlite_ro::{core_data_secs_to_unix_ns, marked, snapshot, table_columns},
};
use rusqlite::OptionalExtension;
use std::{cell::RefCell, collections::HashMap, io::Read, path::PathBuf};

pub const NOTES_SCHEME: &str = "notes://";

pub struct AppleNotesConnector {
    root: PathBuf,
    cache: RefCell<Option<Inventory>>,
}

impl AppleNotesConnector {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        let mut root = root.into();
        if root.ends_with("NoteStore.sqlite") && !root.is_dir() {
            root.pop();
            if root.as_os_str().is_empty() {
                root.push(".");
            }
        }
        Self {
            root,
            cache: Default::default(),
        }
    }

    pub fn default_root() -> Option<PathBuf> {
        Some(native::library()?.join("Group Containers/group.com.apple.notes"))
    }
}

// Store.document (2) -> Document.note (3) -> Note.note_text (2).
// Ignore unknown fields. Invalid lengths, varints, groups and UTF-8 all
// return None so a single corrupt record can still use its snippet.
fn varint(data: &mut &[u8]) -> Option<u64> {
    let mut value = 0;
    for shift in (0..64).step_by(7) {
        let (&byte, rest) = data.split_first()?;
        *data = rest;
        if shift == 63 && byte > 1 {
            return None;
        }
        value |= u64::from(byte & 127) << shift;
        if byte < 128 {
            return Some(value);
        }
    }
    None
}

fn field(mut data: &[u8], number: u64) -> Option<&[u8]> {
    while !data.is_empty() {
        let key = varint(&mut data)?;
        if !(1..=0x1fff_ffff).contains(&(key >> 3)) {
            return None;
        }
        match key & 7 {
            0 => {
                varint(&mut data)?;
            }
            1 => data = data.get(8..)?,
            2 => {
                let len = usize::try_from(varint(&mut data)?).ok()?;
                let (value, rest) = data.split_at_checked(len)?;
                if key >> 3 == number {
                    return Some(value);
                }
                data = rest;
            }
            5 => data = data.get(4..)?,
            _ => return None,
        }
    }
    None
}

fn decode(bytes: &[u8]) -> Option<String> {
    let mut data = Vec::new();
    flate2::read::GzDecoder::new(bytes)
        .read_to_end(&mut data)
        .ok()?;
    let text = field(field(field(&data, 2)?, 3)?, 2)?;
    Some(std::str::from_utf8(text).ok()?.replace('\u{fffc}', ""))
}

struct Object {
    id: String,
    title: Option<String>,
    folder_title: Option<String>,
    folder: Option<i64>,
    data: Option<i64>,
    snippet: Option<String>,
    created: Option<i64>,
    modified: Option<i64>,
    owner: Option<i64>,
    media: Option<i64>,
    excluded: bool,
}

fn objects(db: &rusqlite::Connection) -> Result<HashMap<i64, Object>, ConnectorError> {
    let cols = table_columns(db, "ZICCLOUDSYNCINGOBJECT")?;
    if !cols.contains("Z_PK")
        || !["ZNOTEDATA", "ZTITLE1", "ZSNIPPET"]
            .iter()
            .any(|c| cols.contains(*c))
    {
        return Err(ConnectorError::Database("unrecognized Notes schema".into()));
    }
    let projected = super::sqlite_ro::projection(
        &cols,
        &[
            "Z_PK",
            "ZIDENTIFIER",
            "ZTITLE1",
            "ZTITLE2",
            "ZTITLE",
            "ZFOLDER",
            "ZFOLDER1",
            "ZNOTEDATA",
            "ZSNIPPET",
            "ZCREATIONDATE3",
            "ZCREATIONDATE2",
            "ZCREATIONDATE1",
            "ZCREATIONDATE",
            "ZMODIFICATIONDATE1",
            "ZMODIFICATIONDATE",
            "ZNOTE",
            "ZMEDIA",
            "ZISPASSWORDPROTECTED",
            "ZMARKEDFORDELETION",
        ],
    );
    let mut stmt = db.prepare(&format!("SELECT {projected} FROM ZICCLOUDSYNCINGOBJECT"))?;
    let rows = stmt.query_map([], |r| {
        let pk: i64 = r.get("Z_PK")?;
        let text = |key: &str| {
            r.get::<_, String>(key)
                .ok()
                .filter(|s| !s.trim().is_empty())
        };
        let number = |key: &str| r.get::<_, i64>(key).ok();
        let timestamp = |key: &&str| {
            r.get::<_, f64>(*key)
                .ok()
                .map(core_data_secs_to_unix_ns)
                .filter(|ns| *ns > 0)
        };
        let id = text("ZIDENTIFIER")
            .filter(|s| !s.contains(['/', '#']))
            .unwrap_or_else(|| pk.to_string());
        Ok((
            pk,
            Object {
                id,
                title: text("ZTITLE1"),
                folder_title: text("ZTITLE2").or_else(|| text("ZTITLE")),
                folder: number("ZFOLDER").or_else(|| number("ZFOLDER1")),
                data: number("ZNOTEDATA"),
                snippet: text("ZSNIPPET"),
                created: [
                    "ZCREATIONDATE3",
                    "ZCREATIONDATE2",
                    "ZCREATIONDATE1",
                    "ZCREATIONDATE",
                ]
                .iter()
                .find_map(timestamp),
                modified: ["ZMODIFICATIONDATE1", "ZMODIFICATIONDATE"]
                    .iter()
                    .find_map(timestamp),
                owner: number("ZNOTE"),
                media: number("ZMEDIA"),
                excluded: marked(r, "ZISPASSWORDPROTECTED") || marked(r, "ZMARKEDFORDELETION"),
            },
        ))
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

impl NativeSource for AppleNotesConnector {
    const KIND: SourceKind = SourceKind::AppleNotes;
    fn cache(&self) -> &RefCell<Option<Inventory>> {
        &self.cache
    }

    fn load(&self) -> Result<Inventory, ConnectorError> {
        self.inventory(true)
    }
}

impl AppleNotesConnector {
    /// One metadata snapshot per rerank pass, with no note body decoding.
    pub(crate) fn previews(root: &str) -> Result<Self, ConnectorError> {
        let connector = Self::new(root);
        connector.cache.replace(Some(connector.inventory(false)?));
        Ok(connector)
    }

    fn inventory(&self, include_text: bool) -> Result<Inventory, ConnectorError> {
        let root_meta = std::fs::symlink_metadata(&self.root)?;
        if root_meta.file_type().is_symlink() {
            return Err(ConnectorError::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "refusing to follow symlinked Notes root",
            )));
        }
        let prefix = format!("{NOTES_SCHEME}{}", native::root_id(&self.root)?);
        let note_store = self.root.join("NoteStore.sqlite");
        let has_note_store = !root_meta.is_file()
            && std::fs::symlink_metadata(&note_store)
                .is_ok_and(|m| !m.file_type().is_symlink() && m.is_file());
        if !has_note_store {
            if super::reading::is_reading_root(&self.root) {
                return super::reading::load_reading_inventory(&self.root, prefix, include_text);
            }
            if super::notion::is_notion_export_root(&self.root) {
                return super::notion::load_notion_inventory(&self.root, prefix, include_text);
            }
            return Err(ConnectorError::Database(format!(
                "no Apple Notes NoteStore.sqlite, reading highlights (Apple Books, Kindle), or Notion export found at {}",
                self.root.display()
            )));
        }
        let db = snapshot(&note_store)?;
        let objects = objects(&db)?;
        let data_cols = table_columns(&db, "ZICNOTEDATA")?;
        let by_note = data_cols.contains("ZNOTE")
            && (!data_cols.contains("Z_PK") || !objects.values().any(|o| o.data.is_some()));
        let mut body = if !data_cols.contains("ZDATA") {
            None
        } else if by_note {
            Some(db.prepare("SELECT ZDATA FROM ZICNOTEDATA WHERE ZNOTE=?1")?)
        } else if data_cols.contains("Z_PK") {
            Some(db.prepare("SELECT ZDATA FROM ZICNOTEDATA WHERE Z_PK=?1")?)
        } else {
            None
        };
        let mut inventory = Inventory::default();
        let mut active = HashMap::new();
        let mut restricted = objects.values().any(|o| o.excluded);
        let folders: std::collections::HashSet<_> =
            objects.values().filter_map(|o| o.folder).collect();
        for (&pk, note) in &objects {
            if folders.contains(&pk)
                || note.owner.is_some()
                || (note.data.is_none() && note.snippet.is_none() && note.title.is_none())
            {
                continue;
            }
            let folder = note.folder.and_then(|k| objects.get(&k));
            let folder_title = folder
                .and_then(|f| f.folder_title.as_deref().or(f.title.as_deref()))
                .unwrap_or("Notes");
            if note.excluded
                || folder_title.trim().eq_ignore_ascii_case("Recently Deleted")
                || folder.is_some_and(|f| {
                    f.excluded || f.id.to_ascii_lowercase().contains("recentlydeleted")
                })
            {
                restricted = true;
                continue;
            }
            let title = note.title.as_deref().unwrap_or("Untitled");
            let path = format!(
                "{}/{}",
                native::component(folder_title),
                native::component(title)
            );
            active.insert(pk, (path.clone(), note.created.or(note.modified)));
            if !include_text {
                continue;
            }
            let key = if by_note { Some(pk) } else { note.data };
            let decoded = match (&mut body, key) {
                (Some(stmt), Some(id)) => stmt
                    .query_row([id], |row| {
                        Ok(row.get_ref(0)?.as_blob().ok().and_then(decode))
                    })
                    .optional()?
                    .flatten(),
                _ => None,
            };
            let content = decoded
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .or(note.snippet.as_deref())
                .unwrap_or(title);
            let text = format!(
                "Title: {title}\nFolder: {folder_title}\nCreated: {}\nModified: {}\n\n{content}\n",
                native::date(note.created),
                native::date(note.modified)
            );

            inventory.text(
                format!("{prefix}/note/{}", note.id),
                format!("{path}.txt"),
                text,
                note.created.or(note.modified),
                note.modified,
            );
        }
        // An attachment may refer to a separate Media object. Only follow
        // identifiers into directories we enumerate, never a path from the DB.
        let mut parents = HashMap::new();
        for object in objects.values() {
            if let Some(owner) = object.owner {
                let parent = active.get(&owner).filter(|_| !object.excluded);
                parents.insert(object.id.as_str(), parent);
                if let Some(media) = object.media.and_then(|id| objects.get(&id)) {
                    parents.insert(media.id.as_str(), parent.filter(|_| !media.excluded));
                }
            }
        }
        let unlinked = parents.is_empty() && !restricted;
        for (pk, parent) in &active {
            parents
                .entry(objects[pk].id.as_str())
                .or_insert(Some(parent));
        }
        for file in media_files(&self.root)? {
            let Some(kind) = LocalFolderConnector::classify_extension(&file).filter(|k| {
                matches!(k, ItemMediaKind::Image | ItemMediaKind::Pdf)
                    || crate::connector::DocumentFormat::from_path(&file).is_some()
            }) else {
                continue;
            };
            if crate::connector::DocumentFormat::from_path(&file)
                == Some(crate::connector::DocumentFormat::Keynote)
                && crate::connector::is_pem_key_file(&file)
            {
                continue;
            }
            let rel = file.strip_prefix(&self.root).expect("walked under root");
            let mut parts = rel.iter();
            let directory = if parts.next() == Some(std::ffi::OsStr::new("Accounts")) {
                parts.nth(2)
            } else {
                parts.next()
            };
            let parent = directory
                .and_then(|part| parents.get(part.to_str()?))
                .or_else(|| parents.get(file.file_stem()?.to_str()?));
            let (base, captured_at_ns) = match parent {
                Some(Some((base, ts))) => (base.as_str(), *ts),
                None if unlinked => ("Attachments", None),
                _ => continue,
            };
            let id = LocalFolderConnector::hash_str(&rel.to_string_lossy());
            let name = file.file_name().unwrap().to_string_lossy();
            let relative_path = format!("{base}/{name}");
            inventory.local(
                format!("{prefix}/attachment/{id}"),
                relative_path,
                file,
                kind,
                MediaHints {
                    captured_at_ns,
                    ..Default::default()
                },
                None,
            )?;
        }
        Ok(inventory)
    }
}

// Restrict traversal to Media and FallbackImages, at the root or under
// Accounts/<account>. Do not descend into symlinks or cloud placeholders.
fn media_files(root: &std::path::Path) -> Result<Vec<PathBuf>, ConnectorError> {
    let mut files = Vec::new();
    let walk = walkdir::WalkDir::new(root)
        .follow_links(false)
        .into_iter()
        .filter_entry(|e| {
            if e.depth() == 0 {
                return true;
            }
            if e.file_type().is_symlink()
                || super::IcloudDriveConnector::is_cloud_only_path(e.path())
            {
                return false;
            }
            let mut parts = e.path().strip_prefix(root).unwrap().iter();
            match parts.next().and_then(|s| s.to_str()) {
                Some("Accounts") => matches!(
                    parts.nth(1).and_then(|s| s.to_str()),
                    None | Some("Media" | "FallbackImages")
                ),
                Some("Media" | "FallbackImages") => true,
                _ => false,
            }
        });
    for entry in walk {
        let e = entry?;
        if e.file_type().is_file() {
            files.push(e.into_path());
        }
    }
    Ok(files)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connector::Connector;
    use std::io::Write;

    #[test]
    fn reverse_note_reference_handles_unknown_fields_and_rejects_invalid_wire_data() {
        let dir = tempfile::tempdir().unwrap();
        let db = rusqlite::Connection::open(dir.path().join("NoteStore.sqlite")).unwrap();
        db.execute_batch("CREATE TABLE ZICCLOUDSYNCINGOBJECT(Z_PK INTEGER PRIMARY KEY,ZTITLE1 TEXT,ZSNIPPET TEXT);
            INSERT INTO ZICCLOUDSYNCINGOBJECT VALUES(1,'Memo','fallback');
            CREATE TABLE ZICNOTEDATA(Z_PK INTEGER PRIMARY KEY,ZNOTE INTEGER,ZDATA BLOB);").unwrap();
        let notes = AppleNotesConnector::new(dir.path());
        let render = |wire: &[u8]| {
            let mut gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
            gzip.write_all(wire).unwrap();
            db.execute(
                "INSERT OR REPLACE INTO ZICNOTEDATA VALUES(23,1,?1)",
                [gzip.finish().unwrap()],
            )
            .unwrap();
            let item = notes.scan().unwrap().pop().unwrap();
            let file = notes.materialize(&item.locator).unwrap();
            std::fs::read_to_string(file.path()).unwrap()
        };
        // Unknown fixed64, varint, fixed32 and bytes fields preceding a long string.
        let mut valid = vec![
            9, 0, 0, 0, 0, 0, 0, 0, 0, 8, 1, 13, 0, 0, 0, 0, 10, 1, 0, 18, 134, 1, 26, 131, 1, 18,
            128, 1,
        ];
        valid.extend([b'x'; 128]);
        assert!(render(&valid).contains(&"x".repeat(128)));
        for bad in [
            &[18, 5, 26, 3, 18, 1, 255][..],
            &[18, 127],
            &[0xff; 11],
            &[9, 1],
            &[11],
            &[0],
        ] {
            assert!(render(bad).contains("fallback"));
        }
    }
}
