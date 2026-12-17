//! Local browser profiles. No network access, browser process, cookies or page bodies.
use super::{
    ConnectorError, LocalFolderConnector, SourceKind,
    native::{self, Inventory, NativeSource},
    sqlite_ro::{core_data_secs_to_unix_ns, projection, snapshot, table_columns},
};
use plist::Value as Plist;
use serde_json::Value as Json;
use std::{
    borrow::Cow,
    cell::RefCell,
    collections::{BTreeMap, HashMap, HashSet},
    fs,
    io::Read,
    path::{Component, Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};
use url::Url;

pub const BROWSER_SCHEME: &str = "browser://";

const CHROMIUM_PROBE_FILES: &[&str] = &["History", "Bookmarks"];
const SAFARI_PROBE_FILES: &[&str] = &["History.db", "Bookmarks.plist"];
const GECKO_PROBE_FILES: &[&str] = &["places.sqlite"];
const MAX_PROFILES_INI_BYTES: u64 = 256 * 1024;
const MAX_BOOKMARK_FOLDER_DEPTH: usize = 64;

/// Supported local desktop browser families.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BrowserFamily {
    Ardia,
    Safari,
    Arc,
    Dia,
    Chrome,
    Brave,
    Edge,
    Vivaldi,
    Chromium,
    Firefox,
    Zen,
}

impl BrowserFamily {
    /// Discovery priority order. Keeps Ardia and Safari first for macOS compatibility.
    pub const ALL: &'static [Self] = &[
        Self::Ardia,
        Self::Safari,
        Self::Arc,
        Self::Dia,
        Self::Chrome,
        Self::Brave,
        Self::Edge,
        Self::Vivaldi,
        Self::Chromium,
        Self::Firefox,
        Self::Zen,
    ];

    /// Parses a browser CLI alias into its specific browser family.
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "ardia" => Some(Self::Ardia),
            "safari" => Some(Self::Safari),
            "arc" => Some(Self::Arc),
            "dia" => Some(Self::Dia),
            "chrome" | "google-chrome" | "google_chrome" => Some(Self::Chrome),
            "brave" => Some(Self::Brave),
            "edge" | "microsoft-edge" | "microsoft_edge" => Some(Self::Edge),
            "vivaldi" => Some(Self::Vivaldi),
            "chromium" => Some(Self::Chromium),
            "firefox" => Some(Self::Firefox),
            "zen" => Some(Self::Zen),
            _ => None,
        }
    }

    /// Short lowercase identifier suitable as a default Source name (e.g. `"firefox"`, `"chrome"`).
    pub const fn slug(self) -> &'static str {
        match self {
            Self::Ardia => "ardia",
            Self::Safari => "safari",
            Self::Arc => "arc",
            Self::Dia => "dia",
            Self::Chrome => "chrome",
            Self::Brave => "brave",
            Self::Edge => "edge",
            Self::Vivaldi => "vivaldi",
            Self::Chromium => "chromium",
            Self::Firefox => "firefox",
            Self::Zen => "zen",
        }
    }

    /// Fixed, privacy-safe display label for diagnostics and setup choices.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Ardia => "Ardia/Chromium",
            Self::Safari => "Safari",
            Self::Arc => "Arc",
            Self::Dia => "Dia",
            Self::Chrome => "Chrome",
            Self::Brave => "Brave",
            Self::Edge => "Edge",
            Self::Vivaldi => "Vivaldi",
            Self::Chromium => "Chromium",
            Self::Firefox => "Firefox",
            Self::Zen => "Zen",
        }
    }

    /// Expected read-only database or bookmark files inside a profile directory.
    pub const fn probe_files(self) -> &'static [&'static str] {
        match self {
            Self::Safari => SAFARI_PROBE_FILES,
            Self::Firefox | Self::Zen => GECKO_PROBE_FILES,
            Self::Ardia
            | Self::Arc
            | Self::Dia
            | Self::Chrome
            | Self::Brave
            | Self::Edge
            | Self::Vivaldi
            | Self::Chromium => CHROMIUM_PROBE_FILES,
        }
    }
}

/// A locally discovered browser profile directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredBrowserProfile {
    pub family: BrowserFamily,
    pub root: PathBuf,
    /// 1-based ordinal within `family` (1 is the primary/default profile).
    pub ordinal: usize,
}

