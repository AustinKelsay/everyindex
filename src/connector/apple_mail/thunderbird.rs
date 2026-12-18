//! Read-only, symlink-safe Thunderbird profile discovery on macOS and Linux.
//!
//! Mirrors the Gecko discovery rules in `src/connector/browser.rs` (ADR 0021):
//! validates every path component below `$HOME`, rejects `.` / `..` / symlinks,
//! respects `profiles.ini` `[Install<hash>]` precedence over `installs.ini`
//! (including cleared `Default=` entries), and never reads email contents.

use std::{
    borrow::Cow,
    collections::HashSet,
    fs,
    io::{ErrorKind, Read},
    path::{Component, Path, PathBuf},
};

const MAX_PROFILES_INI_BYTES: u64 = 1024 * 1024;
const THUNDERBIRD_MAIL_DIRS: &[&str] = &["ImapMail", "Mail", "News"];

/// One discovered local Thunderbird profile. Diagnostic labels are redacted and never
/// expose profile directory names or `$HOME`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredMailProfile {
    pub root: PathBuf,
    pub access_denied: bool,
    pub index: usize,
}

impl DiscoveredMailProfile {
    /// Fixed, privacy-safe label for `eidx doctor` and `eidx setup`.
    pub fn diagnostic_label(&self) -> Cow<'static, str> {
        if self.index == 0 {
            Cow::Borrowed("Thunderbird")
        } else {
            Cow::Owned(format!("Thunderbird (profile {})", self.index + 1))
        }
    }
}

/// Discovers existing local Thunderbird profiles on macOS and Linux.
/// Validates every path component below `$HOME` against symlinks and traversal.
pub fn discover_thunderbird_profiles() -> Vec<DiscoveredMailProfile> {
    let Some(home) = home_dir() else {
        return Vec::new();
    };
    discover_thunderbird_profiles_in(&home, cfg!(target_os = "macos"))
}

/// Resolves the primary usable local Thunderbird profile root, if any.
pub fn default_thunderbird_root() -> Option<PathBuf> {
    discover_thunderbird_profiles()
        .into_iter()
        .find(|p| !p.access_denied)
        .map(|p| p.root)
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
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

#[derive(Default)]
struct IniProfile {
    path: Option<String>,
    is_relative: bool,
    is_default: bool,
}

fn has_dot_segment(raw: &str) -> bool {
    raw.split(['/', '\\']).any(|seg| seg == "." || seg == "..")
}

fn is_real_dir(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.is_dir() && !m.file_type().is_symlink())
}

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

fn validate_path_under_anchor(anchor: &Path, path: &Path) -> Result<Option<PathBuf>, ErrorKind> {
    if path.to_str().is_some_and(has_dot_segment)
        || path
            .components()
            .any(|c| matches!(c, Component::ParentDir | Component::CurDir))
    {
        return Ok(None);
    }
    if let Ok(rel) = path.strip_prefix(anchor) {
        return walk_no_symlink_dir(anchor, rel);
    }
    if let Ok(canon_anchor) = fs::canonicalize(anchor)
        && let Ok(rel) = path.strip_prefix(&canon_anchor)
    {
        return walk_no_symlink_dir(&canon_anchor, rel);
    }
    Ok(None)
}

/// Resolves the active numbered Snap revision from `~/snap/thunderbird/current` strictly
/// from the raw symlink target (requiring a nonempty bare ASCII-digit revision name).
fn active_snap_revision(home: &Path) -> Option<String> {
    let snap_dir = walk_no_symlink_dir(home, Path::new("snap/thunderbird"))
        .ok()
        .flatten()?;
    let target = fs::read_link(snap_dir.join("current")).ok()?;
    let raw = target.to_str()?;
    if !raw.is_empty() && raw.bytes().all(|b| b.is_ascii_digit()) {
        Some(raw.to_owned())
    } else {
        None
    }
}

