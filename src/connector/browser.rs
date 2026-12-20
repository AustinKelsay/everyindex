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
    io::{ErrorKind, Read},
    path::{Component, Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};
use url::Url;

pub const BROWSER_SCHEME: &str = "browser://";

const CHROMIUM_PROBE_FILES: &[&str] = &["History", "Bookmarks", "AccountBookmarks"];
const SAFARI_PROBE_FILES: &[&str] = &["History.db", "Bookmarks.plist"];
const GECKO_PROBE_FILES: &[&str] = &["places.sqlite"];
const MAX_PROFILES_INI_BYTES: u64 = 256 * 1024;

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
    /// True when the profile directory or its store files could not be inspected due to
    /// permission denial (surfaced in diagnostics, never preferred over usable profiles).
    pub access_denied: bool,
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
    /// Validates every path component below `$HOME` or `$XDG_CONFIG_HOME` against symlinks and
    /// path traversal. Does not launch browsers, create directories, or read page/cookie data.
    pub fn discover_profiles() -> Vec<DiscoveredBrowserProfile> {
        let Some(home) = home_dir() else {
            return Vec::new();
        };
        let xdg_config = explicit_xdg_config_dir();
        discover_profiles_in(&home, xdg_config.as_deref(), cfg!(target_os = "macos"))
    }

    /// Resolves the primary usable discovered profile for a specific browser family.
    pub fn default_root_for(family: BrowserFamily) -> Option<PathBuf> {
        Self::discover_profiles()
            .into_iter()
            .find(|p| p.family == family && !p.access_denied)
            .map(|p| p.root)
    }

    /// Resolves the highest-priority usable local browser profile across supported browsers,
    /// preserving Ardia before Safari on macOS.
    pub fn default_root() -> Option<PathBuf> {
        Self::discover_profiles()
            .into_iter()
            .find(|p| !p.access_denied)
            .map(|p| p.root)
    }
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
}