impl DiscoveredBrowserProfile {
    /// Fixed, redacted label safe for `eidx doctor` and `eidx setup --dry-run`.
    /// Never exposes profile directory names, hashes, custom profile names, or paths.
    pub fn diagnostic_label(&self) -> Cow<'static, str> {
        if self.ordinal <= 1 {
            Cow::Borrowed(self.family.label())
        } else {
            Cow::Owned(format!(
                "{} (profile {})",
                self.family.label(),
                self.ordinal
            ))
        }
    }

    pub const fn probe_files(&self) -> &'static [&'static str] {
        self.family.probe_files()
    }
}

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

    /// Default macOS Ardia (Chromium) and Safari profile paths, in discovery order.
    pub fn default_profiles() -> Option<(PathBuf, PathBuf)> {
        let library = native::library()?;
        Some((
            library.join("Application Support/Ardia/Default"),
            library.join("Safari"),
        ))
    }

    /// Discovers existing local browser profiles across supported browsers on macOS and Linux.
    /// Does not launch browsers, create directories, follow symlinks, or read page/cookie data.
    pub fn discover_profiles() -> Vec<DiscoveredBrowserProfile> {
        let Some(home) = home_dir() else {
            return Vec::new();
        };
        let xdg_config = xdg_config_dir(&home);
        discover_profiles_in(&home, &xdg_config, cfg!(target_os = "macos"))
    }

    /// Resolves the primary discovered profile for a specific browser family.
    pub fn default_root_for(family: BrowserFamily) -> Option<PathBuf> {
        Self::discover_profiles()
            .into_iter()
            .find(|p| p.family == family)
            .map(|p| p.root)
    }

    /// Resolves the highest-priority existing local browser profile across supported browsers.
    /// Preserves macOS Ardia -> Safari fallback when no profiles exist yet.
    pub fn default_root() -> Option<PathBuf> {
        if let Some(first) = Self::discover_profiles().into_iter().next() {
            return Some(first.root);
        }
        let (ardia, safari) = Self::default_profiles()?;
        Some(if ardia.is_dir() { ardia } else { safari })
    }
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
}

fn xdg_config_dir(home: &Path) -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| home.join(".config"))
}

fn discover_profiles_in(
    home: &Path,
    xdg_config: &Path,
    is_macos: bool,
) -> Vec<DiscoveredBrowserProfile> {
    let mut discovered = Vec::new();
    for &family in BrowserFamily::ALL {
        let mut seen = HashSet::new();
        let mut family_roots = Vec::new();
        for base in family_base_dirs(family, home, xdg_config, is_macos) {
            let roots = match family {
                BrowserFamily::Safari => scan_safari_profile(&base),
                BrowserFamily::Firefox | BrowserFamily::Zen => scan_gecko_profiles(&base),
                BrowserFamily::Ardia
                | BrowserFamily::Arc
                | BrowserFamily::Dia
                | BrowserFamily::Chrome
                | BrowserFamily::Brave
                | BrowserFamily::Edge
                | BrowserFamily::Vivaldi
                | BrowserFamily::Chromium => scan_chromium_profiles(&base),
            };
            for root in roots {
                let key = fs::canonicalize(&root).unwrap_or_else(|_| root.clone());
                if seen.insert(key) {
                    family_roots.push(root);
                }
            }
        }
        for (idx, root) in family_roots.into_iter().enumerate() {
            discovered.push(DiscoveredBrowserProfile {
                family,
                root,
                ordinal: idx + 1,
            });
        }
    }
    discovered
}