fn thunderbird_base_dirs(home: &Path, is_macos: bool) -> Vec<String> {
    if is_macos {
        vec!["Library/Thunderbird".to_owned()]
    } else {
        let mut dirs = vec![
            ".thunderbird".to_owned(),
            ".var/app/org.mozilla.Thunderbird/.thunderbird".to_owned(),
            "snap/thunderbird/common/.thunderbird".to_owned(),
        ];
        if let Some(rev) = active_snap_revision(home) {
            dirs.push(format!("snap/thunderbird/{rev}/.thunderbird"));
        }
        dirs
    }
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

fn resolve_profile_path(
    base_dir: &Path,
    home: &Path,
    raw: &str,
    is_relative: bool,
) -> Result<Option<PathBuf>, ErrorKind> {
    if has_dot_segment(raw) {
        return Ok(None);
    }
    let candidate = Path::new(raw);
    if is_relative {
        walk_no_symlink_dir(base_dir, candidate)
    } else if candidate.is_absolute() {
        match validate_path_under_anchor(base_dir, candidate)? {
            Some(found) => Ok(Some(found)),
            None => validate_path_under_anchor(home, candidate),
        }
    } else {
        Ok(None)
    }
}

fn inspect_thunderbird_profile(path: &Path) -> StorePresence {
    if let Err(e) = fs::read_dir(path) {
        return if e.kind() == ErrorKind::PermissionDenied {
            StorePresence::Denied
        } else {
            StorePresence::None
        };
    }
    let mut usable = false;
    for dir_name in THUNDERBIRD_MAIL_DIRS {
        let sub = path.join(dir_name);
        match fs::symlink_metadata(&sub) {
            Ok(meta) if meta.is_dir() && !meta.file_type().is_symlink() => match fs::read_dir(&sub)
            {
                Ok(_) => usable = true,
                Err(e) if e.kind() == ErrorKind::PermissionDenied => {
                    return StorePresence::Denied;
                }
                Err(_) => {}
            },
            Ok(_) => {}
            Err(e) if e.kind() == ErrorKind::PermissionDenied => {
                return StorePresence::Denied;
            }
            Err(_) => {}
        }
    }
    if usable {
        StorePresence::Usable
    } else {
        StorePresence::None
    }
}

fn profile_candidate(path: PathBuf) -> Option<CandidateRoot> {
    match inspect_thunderbird_profile(&path) {
        StorePresence::Usable => Some(CandidateRoot {
            path,
            access_denied: false,
        }),
        StorePresence::Denied => Some(CandidateRoot {
            path,
            access_denied: true,
        }),
        StorePresence::None => None,
    }
}

fn scan_thunderbird_base(base_dir: &Path, home: &Path) -> Vec<CandidateRoot> {
    if let Err(e) = fs::read_dir(base_dir) {
        return if e.kind() == ErrorKind::PermissionDenied {
            vec![CandidateRoot {
                path: base_dir.to_path_buf(),
                access_denied: true,
            }]
        } else {
            Vec::new()
        };
    }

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
        let resolved = match resolve_profile_path(base_dir, home, &raw, true) {
            Ok(Some(p)) => Ok(Some(p)),
            Ok(None) => resolve_profile_path(base_dir, home, &raw, false),
            Err(e) => Err(e),
        };
        match resolved {
            Ok(Some(path)) => {
                if let Some(cand) = profile_candidate(path) {
                    priority.push(cand);
                }
            }
            Err(ErrorKind::PermissionDenied) => priority.push(CandidateRoot {
                path: base_dir.join(&raw),
                access_denied: true,
            }),
            Ok(None) | Err(_) => {}
        }
    }

    let mut default_flagged = Vec::new();
    let mut regular = Vec::new();
    for prof in ini_profiles {
        let Some(raw) = prof.path else { continue };
        let cand = match resolve_profile_path(base_dir, home, &raw, prof.is_relative) {
            Ok(Some(path)) => profile_candidate(path),
            Err(ErrorKind::PermissionDenied) => Some(CandidateRoot {
                path: if prof.is_relative {
                    base_dir.join(&raw)
                } else {
                    PathBuf::from(&raw)
                },
                access_denied: true,
            }),
            Ok(None) | Err(_) => None,
        };
        let Some(cand) = cand else { continue };
        if prof.is_default {
            default_flagged.push(cand);
        } else {
            regular.push(cand);
        }
    }

    let mut fallback = Vec::new();
    for container in [base_dir.join("Profiles"), base_dir.to_path_buf()] {
        if !is_real_dir(&container) {
            continue;
        }
        let entries = match fs::read_dir(&container) {
            Ok(entries) => entries,
            Err(e) if e.kind() == ErrorKind::PermissionDenied => {
                fallback.push(CandidateRoot {
                    path: container,
                    access_denied: true,
                });
                continue;
            }
            Err(_) => continue,
        };
        let mut names = Vec::new();
        for entry in entries.flatten() {
            let Ok(ft) = entry.file_type() else { continue };
            if !ft.is_dir() || ft.is_symlink() {
                continue;
            }
            if let Some(cand) = profile_candidate(entry.path()) {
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

pub(crate) fn discover_thunderbird_profiles_in(
    home: &Path,
    is_macos: bool,
) -> Vec<DiscoveredMailProfile> {
    let mut seen = HashSet::new();
    let mut usable = Vec::new();
    let mut denied = Vec::new();
    for rel in thunderbird_base_dirs(home, is_macos) {
        let roots = match walk_no_symlink_dir(home, Path::new(&rel)) {
            Ok(Some(base)) => scan_thunderbird_base(&base, home),
            Err(ErrorKind::PermissionDenied) => vec![CandidateRoot {
                path: home.join(&rel),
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
    usable
        .into_iter()
        .chain(denied)
        .enumerate()
        .map(|(index, cand)| DiscoveredMailProfile {
            root: cand.path,
            access_denied: cand.access_denied,
            index,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovers_profiles_with_install_precedence_and_rejects_symlinks() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let base = home.join(".thunderbird");
        let p_default = base.join("abc123.default-release");
        let p_other = base.join("xyz999.work");
        fs::create_dir_all(p_default.join("ImapMail/imap.example.com")).unwrap();
        fs::create_dir_all(p_other.join("Mail/Local Folders")).unwrap();
        fs::write(
            base.join("profiles.ini"),
            "[Install1111]\nDefault=xyz999.work\n\n[Profile0]\nPath=abc123.default-release\nIsRelative=1\nDefault=1\n\n[Profile1]\nPath=xyz999.work\nIsRelative=1\n",
        )
        .unwrap();

        let found = discover_thunderbird_profiles_in(home, false);
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].root, p_other);
        assert_eq!(found[0].diagnostic_label(), "Thunderbird");
        assert_eq!(found[1].root, p_default);
        assert_eq!(found[1].diagnostic_label(), "Thunderbird (profile 2)");
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlinked_profile_and_traversal() {
        use std::os::unix::fs::symlink;
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let outside = tempfile::tempdir().unwrap();
        fs::create_dir_all(outside.path().join("Mail")).unwrap();
        let base = home.join(".thunderbird");
        fs::create_dir_all(&base).unwrap();
        symlink(outside.path(), base.join("linked.profile")).unwrap();
        fs::write(
            base.join("profiles.ini"),
            "[Profile0]\nPath=linked.profile\nIsRelative=1\nDefault=1\n\n[Profile1]\nPath=../outside\nIsRelative=1\n",
        )
        .unwrap();
        let found = discover_thunderbird_profiles_in(home, false);
        assert!(found.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn discovers_flatpak_snap_installs_override_and_permission_denied() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();

        // 1. Flatpak with cleared `Default=` in profiles.ini suppressing stale installs.ini entry.
        let flatpak = home.join(".var/app/org.mozilla.Thunderbird/.thunderbird");
        let p_stale = flatpak.join("stale.profile");
        let p_real = flatpak.join("real.profile");
        fs::create_dir_all(p_stale.join("Mail")).unwrap();
        fs::create_dir_all(p_real.join("ImapMail")).unwrap();
        fs::write(
            flatpak.join("profiles.ini"),
            "[InstallAAAA]\nDefault=\n\n[Profile0]\nPath=real.profile\nIsRelative=1\nDefault=1\n\n[Profile1]\nPath=stale.profile\nIsRelative=1\n",
        )
        .unwrap();
        fs::write(
            flatpak.join("installs.ini"),
            "[AAAA]\nDefault=stale.profile\n",
        )
        .unwrap();

        // 2. Snap active numbered revision (and verify trailing slash / traversal rejected).
        let snap_base = home.join("snap/thunderbird");
        let snap_rev = snap_base.join("42/.thunderbird/snap.default");
        fs::create_dir_all(snap_rev.join("News")).unwrap();
        symlink("42", snap_base.join("current")).unwrap();

        let found = discover_thunderbird_profiles_in(home, false);
        assert_eq!(found.len(), 3, "{found:?}");
        assert_eq!(found[0].root, p_real);
        assert_eq!(found[1].root, p_stale);
        assert_eq!(found[2].root, snap_rev);

        // Non-bare Snap revision targets (e.g., `42/` or `../escape`) are rejected.
        fs::remove_file(snap_base.join("current")).unwrap();
        symlink("42/", snap_base.join("current")).unwrap();
        assert_eq!(discover_thunderbird_profiles_in(home, false).len(), 2);

        // 3. Permission-denied base directory surfaces as `access_denied: true`.
        let denied_home = tempfile::tempdir().unwrap();
        let denied_base = denied_home.path().join(".thunderbird");
        fs::create_dir_all(&denied_base).unwrap();
        fs::set_permissions(&denied_base, fs::Permissions::from_mode(0o000)).unwrap();
        if fs::read_dir(&denied_base).is_err() {
            let denied = discover_thunderbird_profiles_in(denied_home.path(), false);
            assert_eq!(denied.len(), 1);
            assert!(denied[0].access_denied);
        }
        fs::set_permissions(&denied_base, fs::Permissions::from_mode(0o700)).unwrap();
    }
}