fn explicit_xdg_config_dir() -> Option<PathBuf> {
    std::env::var_os("XDG_CONFIG_HOME")
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StorePresence {
    Usable,
    Denied,
    None,
}

#[derive(Debug, Clone)]
struct CandidateRoot {
    path: PathBuf,
    access_denied: bool,
}

/// Walks `relative` component-by-component below a trusted `anchor`, rejecting `.` / `..` /
/// non-normal components and symlinks at every step. Distinguishes permission denial from absence.
fn walk_no_symlink_dir(anchor: &Path, relative: &Path) -> Result<Option<PathBuf>, ErrorKind> {
    let mut current = anchor.to_path_buf();
    let mut saw_normal = false;
    for comp in relative.components() {
        let Component::Normal(part) = comp else {
            return Ok(None);
        };
        saw_normal = true;
        current.push(part);
        match fs::symlink_metadata(&current) {
            Ok(meta) if meta.is_dir() && !meta.file_type().is_symlink() => {}
            Ok(_) => return Ok(None),
            Err(e) if e.kind() == ErrorKind::PermissionDenied => {
                return Err(ErrorKind::PermissionDenied);
            }
            Err(_) => return Ok(None),
        }
    }
    Ok(saw_normal.then_some(current))
}

fn has_dot_segment(raw: &str) -> bool {
    raw.split(['/', '\\']).any(|seg| seg == "." || seg == "..")
}

/// Resolves an arbitrary path that must stay under `anchor` with no `.`, `..`, or symlinked
/// component below `anchor`.
fn validate_path_under_anchor(anchor: &Path, path: &Path) -> Option<PathBuf> {
    if path.to_str().is_some_and(has_dot_segment)
        || path
            .components()
            .any(|c| matches!(c, Component::ParentDir | Component::CurDir))
    {
        return None;
    }
    if let Ok(rel) = path.strip_prefix(anchor) {
        return walk_no_symlink_dir(anchor, rel).ok().flatten();
    }
    if let Ok(canon_anchor) = fs::canonicalize(anchor)
        && let Ok(rel) = path.strip_prefix(&canon_anchor)
    {
        return walk_no_symlink_dir(&canon_anchor, rel).ok().flatten();
    }
    None
}

fn discover_profiles_in(
    home: &Path,
    xdg_config: Option<&Path>,
    is_macos: bool,
) -> Vec<DiscoveredBrowserProfile> {
    let mut discovered = Vec::new();
    for &family in BrowserFamily::ALL {
        let mut seen = HashSet::new();
        let mut usable = Vec::new();
        let mut denied = Vec::new();
        for (anchor, rel) in family_base_dirs(family, home, xdg_config, is_macos) {
            let roots = match walk_no_symlink_dir(anchor, Path::new(rel.as_ref())) {
                Ok(Some(base)) => match family {
                    BrowserFamily::Safari => scan_safari_profile(&base),
                    BrowserFamily::Firefox | BrowserFamily::Zen => scan_gecko_profiles(&base, home),
                    BrowserFamily::Ardia
                    | BrowserFamily::Arc
                    | BrowserFamily::Dia
                    | BrowserFamily::Chrome
                    | BrowserFamily::Brave
                    | BrowserFamily::Edge
                    | BrowserFamily::Vivaldi
                    | BrowserFamily::Chromium => scan_chromium_profiles(&base),
                },
                Err(ErrorKind::PermissionDenied) => vec![CandidateRoot {
                    path: anchor.join(rel.as_ref()),
                    access_denied: true,
                }],
                Ok(None) | Err(_) => Vec::new(),
            };
            for cand in roots {
                let key = fs::canonicalize(&cand.path).unwrap_or_else(|_| cand.path.clone());
                if seen.insert(key) {
                    if cand.access_denied {
                        denied.push(cand);
                    } else {
                        usable.push(cand);
                    }
                }
            }
        }
        for (idx, cand) in usable.into_iter().chain(denied).enumerate() {
            discovered.push(DiscoveredBrowserProfile {
                family,
                root: cand.path,
                ordinal: idx + 1,
                access_denied: cand.access_denied,
            });
        }
    }
    discovered
}

fn family_base_dirs<'a>(
    family: BrowserFamily,
    home: &'a Path,
    xdg_config: Option<&'a Path>,
    is_macos: bool,
) -> Vec<(&'a Path, Cow<'static, str>)> {
    let home_rel = |rel: &'static str| (home, Cow::Borrowed(rel));
    // When XDG_CONFIG_HOME is unset, walk `.config/<rel>` below `home` so a symlinked
    // `$HOME/.config` is validated and rejected instead of treated as a trusted anchor.
    let cfg_rel = |rel: &'static str| match xdg_config {
        Some(xdg) => (xdg, Cow::Borrowed(rel)),
        None => (home, Cow::Owned(format!(".config/{rel}"))),
    };
    if is_macos {
        match family {
            BrowserFamily::Ardia => vec![home_rel("Library/Application Support/Ardia")],
            BrowserFamily::Safari => vec![home_rel("Library/Safari")],
            BrowserFamily::Arc => vec![home_rel("Library/Application Support/Arc/User Data")],
            BrowserFamily::Dia => vec![home_rel("Library/Application Support/Dia/User Data")],
            BrowserFamily::Chrome => vec![home_rel("Library/Application Support/Google/Chrome")],
            BrowserFamily::Brave => {
                vec![home_rel(
                    "Library/Application Support/BraveSoftware/Brave-Browser",
                )]
            }
            BrowserFamily::Edge => vec![home_rel("Library/Application Support/Microsoft Edge")],
            BrowserFamily::Vivaldi => vec![home_rel("Library/Application Support/Vivaldi")],
            BrowserFamily::Chromium => vec![home_rel("Library/Application Support/Chromium")],
            BrowserFamily::Firefox => vec![home_rel("Library/Application Support/Firefox")],
            BrowserFamily::Zen => vec![
                home_rel("Library/Application Support/zen"),
                home_rel("Library/Application Support/Zen"),
            ],
        }
    } else {
        match family {
            BrowserFamily::Ardia => vec![cfg_rel("ardia"), cfg_rel("Ardia")],
            BrowserFamily::Safari | BrowserFamily::Arc | BrowserFamily::Dia => Vec::new(),
            BrowserFamily::Chrome => vec![
                cfg_rel("google-chrome"),
                home_rel(".var/app/com.google.Chrome/config/google-chrome"),
            ],
            BrowserFamily::Brave => {
                let mut dirs = vec![
                    cfg_rel("BraveSoftware/Brave-Browser"),
                    home_rel("snap/brave/common/.config/BraveSoftware/Brave-Browser"),
                    home_rel("snap/brave/common/BraveSoftware/Brave-Browser"),
                ];
                if let Some(rev) = active_snap_revision(home, "brave") {
                    dirs.push((
                        home,
                        Cow::Owned(format!(
                            "snap/brave/{rev}/.config/BraveSoftware/Brave-Browser"
                        )),
                    ));
                }
                dirs.push(home_rel(
                    ".var/app/com.brave.Browser/config/BraveSoftware/Brave-Browser",
                ));
                dirs
            }
            BrowserFamily::Edge => vec![
                cfg_rel("microsoft-edge"),
                home_rel(".var/app/com.microsoft.Edge/config/microsoft-edge"),
            ],
            BrowserFamily::Vivaldi => vec![cfg_rel("vivaldi")],
            BrowserFamily::Chromium => vec![
                cfg_rel("chromium"),
                home_rel("snap/chromium/common/chromium"),
                home_rel(".var/app/org.chromium.Chromium/config/chromium"),
            ],
            BrowserFamily::Firefox => vec![
                home_rel(".mozilla/firefox"),
                cfg_rel("mozilla/firefox"),
                home_rel("snap/firefox/common/.mozilla/firefox"),
                home_rel(".var/app/org.mozilla.firefox/.mozilla/firefox"),
                home_rel(".var/app/org.mozilla.firefox/config/mozilla/firefox"),
            ],
            BrowserFamily::Zen => vec![
                home_rel(".zen"),
                cfg_rel("zen"),
                home_rel(".var/app/app.zen_browser.zen/.zen"),
                home_rel(".var/app/app.zen_browser.zen/config/zen"),
            ],
        }
    }
}

