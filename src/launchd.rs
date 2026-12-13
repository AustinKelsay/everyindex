//! macOS `launchd` LaunchAgent plist generation and lifecycle helpers for background Catalog sync and peer serving.

use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;

pub const DEFAULT_LAUNCHD_LABEL: &str = "com.everyindex.sync";
pub const DEFAULT_LAUNCHD_INTERVAL_SECS: u64 = 300;
pub const DEFAULT_LAUNCHD_THROTTLE_SECS: u64 = 30;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchdConfig {
    pub label: String,
    pub program_arguments: Vec<String>,
    /// Start at login and restart on exit, independently of periodic Sync triggers.
    pub keep_alive: bool,
    pub watch_paths: Vec<String>,
    pub start_interval_secs: u64,
    pub throttle_interval_secs: u64,
    pub working_directory: Option<PathBuf>,
    pub stdout_log_path: PathBuf,
    pub stderr_log_path: PathBuf,
    pub env_path: Option<String>,
    /// Extra environment variables for the job (for example the Hugging Face cache location).
    pub extra_env: Vec<(String, String)>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LaunchdStatus {
    pub label: String,
    pub plist_path: String,
    pub plist_installed: bool,
    pub loaded: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub launchctl_detail: Option<String>,
}

fn home_dir() -> Option<PathBuf> {
    std::env::var("HOME")
        .ok()
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
}

/// Validates that a LaunchAgent label is safe for filenames and `launchctl` service specs.
pub fn validate_launchd_label(label: &str) -> Result<(), String> {
    if label.is_empty()
        || label == "."
        || label == ".."
        || label.contains("..")
        || !label
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    {
        return Err(format!(
            "invalid launchd label '{label}': must be non-empty ASCII [A-Za-z0-9._-] without '..'"
        ));
    }
    Ok(())
}

fn sanitize_label_for_filename(label: &str) -> String {
    let sanitized: String = label
        .bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-') {
                b as char
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = sanitized.replace("..", "_");
    if trimmed.is_empty() || trimmed == "." {
        DEFAULT_LAUNCHD_LABEL.to_string()
    } else {
        trimmed
    }
}

/// Returns the default macOS LaunchAgent plist path (`~/Library/LaunchAgents/<label>.plist`).
pub fn default_plist_path(label: &str) -> PathBuf {
    let safe = sanitize_label_for_filename(label);
    let filename = format!("{safe}.plist");
    if let Some(home) = home_dir() {
        return home.join("Library").join("LaunchAgents").join(filename);
    }
    PathBuf::from(filename)
}

/// Returns stdout/stderr log paths under `<catalog_dir>/logs/` (keeping custom/temp Catalogs hermetic).
pub fn default_log_paths_for_catalog(catalog_path: &Path, label: &str) -> (PathBuf, PathBuf) {
    let safe_label = sanitize_label_for_filename(label);
    let base_dir = catalog_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .or_else(|| home_dir().map(|h| h.join(".local").join("share").join("everyindex")))
        .unwrap_or_else(|| PathBuf::from("."));
    let dir = base_dir.join("logs");
    (
        dir.join(format!("{safe_label}.out.log")),
        dir.join(format!("{safe_label}.err.log")),
    )
}

/// Builds a practical `PATH` for macOS `launchd` so Homebrew (`ffmpeg`, `pdftotext`, `whisper-cli`)
/// and user-local tools (`uv`) remain discoverable outside an interactive shell.
pub fn default_launchd_path_env() -> String {
    let mut parts: Vec<String> = Vec::new();
    let mut push_unique = |entry: String| {
        if !entry.is_empty() && !parts.contains(&entry) {
            parts.push(entry);
        }
    };
    if let Some(home) = home_dir() {
        push_unique(home.join(".local/bin").to_string_lossy().into_owned());
        push_unique(home.join(".cargo/bin").to_string_lossy().into_owned());
    }
    for std_dir in [
        "/opt/homebrew/bin",
        "/opt/homebrew/sbin",
        "/usr/local/bin",
        "/usr/bin",
        "/bin",
        "/usr/sbin",
        "/sbin",
    ] {
        push_unique(std_dir.to_string());
    }
    if let Ok(current) = std::env::var("PATH") {
        for segment in current.split(':') {
            push_unique(segment.to_string());
        }
    }
    parts.join(":")
}

/// Escapes special XML characters for safe plist `<string>` values.
fn xml_escape(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

/// Renders a standard Apple LaunchAgent XML property list for a periodic or persistent job.
pub fn render_launchd_plist(config: &LaunchdConfig) -> String {
    let mut xml = String::new();
    xml.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    xml.push_str(
        "<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \
         \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n",
    );
    xml.push_str("<plist version=\"1.0\">\n<dict>\n");

    xml.push_str("  <key>Label</key>\n");
    xml.push_str(&format!(
        "  <string>{}</string>\n",
        xml_escape(&config.label)
    ));

    xml.push_str("  <key>ProgramArguments</key>\n  <array>\n");
    for arg in &config.program_arguments {
        xml.push_str(&format!("    <string>{}</string>\n", xml_escape(arg)));
    }
    xml.push_str("  </array>\n");

    if config.keep_alive {
        xml.push_str("  <key>RunAtLoad</key>\n  <true/>\n  <key>KeepAlive</key>\n  <true/>\n");
    }

    let unique_watch_paths: Vec<&String> = {
        let mut seen = BTreeSet::new();
        config
            .watch_paths
            .iter()
            .filter(|p| !p.trim().is_empty() && seen.insert((*p).clone()))
            .collect()
    };
    if !unique_watch_paths.is_empty() {
        xml.push_str("  <key>WatchPaths</key>\n  <array>\n");
        for path in unique_watch_paths {
            xml.push_str(&format!("    <string>{}</string>\n", xml_escape(path)));
        }
        xml.push_str("  </array>\n");
    }

    if config.start_interval_secs > 0 {
        xml.push_str("  <key>StartInterval</key>\n");
        xml.push_str(&format!(
            "  <integer>{}</integer>\n",
            config.start_interval_secs
        ));
    }

    if config.throttle_interval_secs > 0 {
        xml.push_str("  <key>ThrottleInterval</key>\n");
        xml.push_str(&format!(
            "  <integer>{}</integer>\n",
            config.throttle_interval_secs
        ));
    }

    if let Some(ref wd) = config.working_directory {
        xml.push_str("  <key>WorkingDirectory</key>\n");
        xml.push_str(&format!(
            "  <string>{}</string>\n",
            xml_escape(&wd.to_string_lossy())
        ));
    }

    let env_path = config.env_path.as_deref().filter(|p| !p.trim().is_empty());
    if env_path.is_some() || !config.extra_env.is_empty() {
        xml.push_str("  <key>EnvironmentVariables</key>\n  <dict>\n");
        if let Some(env_path) = env_path {
            xml.push_str("    <key>PATH</key>\n");
            xml.push_str(&format!("    <string>{}</string>\n", xml_escape(env_path)));
        }
        for (key, value) in &config.extra_env {
            xml.push_str(&format!("    <key>{}</key>\n", xml_escape(key)));
            xml.push_str(&format!("    <string>{}</string>\n", xml_escape(value)));
        }
        xml.push_str("  </dict>\n");
    }

    xml.push_str("  <key>StandardOutPath</key>\n");
    xml.push_str(&format!(
        "  <string>{}</string>\n",
        xml_escape(&config.stdout_log_path.to_string_lossy())
    ));
    xml.push_str("  <key>StandardErrorPath</key>\n");
    xml.push_str(&format!(
        "  <string>{}</string>\n",
        xml_escape(&config.stderr_log_path.to_string_lossy())
    ));

    xml.push_str("  <key>ProcessType</key>\n  <string>Background</string>\n");
    xml.push_str("</dict>\n</plist>\n");
    xml
}

/// Atomically writes the LaunchAgent plist file and creates parent/log directories.
pub fn write_launchd_plist(path: &Path, config: &LaunchdConfig) -> std::io::Result<()> {
    validate_launchd_label(&config.label)
        .map_err(|msg| std::io::Error::new(std::io::ErrorKind::InvalidInput, msg))?;
    for target in [path, &config.stdout_log_path, &config.stderr_log_path] {
        if let Some(parent) = target.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
    }

    let content = render_launchd_plist(config);
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let tmp = tempfile::Builder::new()
        .prefix(".eidx-launchd-")
        .suffix(".plist.tmp")
        .tempfile_in(parent)?;
    std::fs::write(tmp.path(), content)?;
    tmp.persist(path).map_err(|err| err.error)?;
    Ok(())
}

/// Removes an installed LaunchAgent plist file if present, returning whether a file was removed.
pub fn remove_launchd_plist(path: &Path) -> std::io::Result<bool> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(true),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err),
    }
}