fn family_base_dirs(
    family: BrowserFamily,
    home: &Path,
    xdg_config: &Path,
    is_macos: bool,
) -> Vec<PathBuf> {
    if is_macos {
        let library = home.join("Library");
        let app_support = library.join("Application Support");
        match family {
            BrowserFamily::Ardia => vec![app_support.join("Ardia")],
            BrowserFamily::Safari => vec![library.join("Safari")],
            BrowserFamily::Arc => vec![app_support.join("Arc/User Data")],
            BrowserFamily::Dia => vec![app_support.join("Dia/User Data")],
            BrowserFamily::Chrome => vec![app_support.join("Google/Chrome")],
            BrowserFamily::Brave => vec![app_support.join("BraveSoftware/Brave-Browser")],
            BrowserFamily::Edge => vec![app_support.join("Microsoft Edge")],
            BrowserFamily::Vivaldi => vec![app_support.join("Vivaldi")],
            BrowserFamily::Chromium => vec![app_support.join("Chromium")],
            BrowserFamily::Firefox => vec![app_support.join("Firefox")],
            BrowserFamily::Zen => vec![app_support.join("zen"), app_support.join("Zen")],
        }
    } else {
        match family {
            BrowserFamily::Ardia => vec![xdg_config.join("ardia"), xdg_config.join("Ardia")],
            BrowserFamily::Safari | BrowserFamily::Arc | BrowserFamily::Dia => Vec::new(),
            BrowserFamily::Chrome => vec![xdg_config.join("google-chrome")],
            BrowserFamily::Brave => vec![xdg_config.join("BraveSoftware/Brave-Browser")],
            BrowserFamily::Edge => vec![xdg_config.join("microsoft-edge")],
            BrowserFamily::Vivaldi => vec![xdg_config.join("vivaldi")],
            BrowserFamily::Chromium => vec![xdg_config.join("chromium")],
            BrowserFamily::Firefox => vec![
                home.join(".mozilla/firefox"),
                xdg_config.join("mozilla/firefox"),
            ],
            BrowserFamily::Zen => vec![home.join(".zen"), xdg_config.join("zen")],
        }
    }
}

fn is_real_dir(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.is_dir() && !m.file_type().is_symlink())
}

fn has_any_profile_file(dir: &Path, files: &[&str]) -> bool {
    for name in files {
        match fs::symlink_metadata(dir.join(name)) {
            Ok(meta) if !meta.file_type().is_symlink() => return true,
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => return true,
            _ => {}
        }
    }
    false
}

fn scan_safari_profile(dir: &Path) -> Vec<PathBuf> {
    match fs::symlink_metadata(dir) {
        Ok(meta) if meta.is_dir() && !meta.file_type().is_symlink() => {
            if has_any_profile_file(dir, SAFARI_PROBE_FILES)
                || fs::read_dir(dir)
                    .err()
                    .is_some_and(|e| e.kind() == std::io::ErrorKind::PermissionDenied)
            {
                vec![dir.to_path_buf()]
            } else {
                Vec::new()
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => vec![dir.to_path_buf()],
        _ => Vec::new(),
    }
}

fn scan_chromium_profiles(user_data_dir: &Path) -> Vec<PathBuf> {
    if !is_real_dir(user_data_dir) {
        return Vec::new();
    }
    let Ok(entries) = fs::read_dir(user_data_dir) else {
        return Vec::new();
    };
    let mut default_profile = None;
    let mut numbered: Vec<(Option<u64>, String, PathBuf)> = Vec::new();
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if !file_type.is_dir() || file_type.is_symlink() {
            continue;
        }
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        let path = entry.path();
        if !has_any_profile_file(&path, CHROMIUM_PROBE_FILES) {
            continue;
        }
        if name == "Default" {
            default_profile = Some(path);
        } else if let Some(suffix) = name.strip_prefix("Profile ")
            && !suffix.is_empty()
        {
            let num = suffix.parse::<u64>().ok();
            numbered.push((num, name, path));
        }
    }
    numbered.sort_by(|a, b| match (a.0, b.0) {
        (Some(an), Some(bn)) => an.cmp(&bn).then_with(|| a.1.cmp(&b.1)),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => a.1.cmp(&b.1),
    });
    let mut out = Vec::new();
    if let Some(default) = default_profile {
        out.push(default);
    }
    out.extend(numbered.into_iter().map(|(_, _, p)| p));
    out
}

#[derive(Default)]
struct IniProfile {
    path: Option<String>,
    is_relative: bool,
    is_default: bool,
}

fn read_bounded_ini(path: &Path) -> Option<String> {
    let meta = fs::symlink_metadata(path).ok()?;
    if !meta.is_file() || meta.file_type().is_symlink() || meta.len() > MAX_PROFILES_INI_BYTES {
        return None;
    }
    let mut file = fs::File::open(path).ok()?;
    let mut buf = String::new();
    file.by_ref()
        .take(MAX_PROFILES_INI_BYTES + 1)
        .read_to_string(&mut buf)
        .ok()?;
    if buf.len() as u64 > MAX_PROFILES_INI_BYTES {
        return None;
    }
    Some(buf)
}

fn parse_gecko_ini(contents: &str) -> (Vec<String>, Vec<IniProfile>) {
    let mut install_defaults = Vec::new();
    let mut profiles = Vec::new();
    let mut section = String::new();
    let mut current: Option<IniProfile> = None;

    let flush = |current: &mut Option<IniProfile>, profiles: &mut Vec<IniProfile>| {
        if let Some(profile) = current.take()
            && profile.path.is_some()
        {
            profiles.push(profile);
        }
    };

    for raw_line in contents.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if let Some(header) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            flush(&mut current, &mut profiles);
            section = header.trim().to_owned();
            if section.starts_with("Profile") {
                current = Some(IniProfile {
                    path: None,
                    is_relative: true,
                    is_default: false,
                });
            }
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        let value = value.trim();
        if section.starts_with("Install") {
            if key.eq_ignore_ascii_case("Default") && !value.is_empty() {
                install_defaults.push(value.to_owned());
            }
        } else if let Some(prof) = current.as_mut() {
            if key.eq_ignore_ascii_case("Path") && !value.is_empty() {
                prof.path = Some(value.to_owned());
            } else if key.eq_ignore_ascii_case("IsRelative") {
                prof.is_relative = value != "0";
            } else if key.eq_ignore_ascii_case("Default") {
                prof.is_default = value == "1";
            }
        }
    }
    flush(&mut current, &mut profiles);
    (install_defaults, profiles)
}