/// Resolves Snap's `current` symlink inside `home/snap/<snap_name>` strictly to a bare
/// all-ASCII-digit revision directory name (never accepting separators, `.`, `..`, or
/// non-numeric targets).
fn active_snap_revision(home: &Path, snap_name: &str) -> Option<String> {
    let snap_dir = walk_no_symlink_dir(home, Path::new(&format!("snap/{snap_name}")))
        .ok()
        .flatten()?;
    let target = fs::read_link(snap_dir.join("current")).ok()?;
    let rev = target.to_str()?;
    if rev.is_empty() || !rev.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some(rev.to_owned())
}

fn is_real_dir(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.is_dir() && !m.file_type().is_symlink())
}

fn inspect_profile_stores(dir: &Path, files: &[&str]) -> StorePresence {
    let mut saw_usable = false;
    for name in files {
        let path = dir.join(name);
        match fs::symlink_metadata(&path) {
            Ok(meta) if meta.is_file() && !meta.file_type().is_symlink() => {
                match fs::File::open(&path) {
                    Ok(_) => saw_usable = true,
                    Err(e) if e.kind() == ErrorKind::PermissionDenied => {
                        return StorePresence::Denied;
                    }
                    Err(_) => {}
                }
            }
            Ok(_) => {}
            Err(e) if e.kind() == ErrorKind::PermissionDenied => {
                return StorePresence::Denied;
            }
            Err(_) => {}
        }
    }
    if saw_usable {
        StorePresence::Usable
    } else {
        StorePresence::None
    }
}

fn scan_safari_profile(dir: &Path) -> Vec<CandidateRoot> {
    match inspect_profile_stores(dir, SAFARI_PROBE_FILES) {
        StorePresence::Usable => vec![CandidateRoot {
            path: dir.to_path_buf(),
            access_denied: false,
        }],
        StorePresence::Denied => vec![CandidateRoot {
            path: dir.to_path_buf(),
            access_denied: true,
        }],
        StorePresence::None => {
            if fs::read_dir(dir)
                .err()
                .is_some_and(|e| e.kind() == ErrorKind::PermissionDenied)
            {
                vec![CandidateRoot {
                    path: dir.to_path_buf(),
                    access_denied: true,
                }]
            } else {
                Vec::new()
            }
        }
    }
}

fn scan_chromium_profiles(user_data_dir: &Path) -> Vec<CandidateRoot> {
    let entries = match fs::read_dir(user_data_dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == ErrorKind::PermissionDenied => {
            return vec![CandidateRoot {
                path: user_data_dir.to_path_buf(),
                access_denied: true,
            }];
        }
        Err(_) => return Vec::new(),
    };
    let mut default_profile = None;
    let mut numbered: Vec<(u64, String, CandidateRoot)> = Vec::new();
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
        let presence = inspect_profile_stores(&path, CHROMIUM_PROBE_FILES);
        let access_denied = match presence {
            StorePresence::Usable => false,
            StorePresence::Denied => true,
            StorePresence::None => {
                if fs::read_dir(&path)
                    .err()
                    .is_some_and(|e| e.kind() == ErrorKind::PermissionDenied)
                {
                    true
                } else {
                    continue;
                }
            }
        };
        let cand = CandidateRoot {
            path,
            access_denied,
        };
        if name == "Default" {
            default_profile = Some(cand);
        } else if let Some(suffix) = name.strip_prefix("Profile ")
            && !suffix.is_empty()
            && suffix.bytes().all(|b| b.is_ascii_digit())
            && let Ok(num) = suffix.parse::<u64>()
        {
            numbered.push((num, name, cand));
        }
    }
    numbered.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    let mut out = Vec::new();
    if let Some(default) = default_profile {
        out.push(default);
    }
    out.extend(numbered.into_iter().map(|(_, _, c)| c));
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