fn current_uid() -> Result<String, String> {
    let out = Command::new("id")
        .arg("-u")
        .output()
        .map_err(|e| format!("failed to run 'id -u': {e}"))?;
    if !out.status.success() {
        return Err(format!("'id -u' exited with {}", out.status));
    }
    let uid = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if uid.is_empty() {
        return Err("'id -u' returned empty UID".to_string());
    }
    Ok(uid)
}

/// Loads (or reloads) a LaunchAgent plist into the current macOS GUI domain via `launchctl`.
pub fn launchd_load(plist_path: &Path, label: &str) -> Result<(), String> {
    validate_launchd_label(label)?;
    let uid = current_uid()?;
    let domain = format!("gui/{uid}");
    let service = format!("{domain}/{label}");

    // Best-effort bootout first so reinstalls reload cleanly.
    let _ = Command::new("launchctl")
        .args(["bootout", &service])
        .output();

    // `launchctl bootout` tears down asynchronously on macOS, so retry `bootstrap` briefly
    // if the domain has not finished releasing the previous service instance.
    let mut last_err = String::new();
    for attempt in 0..3u64 {
        let out = Command::new("launchctl")
            .args(["bootstrap", &domain])
            .arg(plist_path)
            .output()
            .map_err(|e| format!("failed to invoke launchctl bootstrap: {e}"))?;
        if out.status.success() {
            return Ok(());
        }
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        last_err = if stderr.is_empty() {
            format!("launchctl bootstrap exited with {}", out.status)
        } else {
            format!("launchctl bootstrap failed: {stderr}")
        };
        if attempt < 2 {
            std::thread::sleep(std::time::Duration::from_millis(200 * (attempt + 1)));
        }
    }
    Err(last_err)
}

