//! Local browser profiles. No network access, browser process, cookies or page bodies.
use super::{
    ConnectorError, LocalFolderConnector, SourceKind,
    native::{self, Inventory, NativeSource},
    sqlite_ro::{core_data_secs_to_unix_ns, projection, snapshot, table_columns},
};
use plist::Value as Plist;
use serde_json::Value as Json;
use std::{
    cell::RefCell,
    collections::BTreeMap,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};
use url::Url;

pub const BROWSER_SCHEME: &str = "browser://";

pub struct BrowserConnector {
    root: PathBuf,
    cache: RefCell<Option<Inventory>>,
}

impl BrowserConnector {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            cache: Default::default(),
        }
    }

    /// Default Ardia (Chromium) and Safari profiles, in discovery order.
    pub fn default_profiles() -> Option<(PathBuf, PathBuf)> {
        let library = native::library()?;
        Some((
            library.join("Application Support/Ardia/Default"),
            library.join("Safari"),
        ))
    }

    pub fn default_root() -> Option<PathBuf> {
        let (ardia, safari) = Self::default_profiles()?;
        Some(if ardia.is_dir() { ardia } else { safari })
    }
}

fn webkit_ns(micros: i64) -> Option<i64> {
    micros
        .checked_sub(11_644_473_600_000_000)?
        .checked_mul(1000)
}

struct Page {
    title: String,
    folder: Option<String>,
    date: Option<i64>,
    visits: Option<i64>,
}

#[derive(Default)]
struct Pages(BTreeMap<Url, Page>);

impl Pages {
    fn add(
        &mut self,
        raw: &str,
        title: &str,
        folder: Option<String>,
        date: Option<i64>,
        visits: Option<i64>,
    ) {
        let Ok(mut url) = Url::parse(raw.trim()) else {
            return;
        };
        let title = title.trim();
        if !matches!(url.scheme(), "https" | "http")
            || url.host_str().is_none()
            || (folder.is_none() && title.is_empty())
        {
            return;
        }
        // Strip credentials, default ports (Url), and in-page fragments. Keep
        // queries because they can identify distinct documents on the same site.
        let _ = url.set_username("");
        let _ = url.set_password(None);
        url.set_fragment(None);
        let title = if title.is_empty() {
            url.host_str().unwrap()
        } else {
            title
        };
        let mut page = Page {
            title: title.into(),
            folder,
            date,
            visits,
        };
        if let Some(old) = self.0.get_mut(&url) {
            // Prefer a saved title and folder, then the most recent titled visit.
            if (old.folder.is_some(), old.date, &old.title)
                >= (page.folder.is_some(), page.date, &page.title)
            {
                old.date = old.date.or(page.date);
                return;
            }
            page.date = page.date.or(old.date);
        }
        self.0.insert(url, page);
    }

    fn chromium_bookmarks(&mut self, node: &Json, parent: &str) {
        let title = node["name"].as_str().unwrap_or_default();
        if let Some(url) = node["url"].as_str() {
            let raw = &node["date_added"];
            let date = raw
                .as_i64()
                .or_else(|| raw.as_str()?.parse().ok())
                .and_then(webkit_ns);
            self.add(url, title, Some(parent.into()), date, None);
        } else if let Some(children) = node["children"].as_array() {
            let folder = subfolder(parent, title);
            for child in children {
                self.chromium_bookmarks(child, &folder);
            }
        }
    }

    fn safari_bookmarks(&mut self, node: &Plist, parent: &str) {
        let Some(dict) = node.as_dictionary() else {
            return;
        };
        let title = dict
            .get("Title")
            .and_then(Plist::as_string)
            .unwrap_or_default();
        if let Some(url) = dict.get("URLString").and_then(Plist::as_string) {
            let title = dict
                .get("URIDictionary")
                .and_then(Plist::as_dictionary)
                .and_then(|d| d.get("title"))
                .and_then(Plist::as_string)
                .unwrap_or(title);
            let date = dict
                .get("DateAdded")
                .or_else(|| dict.get("ReadingList")?.as_dictionary()?.get("DateAdded"))
                .and_then(|v| {
                    if let Some(date) = v.as_date() {
                        return SystemTime::from(date)
                            .duration_since(UNIX_EPOCH)
                            .ok()?
                            .as_nanos()
                            .try_into()
                            .ok();
                    }
                    v.as_real()
                        .or_else(|| v.as_signed_integer().map(|n| n as f64))
                        .map(core_data_secs_to_unix_ns)
                });
            self.add(url, title, Some(parent.into()), date, None);
        } else if let Some(children) = dict.get("Children").and_then(Plist::as_array) {
            let folder = subfolder(parent, title);
            for child in children {
                self.safari_bookmarks(child, &folder);
            }
        }
    }