/// Parses Mozilla `profiles.ini` or `installs.ini`, returning `(install_hash, Option<default_path>)`
/// pairs and `[Profile*]` entries. Empty `Default=` entries are preserved as `None` so a cleared
/// install default in `profiles.ini` suppresses a stale backup entry in `installs.ini`.
fn parse_gecko_ini(
    contents: &str,
    allow_bare_install_sections: bool,
) -> (Vec<(String, Option<String>)>, Vec<IniProfile>) {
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
        let install_hash = section
            .strip_prefix("Install")
            .filter(|h| !h.is_empty())
            .or_else(|| {
                (allow_bare_install_sections
                    && !section.is_empty()
                    && !section.eq_ignore_ascii_case("General")
                    && !section.starts_with("Profile"))
                .then_some(section.as_str())
            });
        if let Some(hash) = install_hash {
            if key.eq_ignore_ascii_case("Default") {
                let default_path = (!value.is_empty()).then(|| value.to_owned());
                install_defaults.push((hash.to_ascii_lowercase(), default_path));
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

fn resolve_gecko_profile_path(
    base_dir: &Path,
    home: &Path,
    raw: &str,
    is_relative: bool,
) -> Option<PathBuf> {
    if has_dot_segment(raw) {
        return None;
    }
    let candidate = Path::new(raw);
    if is_relative {
        walk_no_symlink_dir(base_dir, candidate).ok().flatten()
    } else if candidate.is_absolute() {
        validate_path_under_anchor(base_dir, candidate)
            .or_else(|| validate_path_under_anchor(home, candidate))
    } else {
        None
    }
}

fn gecko_candidate(path: PathBuf) -> Option<CandidateRoot> {
    match inspect_profile_stores(&path, GECKO_PROBE_FILES) {
        StorePresence::Usable => Some(CandidateRoot {
            path,
            access_denied: false,
        }),
        StorePresence::Denied => Some(CandidateRoot {
            path,
            access_denied: true,
        }),
        StorePresence::None => {
            if fs::read_dir(&path)
                .err()
                .is_some_and(|e| e.kind() == ErrorKind::PermissionDenied)
            {
                Some(CandidateRoot {
                    path,
                    access_denied: true,
                })
            } else {
                None
            }
        }
    }
}

fn scan_gecko_profiles(base_dir: &Path, home: &Path) -> Vec<CandidateRoot> {
    let mut profiles_ini_installs = Vec::new();
    let mut ini_profiles = Vec::new();
    if let Some(text) = read_bounded_ini(&base_dir.join("profiles.ini")) {
        let (defaults, profiles) = parse_gecko_ini(&text, false);
        profiles_ini_installs = defaults;
        ini_profiles = profiles;
    }

    let mut installs_ini_defaults = Vec::new();
    if let Some(text) = read_bounded_ini(&base_dir.join("installs.ini")) {
        let (defaults, _) = parse_gecko_ini(&text, true);
        installs_ini_defaults = defaults;
    }

    // `profiles.ini` [Install<hash>] takes precedence per install hash (even when cleared with
    // `Default=`); `installs.ini` supplies fallback entries only for hashes absent from `profiles.ini`.
    let mut seen_installs = HashSet::new();
    let mut effective_install_defaults = Vec::new();
    for (hash, maybe_raw) in profiles_ini_installs {
        if seen_installs.insert(hash)
            && let Some(raw) = maybe_raw
        {
            effective_install_defaults.push(raw);
        }
    }
    for (hash, maybe_raw) in installs_ini_defaults {
        if seen_installs.insert(hash)
            && let Some(raw) = maybe_raw
        {
            effective_install_defaults.push(raw);
        }
    }

    let mut priority = Vec::new();
    for raw in effective_install_defaults {
        if let Some(path) = resolve_gecko_profile_path(base_dir, home, &raw, true)
            .or_else(|| resolve_gecko_profile_path(base_dir, home, &raw, false))
            && let Some(cand) = gecko_candidate(path)
        {
            priority.push(cand);
        }
    }

    let mut default_flagged = Vec::new();
    let mut regular = Vec::new();
    for prof in ini_profiles {
        let Some(raw) = prof.path else { continue };
        let Some(path) = resolve_gecko_profile_path(base_dir, home, &raw, prof.is_relative) else {
            continue;
        };
        let Some(cand) = gecko_candidate(path) else {
            continue;
        };
        if prof.is_default {
            default_flagged.push(cand);
        } else {
            regular.push(cand);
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
            if let Some(cand) = gecko_candidate(entry.path()) {
                names.push((entry.file_name().to_string_lossy().into_owned(), cand));
            }
        }
        names.sort_by(|a, b| a.0.cmp(&b.0));
        fallback.extend(names.into_iter().map(|(_, c)| c));
    }

    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for cand in priority
        .into_iter()
        .chain(default_flagged)
        .chain(regular)
        .chain(fallback)
    {
        let key = fs::canonicalize(&cand.path).unwrap_or_else(|_| cand.path.clone());
        if seen.insert(key) {
            out.push(cand);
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
        if !visited.insert(id) {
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
        let root_meta = fs::symlink_metadata(&self.root)?;
        if root_meta.file_type().is_symlink() {
            return Err(ConnectorError::Io(std::io::Error::new(
                ErrorKind::InvalidInput,
                "refusing to follow symlinked Browser root",
            )));
        }
        let prefix = format!("{BROWSER_SCHEME}{}", native::root_id(&self.root)?);
        if root_meta.is_file() {
            if super::reading::is_bookmark_export_root(&self.root) {
                return super::reading::load_bookmark_inventory(&self.root, prefix);
            }
            return Err(ConnectorError::InvalidRoot(
                "no local bookmarks, history, or portable bookmark exports found".into(),
            ));
        }
        let mut pages = Pages::default();
        let mut found = false;
        for name in [
            "History",
            "History.db",
            "Bookmarks",
            "AccountBookmarks",
            "Bookmarks.plist",
            "places.sqlite",
        ] {
            let path = self.root.join(name);
            let meta = match fs::symlink_metadata(&path) {
                Ok(meta) => meta,
                Err(e) if e.kind() == ErrorKind::NotFound => continue,
                Err(e) => return Err(e.into()),
            };
            // Skip symlinked or non-regular sibling stores rather than aborting before reading
            // usable regular stores in the same profile.
            if meta.file_type().is_symlink() || !meta.is_file() {
                continue;
            }
            found = true;
            match name {
                "History" => pages.chromium_history(&path)?,
                "History.db" => pages.safari_history(&path)?,
                "places.sqlite" => pages.gecko_places(&path)?,
                "Bookmarks" | "AccountBookmarks" => {
                    let data: Json = serde_json::from_reader(std::io::BufReader::new(
                        super::sqlite_ro::local_file(&path)?,
                    ))
                    .map_err(|e| ConnectorError::Database(format!("invalid {name} JSON: {e}")))?;
                    let roots = data["roots"]
                        .as_object()
                        .ok_or_else(|| ConnectorError::Database(format!("missing {name} roots")))?;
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
            if super::reading::is_bookmark_export_root(&self.root) {
                return super::reading::load_bookmark_inventory(&self.root, prefix);
            }
            return Err(ConnectorError::InvalidRoot(
                "no local bookmarks or history in browser profile".into(),
            ));
        }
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
    fn gecko_preserves_deep_bookmark_ancestry_beyond_64_folders() {
        let dir = TempDir::new().unwrap();
        let db = Connection::open(dir.path().join("places.sqlite")).unwrap();
        db.execute_batch(
            "CREATE TABLE moz_places(id INTEGER PRIMARY KEY, url TEXT, title TEXT, visit_count INTEGER, hidden INTEGER, last_visit_date INTEGER);
             CREATE TABLE moz_bookmarks(id INTEGER PRIMARY KEY, type INTEGER, fk INTEGER, parent INTEGER, title TEXT, guid TEXT);
             INSERT INTO moz_places VALUES (1, 'https://deep.example/doc', 'Deep', 1, 0, 1704067200000000);
             INSERT INTO moz_bookmarks VALUES (1, 2, NULL, 0, '', 'root________');",
        )
        .unwrap();
        for i in 1..=67i64 {
            db.execute(
                "INSERT INTO moz_bookmarks VALUES (?1, 2, NULL, ?2, ?3, NULL)",
                rusqlite::params![i + 1, i, format!("Folder {i:02}")],
            )
            .unwrap();
        }
        db.execute(
            "INSERT INTO moz_bookmarks VALUES (100, 1, 1, 68, 'Deep', NULL)",
            [],
        )
        .unwrap();

        let connector = BrowserConnector::new(dir.path());
        let items = connector.scan().unwrap();
        assert_eq!(items.len(), 1);
        assert!(
            items[0]
                .relative_path
                .starts_with("Folder 01/Folder 02/Folder 03/")
        );
        assert!(items[0].relative_path.ends_with("Folder 67/Deep.txt"));
    }

    #[test]
    fn chromium_reads_account_bookmarks_and_skips_symlinked_sibling_stores() {
        let dir = TempDir::new().unwrap();
        let root = dir.path().join("Default");
        fs::create_dir_all(&root).unwrap();
        fs::write(
            root.join("Bookmarks"),
            serde_json::json!({"roots":{"bookmark_bar":{"name":"Bar","children":[
                {"name":"LocalBM","url":"https://example.test/local"}
            ]}}})
            .to_string(),
        )
        .unwrap();
        fs::write(
            root.join("AccountBookmarks"),
            serde_json::json!({"roots":{"bookmark_bar":{"name":"Bar","children":[
                {"name":"AccountBM","url":"https://example.test/account"}
            ]}}})
            .to_string(),
        )
        .unwrap();
        #[cfg(unix)]
        {
            let outside = dir.path().join("outside-history");
            fs::write(&outside, "not-a-db").unwrap();
            std::os::unix::fs::symlink(&outside, root.join("History")).unwrap();
        }

        let connector = BrowserConnector::new(&root);
        let items = connector.scan().unwrap();
        assert_eq!(items.len(), 2);
        assert!(
            items
                .iter()
                .any(|i| i.relative_path.ends_with("LocalBM.txt"))
        );
        assert!(
            items
                .iter()
                .any(|i| i.relative_path.ends_with("AccountBM.txt"))
        );
    }

    #[test]
    fn discovers_macos_multi_browser_and_multi_profile_with_redacted_labels() {
        let dir = TempDir::new().unwrap();
        let home = dir.path();
        let app_support = home.join("Library/Application Support");

        for rel in [
            "Library/Application Support/Ardia/Default/History",
            "Library/Safari/Bookmarks.plist",
            "Library/Application Support/Arc/User Data/Default/History",
            "Library/Application Support/Dia/User Data/Default/History",
            "Library/Application Support/Google/Chrome/Default/History",
            "Library/Application Support/Google/Chrome/Profile 10/AccountBookmarks",
            "Library/Application Support/Google/Chrome/Profile 2/History",
            "Library/Application Support/Google/Chrome/Profile Backup/Bookmarks",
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
        // Directory named places.sqlite must not qualify as a Gecko profile.
        fs::create_dir_all(app_support.join("Firefox/Profiles/aa.invalid/places.sqlite")).unwrap();

        fs::write(
            app_support.join("Firefox/profiles.ini"),
            "[Profile0]\nName=default\nIsRelative=1\nPath=Profiles/secret99.default-release\nDefault=1\n\n\
             [Profile1]\nName=work\nIsRelative=1\nPath=Profiles/work22.dev\n\n\
             [Profile2]\nName=escape\nIsRelative=1\nPath=../../Library/Safari\n",
        )
        .unwrap();
        // Bare hash section in installs.ini supplies missing install default.
        fs::write(
            app_support.join("Firefox/installs.ini"),
            "[4F96D1932A9F858E]\nDefault=Profiles/work22.dev\nLocked=1\n",
        )
        .unwrap();

        let profiles = discover_profiles_in(home, None, true);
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

        let chrome_roots: Vec<&Path> = profiles
            .iter()
            .filter(|p| p.family == BrowserFamily::Chrome)
            .map(|p| p.root.as_path())
            .collect();
        assert!(chrome_roots[0].ends_with("Default"));
        assert!(chrome_roots[1].ends_with("Profile 2"));
        assert!(chrome_roots[2].ends_with("Profile 10"));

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
    fn discovers_linux_browsers_including_snap_and_flatpak_packages() {
        let dir = TempDir::new().unwrap();
        let home = dir.path();
        let xdg = home.join("custom-xdg");
        for p in [
            xdg.join("google-chrome/Default/History"),
            xdg.join("google-chrome/Profile 1/Bookmarks"),
            xdg.join("BraveSoftware/Brave-Browser/Default/History"),
            home.join("snap/brave/common/.config/BraveSoftware/Brave-Browser/Default/Bookmarks"),
            xdg.join("chromium/Default/History"),
            home.join("snap/chromium/common/chromium/Default/Bookmarks"),
            xdg.join("microsoft-edge/Default/History"),
            xdg.join("vivaldi/Default/History"),
            home.join(".mozilla/firefox/abc.default-release/places.sqlite"),
            home.join("snap/firefox/common/.mozilla/firefox/snap.default/places.sqlite"),
            home.join(
                ".var/app/org.mozilla.firefox/.mozilla/firefox/flatpak.default/places.sqlite",
            ),
            home.join(".zen/xyz.default/places.sqlite"),
            home.join(".var/app/app.zen_browser.zen/config/zen/flatpak-zen.default/places.sqlite"),
        ] {
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, "").unwrap();
        }
        let profiles = discover_profiles_in(home, Some(&xdg), false);
        let families: Vec<BrowserFamily> = profiles.iter().map(|p| p.family).collect();
        assert_eq!(
            families,
            vec![
                BrowserFamily::Chrome,
                BrowserFamily::Chrome,
                BrowserFamily::Brave,
                BrowserFamily::Brave,
                BrowserFamily::Edge,
                BrowserFamily::Vivaldi,
                BrowserFamily::Chromium,
                BrowserFamily::Chromium,
                BrowserFamily::Firefox,
                BrowserFamily::Firefox,
                BrowserFamily::Firefox,
                BrowserFamily::Zen,
                BrowserFamily::Zen,
            ]
        );
    }

    #[test]
    fn gecko_installs_ini_only_fills_missing_install_hashes() {
        let dir = TempDir::new().unwrap();
        let home = dir.path();
        let ff = home.join("Library/Application Support/Firefox");
        let current = ff.join("Profiles/current.default");
        let stale_elsewhere = home.join("stale_old_profile");
        for p in [&current, &stale_elsewhere] {
            fs::create_dir_all(p).unwrap();
            fs::write(p.join("places.sqlite"), "").unwrap();
        }
        fs::write(
            ff.join("profiles.ini"),
            "[Install4F96D1932A9F858E]\nDefault=Profiles/current.default\nLocked=1\n\n\
             [Profile0]\nName=current\nIsRelative=1\nPath=Profiles/current.default\n",
        )
        .unwrap();
        // Conflicting stale entry for the SAME install hash pointing outside Profiles/.
        fs::write(
            ff.join("installs.ini"),
            format!(
                "[4F96D1932A9F858E]\nDefault={}\nLocked=1\n",
                stale_elsewhere.display()
            ),
        )
        .unwrap();
        let profiles = discover_profiles_in(home, None, true);
        assert_eq!(profiles.len(), 1, "{profiles:?}");
        assert!(profiles[0].root.ends_with("current.default"));

        // Cleared `Default=` in profiles.ini suppresses stale installs.ini entry for that hash
        // while still allowing a distinct install hash from installs.ini.
        let other = home.join("other_install_profile");
        fs::create_dir_all(&other).unwrap();
        fs::write(other.join("places.sqlite"), "").unwrap();
        fs::write(
            ff.join("profiles.ini"),
            "[General]\nVersion=2\n[Install4F96D1932A9F858E]\nDefault=\nLocked=1\n",
        )
        .unwrap();
        fs::write(
            ff.join("installs.ini"),
            format!(
                "[4F96D1932A9F858E]\nDefault={}\n[0123456789ABCDEF]\nDefault={}\n",
                stale_elsewhere.display(),
                other.display()
            ),
        )
        .unwrap();
        let cleared_roots: Vec<PathBuf> = scan_gecko_profiles(&ff, home)
            .into_iter()
            .map(|c| c.path)
            .collect();
        assert_eq!(cleared_roots[0], other);
        assert!(!cleared_roots.contains(&stale_elsewhere));
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlinked_ancestors_and_parent_traversal_in_browser_discovery() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let dir = TempDir::new().unwrap();
        let home = dir.path();
        let app = home.join("Library/Application Support");
        fs::create_dir_all(&app).unwrap();

        // Symlinked ancestor under Application Support (Google -> elsewhere/Google).
        let real_google = home.join("elsewhere/Google/Chrome/Default");
        fs::create_dir_all(&real_google).unwrap();
        fs::write(real_google.join("Bookmarks"), "{}").unwrap();
        symlink(home.join("elsewhere/Google"), app.join("Google")).unwrap();

        // Gecko absolute path with symlinked parent, `..`, and embedded `.`.
        let outside = home.join("elsewhere/profile");
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("places.sqlite"), "").unwrap();
        symlink(outside.parent().unwrap(), home.join("redirected")).unwrap();
        let nearby = app.join("nearby");
        fs::create_dir_all(&nearby).unwrap();
        fs::write(nearby.join("places.sqlite"), "").unwrap();

        let ff = app.join("Firefox");
        fs::create_dir_all(&ff).unwrap();
        fs::write(
            ff.join("profiles.ini"),
            format!(
                "[Profile0]\nIsRelative=0\nPath={}\nDefault=1\n\
                 [Profile1]\nIsRelative=0\nPath={}/../nearby\n\
                 [Profile2]\nIsRelative=0\nPath={}/./nearby\n",
                home.join("redirected/profile").display(),
                ff.display(),
                app.display()
            ),
        )
        .unwrap();

        assert!(discover_profiles_in(home, None, true).is_empty());

        // Linux implicit `$HOME/.config` symlinked must also be rejected when XDG_CONFIG_HOME is unset.
        let real_cfg = home.join("elsewhere/xdg");
        fs::create_dir_all(real_cfg.join("google-chrome/Default")).unwrap();
        fs::write(real_cfg.join("google-chrome/Default/Bookmarks"), "{}").unwrap();
        symlink(&real_cfg, home.join(".config")).unwrap();
        assert!(discover_profiles_in(home, None, false).is_empty());

        // Unreadable History alongside readable Bookmarks still marks Ardia access_denied so
        // readable Safari is selected instead.
        let ardia_hist = app.join("Ardia/Default/History");
        let ardia_bm = app.join("Ardia/Default/Bookmarks");
        fs::create_dir_all(ardia_hist.parent().unwrap()).unwrap();
        fs::write(&ardia_hist, "").unwrap();
        fs::write(&ardia_bm, r#"{"roots":{}}"#).unwrap();
        fs::set_permissions(&ardia_hist, fs::Permissions::from_mode(0o000)).unwrap();
        let safari_bm = home.join("Library/Safari/Bookmarks.plist");
        fs::create_dir_all(safari_bm.parent().unwrap()).unwrap();
        fs::write(&safari_bm, "").unwrap();
        if fs::File::open(&ardia_hist).is_err() {
            let found = discover_profiles_in(home, None, true);
            assert!(
                found
                    .iter()
                    .any(|p| p.family == BrowserFamily::Ardia && p.access_denied),
                "{found:?}"
            );
            let first_usable = found.iter().find(|p| !p.access_denied).unwrap();
            assert_eq!(first_usable.family, BrowserFamily::Safari);
        }
        fs::set_permissions(&ardia_hist, fs::Permissions::from_mode(0o600)).unwrap();

        // Brave Snap active numbered revision via `snap/brave/current` -> `123` is discovered,
        // while a non-numeric or escaping `current` symlink target is ignored.
        let brave_home = TempDir::new().unwrap();
        let brave_snap = brave_home.path().join("snap/brave");
        let rev_profile = brave_snap.join("123/.config/BraveSoftware/Brave-Browser/Default");
        fs::create_dir_all(&rev_profile).unwrap();
        fs::write(rev_profile.join("Bookmarks"), r#"{"roots":{}}"#).unwrap();
        symlink("123", brave_snap.join("current")).unwrap();
        let brave_roots: Vec<PathBuf> = discover_profiles_in(brave_home.path(), None, false)
            .into_iter()
            .filter(|p| p.family == BrowserFamily::Brave)
            .map(|p| p.root)
            .collect();
        assert_eq!(brave_roots, vec![rev_profile]);

        for bad_target in ["../escape", "123/", "123/.", "123//."] {
            fs::remove_file(brave_snap.join("current")).unwrap();
            symlink(bad_target, brave_snap.join("current")).unwrap();
            assert!(
                discover_profiles_in(brave_home.path(), None, false)
                    .into_iter()
                    .all(|p| p.family != BrowserFamily::Brave),
                "must reject non-bare current target '{bad_target}'"
            );
        }
    }
}