fn resolve_gecko_profile_path(base_dir: &Path, raw: &str, is_relative: bool) -> Option<PathBuf> {
    let candidate = Path::new(raw);
    if is_relative {
        let mut resolved = base_dir.to_path_buf();
        let mut saw_normal = false;
        for comp in candidate.components() {
            match comp {
                Component::Normal(part) => {
                    saw_normal = true;
                    resolved.push(part);
                    let meta = fs::symlink_metadata(&resolved).ok()?;
                    if meta.file_type().is_symlink() || !meta.is_dir() {
                        return None;
                    }
                }
                _ => return None,
            }
        }
        saw_normal.then_some(resolved)
    } else if candidate.is_absolute() && is_real_dir(candidate) {
        Some(candidate.to_path_buf())
    } else {
        None
    }
}

fn scan_gecko_profiles(base_dir: &Path) -> Vec<PathBuf> {
    if !is_real_dir(base_dir) {
        return Vec::new();
    }

    let mut install_defaults = Vec::new();
    if let Some(text) = read_bounded_ini(&base_dir.join("installs.ini")) {
        let (defaults, _) = parse_gecko_ini(&text);
        install_defaults.extend(defaults);
    }

    let mut ini_profiles = Vec::new();
    if let Some(text) = read_bounded_ini(&base_dir.join("profiles.ini")) {
        let (defaults, profiles) = parse_gecko_ini(&text);
        install_defaults.extend(defaults);
        ini_profiles = profiles;
    }

    let mut priority = Vec::new();
    let mut default_flagged = Vec::new();
    let mut regular = Vec::new();

    for raw in &install_defaults {
        if let Some(path) = resolve_gecko_profile_path(base_dir, raw, true)
            .or_else(|| resolve_gecko_profile_path(base_dir, raw, false))
            && has_any_profile_file(&path, GECKO_PROBE_FILES)
        {
            priority.push(path);
        }
    }

    for prof in ini_profiles {
        let Some(raw) = prof.path else { continue };
        let Some(path) = resolve_gecko_profile_path(base_dir, &raw, prof.is_relative) else {
            continue;
        };
        if !has_any_profile_file(&path, GECKO_PROBE_FILES) {
            continue;
        }
        if prof.is_default {
            default_flagged.push(path);
        } else {
            regular.push(path);
        }
    }

    // Fallback scan for profiles not listed in profiles.ini (e.g. direct Profiles/* or Linux root).
    let mut fallback = Vec::new();
    for container in [base_dir.join("Profiles"), base_dir.to_path_buf()] {
        if !is_real_dir(&container) {
            continue;
        }
        let Ok(entries) = fs::read_dir(&container) else {
            continue;
        };
        let mut names = Vec::new();
        for entry in entries.flatten() {
            let Ok(ft) = entry.file_type() else { continue };
            if !ft.is_dir() || ft.is_symlink() {
                continue;
            }
            let path = entry.path();
            if has_any_profile_file(&path, GECKO_PROBE_FILES) {
                names.push((entry.file_name().to_string_lossy().into_owned(), path));
            }
        }
        names.sort_by(|a, b| a.0.cmp(&b.0));
        fallback.extend(names.into_iter().map(|(_, p)| p));
    }

    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for path in priority
        .into_iter()
        .chain(default_flagged)
        .chain(regular)
        .chain(fallback)
    {
        let key = fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
        if seen.insert(key) {
            out.push(path);
        }
    }
    out
}