/// Unloads a LaunchAgent from the current macOS GUI domain via `launchctl bootout`.
///
/// Returns `Ok(true)` if unloaded, `Ok(false)` only when the service was already absent,
/// and `Err(...)` for genuine `launchctl` unload failures so callers preserve the plist.
pub fn launchd_unload(label: &str) -> Result<bool, String> {
    validate_launchd_label(label)?;
    let uid = current_uid()?;
    let service = format!("gui/{uid}/{label}");
    let out = Command::new("launchctl")
        .args(["bootout", &service])
        .output()
        .map_err(|e| format!("failed to invoke launchctl bootout: {e}"))?;
    if out.status.success() {
        return Ok(true);
    }

    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
    let lower = stderr.to_ascii_lowercase();
    let is_absent = out.status.code() == Some(3)
        || lower.contains("could not find service")
        || lower.contains("could not find specified service")
        || lower.contains("no such process")
        || lower.contains("service cannot be found");
    if is_absent {
        return Ok(false);
    }

    Err(if stderr.is_empty() {
        format!("launchctl bootout failed ({})", out.status)
    } else {
        format!("launchctl bootout failed ({}): {stderr}", out.status)
    })
}

/// Queries whether the plist file exists on disk and whether `launchctl` currently tracks the agent.
pub fn launchd_status(plist_path: &Path, label: &str) -> LaunchdStatus {
    let plist_installed = plist_path.is_file();
    let (loaded, launchctl_detail) = if let Err(err) = validate_launchd_label(label) {
        (false, Some(err))
    } else {
        match current_uid() {
            Ok(uid) => {
                let service = format!("gui/{uid}/{label}");
                match Command::new("launchctl").args(["print", &service]).output() {
                    Ok(out) if out.status.success() => {
                        let stdout = String::from_utf8_lossy(&out.stdout);
                        let summary = stdout
                            .lines()
                            .find(|l| l.contains("state ="))
                            .map(|l| l.trim().to_string());
                        (true, summary)
                    }
                    Ok(_) => (false, None),
                    Err(err) => (false, Some(format!("launchctl unavailable: {err}"))),
                }
            }
            Err(err) => (false, Some(err)),
        }
    };

    LaunchdStatus {
        label: label.to_string(),
        plist_path: plist_path.display().to_string(),
        plist_installed,
        loaded,
        launchctl_detail,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xml_escape_handles_all_special_characters() {
        assert_eq!(
            xml_escape("A & B <C> \"D\" 'E'"),
            "A &amp; B &lt;C&gt; &quot;D&quot; &apos;E&apos;"
        );
    }

    #[test]
    fn render_launchd_plist_escapes_arguments_and_deduplicates_watch_paths() {
        let cfg = LaunchdConfig {
            label: "com.test.eidx".to_string(),
            program_arguments: vec![
                "/usr/local/bin/eidx".to_string(),
                "--catalog".to_string(),
                "/tmp/a & b/catalog.sqlite".to_string(),
                "sync".to_string(),
            ],
            keep_alive: false,
            watch_paths: vec![
                "/Users/demo/Screens & Pics".to_string(),
                "/Users/demo/Screens & Pics".to_string(),
                "/Users/demo/Downloads".to_string(),
            ],
            start_interval_secs: 5,
            throttle_interval_secs: DEFAULT_LAUNCHD_THROTTLE_SECS,
            working_directory: Some(PathBuf::from("/Users/demo/project")),
            stdout_log_path: PathBuf::from("/tmp/out.log"),
            stderr_log_path: PathBuf::from("/tmp/err.log"),
            env_path: Some("/opt/homebrew/bin:/usr/bin".to_string()),
            extra_env: vec![("HF_HOME".to_string(), "/Volumes/ML & Models/hf".to_string())],
        };
        let plist = render_launchd_plist(&cfg);
        assert!(plist.contains("<string>com.test.eidx</string>"));
        assert!(plist.contains("<string>/tmp/a &amp; b/catalog.sqlite</string>"));
        assert_eq!(
            plist
                .matches("<string>/Users/demo/Screens &amp; Pics</string>")
                .count(),
            1,
            "duplicate WatchPaths must be deduplicated"
        );
        assert!(plist.contains("<integer>5</integer>"));
        assert!(plist.contains("<key>ThrottleInterval</key>"));
        assert!(plist.contains("<key>WorkingDirectory</key>"));
        assert!(plist.contains("<string>/Users/demo/project</string>"));
        assert!(plist.contains("<key>PATH</key>"));
        assert!(plist.contains("<key>HF_HOME</key>"));
        assert!(plist.contains("<string>/Volumes/ML &amp; Models/hf</string>"));
    }
}