    fn chromium_history(&mut self, path: &Path) -> Result<(), ConnectorError> {
        let db = snapshot(path)?;
        let cols = table_columns(&db, "urls")?;
        if !cols.contains("URL") || !cols.contains("TITLE") {
            return Err(ConnectorError::Database(
                "unrecognized Chromium history schema".into(),
            ));
        }
        let fields = projection(&cols, &["URL", "TITLE", "LAST_VISIT_TIME", "VISIT_COUNT"]);
        let mut stmt = db.prepare(&format!("SELECT {fields} FROM urls WHERE trim(title)<>''"))?;
        let mut rows = stmt.query([])?;
        while let Some(r) = rows.next()? {
            if let (Ok(url), Ok(title)) = (r.get::<_, String>(0), r.get::<_, String>(1)) {
                self.add(
                    &url,
                    &title,
                    None,
                    r.get("LAST_VISIT_TIME").ok().and_then(webkit_ns),
                    r.get("VISIT_COUNT").ok(),
                );
            }
        }
        Ok(())
    }

    fn safari_history(&mut self, path: &Path) -> Result<(), ConnectorError> {
        let db = snapshot(path)?;
        let count = if table_columns(&db, "history_items")?.contains("VISIT_COUNT") {
            "i.visit_count"
        } else {
            "NULL"
        };
        // SQLite takes the bare title from the row supplying the sole MAX.
        let mut stmt = db.prepare(&format!(
            "SELECT i.url,v.title,MAX(v.visit_time),{count}
            FROM history_items i JOIN history_visits v ON v.history_item=i.id
            WHERE trim(v.title)<>'' GROUP BY i.id"
        ))?;
        let mut rows = stmt.query([])?;
        while let Some(r) = rows.next()? {
            if let (Ok(url), Ok(title)) = (r.get::<_, String>(0), r.get::<_, String>(1)) {
                self.add(
                    &url,
                    &title,
                    None,
                    r.get(2).ok().map(core_data_secs_to_unix_ns),
                    r.get(3).ok(),
                );
            }
        }
        Ok(())
    }
}

fn subfolder(parent: &str, title: &str) -> String {
    if title.trim().is_empty() {
        parent.into()
    } else if parent.is_empty() {
        native::component(title)
    } else {
        format!("{parent}/{}", native::component(title))
    }
}

impl NativeSource for BrowserConnector {
    const KIND: SourceKind = SourceKind::Browser;
    fn cache(&self) -> &RefCell<Option<Inventory>> {
        &self.cache
    }

    fn load(&self) -> Result<Inventory, ConnectorError> {
        let mut pages = Pages::default();
        let mut found = false;
        for name in ["History", "History.db", "Bookmarks", "Bookmarks.plist"] {
            let path = self.root.join(name);
            if !path.try_exists()? {
                continue;
            }
            found = true;
            match name {
                "History" => pages.chromium_history(&path)?,
                "History.db" => pages.safari_history(&path)?,
                "Bookmarks" => {
                    let data: Json = serde_json::from_reader(std::io::BufReader::new(
                        super::sqlite_ro::local_file(&path)?,
                    ))
                    .map_err(|e| {
                        ConnectorError::Database(format!("invalid Bookmarks JSON: {e}"))
                    })?;
                    let roots = data["roots"].as_object().ok_or_else(|| {
                        ConnectorError::Database("missing Bookmarks roots".into())
                    })?;
                    for node in roots.values() {
                        pages.chromium_bookmarks(node, "");
                    }
                }
                _ => {
                    let data = Plist::from_reader(std::io::BufReader::new(
                        super::sqlite_ro::local_file(&path)?,
                    ))
                    .map_err(|e| {
                        ConnectorError::Database(format!("invalid Bookmarks.plist: {e}"))
                    })?;
                    pages.safari_bookmarks(&data, "");
                }
            }
        }
        if !found {
            return Err(ConnectorError::InvalidRoot(
                "no local bookmarks or history in browser profile".into(),
            ));
        }
        let prefix = format!("{BROWSER_SCHEME}{}", native::root_id(&self.root)?);
        let mut inventory = Inventory::default();
        for (url, page) in pages.0 {
            let domain = url.host_str().unwrap();
            let (kind, folder, detail) = match page.folder {
                Some(folder) => {
                    let folder = if folder.is_empty() {
                        "Bookmarks".into()
                    } else {
                        folder
                    };
                    let detail = format!("Folder: {folder}");
                    ("bookmark", folder, detail)
                }
                None => (
                    "history",
                    domain.into(),
                    page.visits
                        .map_or_else(|| "Visited: yes".into(), |n| format!("Visited: {n}")),
                ),
            };
            let text = format!(
                "Title: {}\nURL: {url}\nDomain: {domain}\n{detail}\nDate: {}\nKind: {kind}\n",
                page.title,
                native::date(page.date)
            );
            let locator = format!("{prefix}/{}", LocalFolderConnector::hash_str(url.as_str()));
            let path = format!("{folder}/{}.txt", native::component(&page.title));
            inventory.text(locator, path, text, page.date, page.date);
        }
        Ok(inventory)
    }
}