fn webkit_ns(micros: i64) -> Option<i64> {
    micros
        .checked_sub(11_644_473_600_000_000)?
        .checked_mul(1000)
}

fn gecko_ns(micros: i64) -> Option<i64> {
    (micros > 0).then(|| micros.checked_mul(1000)).flatten()
}

struct GeckoFolder {
    parent: Option<i64>,
    title: String,
    guid: Option<String>,
}

fn resolve_gecko_folder(
    start_parent: Option<i64>,
    folders: &HashMap<i64, GeckoFolder>,
) -> Option<String> {
    let mut parts = Vec::new();
    let mut visited = HashSet::new();
    let mut cur = start_parent;
    while let Some(id) = cur {
        if visited.len() >= MAX_BOOKMARK_FOLDER_DEPTH || !visited.insert(id) {
            break;
        }
        let Some(folder) = folders.get(&id) else {
            break;
        };
        if folder.guid.as_deref() == Some("tags________") {
            return None;
        }
        let is_root = folder.guid.as_deref() == Some("root________")
            || (id == 1 && folder.parent.unwrap_or(0) == 0 && folder.title.trim().is_empty());
        if !is_root && !folder.title.trim().is_empty() {
            parts.push(native::component(&folder.title));
        }
        cur = folder.parent.filter(|&p| p > 0);
    }
    parts.reverse();
    Some(parts.join("/"))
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

    fn gecko_places(&mut self, path: &Path) -> Result<(), ConnectorError> {
        let db = snapshot(path)?;
        let places_cols = table_columns(&db, "moz_places")?;
        if !places_cols.contains("ID")
            || !places_cols.contains("URL")
            || !places_cols.contains("TITLE")
        {
            return Err(ConnectorError::Database(
                "unrecognized Firefox/Zen places.sqlite schema".into(),
            ));
        }

        let bookmark_cols = table_columns(&db, "moz_bookmarks")?;
        if bookmark_cols.contains("ID")
            && bookmark_cols.contains("TYPE")
            && bookmark_cols.contains("FK")
            && bookmark_cols.contains("PARENT")
            && bookmark_cols.contains("TITLE")
        {
            let folder_guid = if bookmark_cols.contains("GUID") {
                "guid"
            } else {
                "NULL"
            };
            let mut folder_stmt = db.prepare(&format!(
                "SELECT id, parent, title, {folder_guid} FROM moz_bookmarks WHERE type = 2"
            ))?;
            let mut folders = HashMap::new();
            let mut folder_rows = folder_stmt.query([])?;
            while let Some(r) = folder_rows.next()? {
                let Ok(id) = r.get::<_, i64>(0) else {
                    continue;
                };
                let parent = r.get::<_, Option<i64>>(1).ok().flatten();
                let title = r
                    .get::<_, Option<String>>(2)
                    .ok()
                    .flatten()
                    .unwrap_or_default();
                let guid = r.get::<_, Option<String>>(3).ok().flatten();
                folders.insert(
                    id,
                    GeckoFolder {
                        parent,
                        title,
                        guid,
                    },
                );
            }

            let date_added = if bookmark_cols.contains("DATEADDED") {
                "b.dateAdded"
            } else {
                "NULL"
            };
            let last_modified = if bookmark_cols.contains("LASTMODIFIED") {
                "b.lastModified"
            } else {
                "NULL"
            };
            let last_visit = if places_cols.contains("LAST_VISIT_DATE") {
                "p.last_visit_date"
            } else {
                "NULL"
            };
            let mut bm_stmt = db.prepare(&format!(
                "SELECT p.url, b.title, p.title, b.parent, COALESCE({date_added}, {last_modified}, {last_visit})
                 FROM moz_bookmarks b
                 JOIN moz_places p ON p.id = b.fk
                 WHERE b.type = 1"
            ))?;
            let mut bm_rows = bm_stmt.query([])?;
            while let Some(r) = bm_rows.next()? {
                let Ok(url) = r.get::<_, String>(0) else {
                    continue;
                };
                let bm_title = r
                    .get::<_, Option<String>>(1)
                    .ok()
                    .flatten()
                    .unwrap_or_default();
                let place_title = r
                    .get::<_, Option<String>>(2)
                    .ok()
                    .flatten()
                    .unwrap_or_default();
                let title = if bm_title.trim().is_empty() {
                    place_title
                } else {
                    bm_title
                };
                let parent = r.get::<_, Option<i64>>(3).ok().flatten();
                let Some(folder) = resolve_gecko_folder(parent, &folders) else {
                    continue;
                };
                let date = r.get::<_, Option<i64>>(4).ok().flatten().and_then(gecko_ns);
                self.add(&url, &title, Some(folder), date, None);
            }
        }

        let fields = projection(
            &places_cols,
            &["URL", "TITLE", "LAST_VISIT_DATE", "VISIT_COUNT"],
        );
        let mut filters = vec!["trim(title)<>''".to_owned()];
        if places_cols.contains("HIDDEN") {
            filters.push("COALESCE(hidden, 0) = 0".to_owned());
        }
        match (
            places_cols.contains("VISIT_COUNT"),
            places_cols.contains("LAST_VISIT_DATE"),
        ) {
            (true, true) => {
                filters.push("(COALESCE(visit_count, 0) > 0 OR last_visit_date IS NOT NULL)".into())
            }
            (true, false) => filters.push("COALESCE(visit_count, 0) > 0".into()),
            (false, true) => filters.push("last_visit_date IS NOT NULL".into()),
            (false, false) => {}
        }
        let sql = format!(
            "SELECT {fields} FROM moz_places WHERE {}",
            filters.join(" AND ")
        );
        let mut stmt = db.prepare(&sql)?;
        let mut rows = stmt.query([])?;
        while let Some(r) = rows.next()? {
            if let (Ok(url), Ok(title)) = (r.get::<_, String>(0), r.get::<_, String>(1)) {
                self.add(
                    &url,
                    &title,
                    None,
                    r.get("LAST_VISIT_DATE").ok().and_then(gecko_ns),
                    r.get("VISIT_COUNT").ok(),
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
        for name in [
            "History",
            "History.db",
            "Bookmarks",
            "Bookmarks.plist",
            "places.sqlite",
        ] {
            let path = self.root.join(name);
            if !path.try_exists()? {
                continue;
            }
            found = true;
            match name {
                "History" => pages.chromium_history(&path)?,
                "History.db" => pages.safari_history(&path)?,
                "places.sqlite" => pages.gecko_places(&path)?,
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connector::Connector;
    use rusqlite::Connection;
    use tempfile::TempDir;

    #[test]
    fn gecko_places_indexes_bookmarks_folders_and_history_while_skipping_tags_and_cycles() {
        let dir = TempDir::new().unwrap();
        let db = Connection::open(dir.path().join("places.sqlite")).unwrap();
        db.execute_batch(
            "PRAGMA journal_mode=WAL; PRAGMA locking_mode=EXCLUSIVE;
             CREATE TABLE moz_places(
                 id INTEGER PRIMARY KEY,
                 url LONGVARCHAR,
                 title LONGVARCHAR,
                 visit_count INTEGER DEFAULT 0,
                 hidden INTEGER DEFAULT 0,
                 last_visit_date INTEGER
             );
             CREATE TABLE moz_bookmarks(
                 id INTEGER PRIMARY KEY,
                 type INTEGER,
                 fk INTEGER,
                 parent INTEGER,
                 title LONGVARCHAR,
                 dateAdded INTEGER,
                 lastModified INTEGER,
                 guid TEXT
             );
             INSERT INTO moz_places VALUES
                 (1, 'https://docs.rs/everyindex#top', 'Fallback Place Title', 4, 0, 1704067200000000),
                 (2, 'https://zen-browser.app/docs', 'Zen Docs', 7, 0, 1704153600000000),
                 (3, 'https://hidden.example/redir', 'Redirect Hop', 2, 1, 1704153600000000),
                 (4, 'https://unvisited.example/ghost', 'Unvisited Entry', 0, 0, NULL),
                 (5, 'about:preferences', 'Settings', 3, 0, 1704153600000000),
                 (6, 'https://cycle.example/page', 'Cycle Page', 0, 0, NULL);
             INSERT INTO moz_bookmarks VALUES
                 (1, 2, NULL, 0, '', NULL, NULL, 'root________'),
                 (2, 2, NULL, 1, 'Bookmarks Toolbar', NULL, NULL, 'toolbar_____'),
                 (3, 2, NULL, 2, 'Rust', NULL, NULL, 'folder_rust_'),
                 (4, 2, NULL, 1, 'tags', NULL, NULL, 'tags________'),
                 (5, 2, NULL, 4, 'systems', NULL, NULL, 'tag_systems_'),
                 (6, 1, 1, 3, 'Everyindex Docs', 1704067200000000, NULL, 'bm_1________'),
                 (7, 1, 1, 5, NULL, 1704067200000000, NULL, 'bm_tag_dup__'),
                 (8, 2, NULL, 9, 'LoopA', NULL, NULL, 'loop_a______'),
                 (9, 2, NULL, 8, 'LoopB', NULL, NULL, 'loop_b______'),
                 (10, 1, 6, 8, '', 1704067200000000, NULL, 'bm_cycle____');
             BEGIN EXCLUSIVE;",
        )
        .unwrap();

        let connector = BrowserConnector::new(dir.path());
        let items = connector.scan().unwrap();
        assert_eq!(items.len(), 3);

        let bm = items
            .iter()
            .find(|i| i.relative_path == "Bookmarks Toolbar/Rust/Everyindex Docs.txt")
            .expect("bookmark path");
        let bm_text =
            fs::read_to_string(connector.materialize(&bm.locator).unwrap().path()).unwrap();
        assert!(bm_text.contains("Kind: bookmark"));
        assert!(bm_text.contains("Folder: Bookmarks Toolbar/Rust"));
        assert!(bm_text.contains("Date: 2024-01-01T00:00:00Z"));
        assert!(!bm_text.contains("tags/systems"));

        let hist = items
            .iter()
            .find(|i| i.relative_path == "zen-browser.app/Zen Docs.txt")
            .expect("history path");
        let hist_text =
            fs::read_to_string(connector.materialize(&hist.locator).unwrap().path()).unwrap();
        assert!(hist_text.contains("Kind: history"));
        assert!(hist_text.contains("Visited: 7"));

        let cycle = items
            .iter()
            .find(|i| i.relative_path.ends_with("Cycle Page.txt"))
            .expect("cycle-safe bookmark should fallback to moz_places.title");
        assert!(cycle.locator.starts_with(BROWSER_SCHEME));
    }

    #[test]
    fn discovers_macos_multi_browser_and_multi_profile_with_redacted_labels() {
        let dir = TempDir::new().unwrap();
        let home = dir.path();
        let xdg = home.join(".config");
        let app_support = home.join("Library/Application Support");

        // Ardia + Chrome (multi-profile, out-of-order numbers) + Arc + Dia + Brave + Edge + Vivaldi + Firefox + Zen + Safari
        for rel in [
            "Library/Application Support/Ardia/Default/History",
            "Library/Safari/Bookmarks.plist",
            "Library/Application Support/Arc/User Data/Default/History",
            "Library/Application Support/Dia/User Data/Default/History",
            "Library/Application Support/Google/Chrome/Default/History",
            "Library/Application Support/Google/Chrome/Profile 10/Bookmarks",
            "Library/Application Support/Google/Chrome/Profile 2/History",
            "Library/Application Support/Google/Chrome/System Profile/History",
            "Library/Application Support/Google/Chrome/Guest Profile/History",
            "Library/Application Support/BraveSoftware/Brave-Browser/Default/Bookmarks",
            "Library/Application Support/Microsoft Edge/Default/History",
            "Library/Application Support/Vivaldi/Default/History",
            "Library/Application Support/Chromium/Default/History",
            "Library/Application Support/Firefox/Profiles/secret99.default-release/places.sqlite",
            "Library/Application Support/Firefox/Profiles/work22.dev/places.sqlite",
            "Library/Application Support/zen/Profiles/zen77.default/places.sqlite",
        ] {
            let p = home.join(rel);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, "").unwrap();
        }
        fs::write(
            app_support.join("Firefox/profiles.ini"),
            "[Install123]\nDefault=Profiles/work22.dev\n\n\
             [Profile0]\nName=default\nIsRelative=1\nPath=Profiles/secret99.default-release\nDefault=1\n\n\
             [Profile1]\nName=work\nIsRelative=1\nPath=Profiles/work22.dev\n\n\
             [Profile2]\nName=escape\nIsRelative=1\nPath=../../Library/Safari\n",
        )
        .unwrap();

        let profiles = discover_profiles_in(home, &xdg, true);
        let summary: Vec<(BrowserFamily, String)> = profiles
            .iter()
            .map(|p| (p.family, p.diagnostic_label().into_owned()))
            .collect();
        assert_eq!(
            summary,
            vec![
                (BrowserFamily::Ardia, "Ardia/Chromium".into()),
                (BrowserFamily::Safari, "Safari".into()),
                (BrowserFamily::Arc, "Arc".into()),
                (BrowserFamily::Dia, "Dia".into()),
                (BrowserFamily::Chrome, "Chrome".into()),
                (BrowserFamily::Chrome, "Chrome (profile 2)".into()),
                (BrowserFamily::Chrome, "Chrome (profile 3)".into()),
                (BrowserFamily::Brave, "Brave".into()),
                (BrowserFamily::Edge, "Edge".into()),
                (BrowserFamily::Vivaldi, "Vivaldi".into()),
                (BrowserFamily::Chromium, "Chromium".into()),
                (BrowserFamily::Firefox, "Firefox".into()),
                (BrowserFamily::Firefox, "Firefox (profile 2)".into()),
                (BrowserFamily::Zen, "Zen".into()),
            ]
        );

        // Numeric sort places Profile 2 before Profile 10.
        let chrome_roots: Vec<&Path> = profiles
            .iter()
            .filter(|p| p.family == BrowserFamily::Chrome)
            .map(|p| p.root.as_path())
            .collect();
        assert!(chrome_roots[0].ends_with("Default"));
        assert!(chrome_roots[1].ends_with("Profile 2"));
        assert!(chrome_roots[2].ends_with("Profile 10"));

        // Install default places work22.dev ahead of secret99.default-release, and labels never leak hashes.
        let ff_roots: Vec<&Path> = profiles
            .iter()
            .filter(|p| p.family == BrowserFamily::Firefox)
            .map(|p| p.root.as_path())
            .collect();
        assert!(ff_roots[0].ends_with("work22.dev"));
        assert!(ff_roots[1].ends_with("secret99.default-release"));
        for p in &profiles {
            let label = p.diagnostic_label();
            assert!(
                !label.contains("secret99")
                    && !label.contains("work22")
                    && !label.contains("zen77")
            );
        }
    }

    #[test]
    fn discovers_linux_browsers_across_xdg_and_home_dirs() {
        let dir = TempDir::new().unwrap();
        let home = dir.path();
        let xdg = home.join("custom-xdg");
        for p in [
            xdg.join("google-chrome/Default/History"),
            xdg.join("google-chrome/Profile 1/Bookmarks"),
            xdg.join("BraveSoftware/Brave-Browser/Default/History"),
            xdg.join("chromium/Default/History"),
            xdg.join("microsoft-edge/Default/History"),
            xdg.join("vivaldi/Default/History"),
            home.join(".mozilla/firefox/abc.default-release/places.sqlite"),
            home.join(".zen/xyz.default/places.sqlite"),
        ] {
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, "").unwrap();
        }
        let profiles = discover_profiles_in(home, &xdg, false);
        let families: Vec<BrowserFamily> = profiles.iter().map(|p| p.family).collect();
        assert_eq!(
            families,
            vec![
                BrowserFamily::Chrome,
                BrowserFamily::Chrome,
                BrowserFamily::Brave,
                BrowserFamily::Edge,
                BrowserFamily::Vivaldi,
                BrowserFamily::Chromium,
                BrowserFamily::Firefox,
                BrowserFamily::Zen,
            ]
        );
    }

    #[cfg(unix)]
    #[test]
    fn skips_symlinked_browser_profiles() {
        use std::os::unix::fs::symlink;
        let dir = TempDir::new().unwrap();
        let home = dir.path();
        let xdg = home.join(".config");
        let outside = dir.path().join("outside");
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("History"), "").unwrap();
        let chrome = xdg.join("google-chrome");
        fs::create_dir_all(&chrome).unwrap();
        symlink(&outside, chrome.join("Default")).unwrap();
        assert!(discover_profiles_in(home, &xdg, false).is_empty());
    }
}
