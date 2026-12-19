//! Linux `systemd --user` background Sync timer (`everyindex-sync.service` + `.timer`)
//! generation, installation, uninstallation, and status inspection (ADR 0026).

use serde::Serialize;
use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    process::{Command, Output},
};

/// Default systemd unit prefix (`everyindex-sync.service` and `everyindex-sync.timer`).
pub const DEFAULT_SYSTEMD_UNIT_PREFIX: &str = "everyindex-sync";

/// Default seconds between completed Sync runs (`OnUnitInactiveSec`).
pub const DEFAULT_SYSTEMD_INTERVAL_SECS: u64 = 300;

/// Default PATH inside the systemd user unit so tools installed under `~/.local/bin` resolve.
pub const DEFAULT_SYSTEMD_ENV_PATH: &str = "%h/.local/bin:/usr/local/bin:/usr/bin:/bin";

const MAX_UNIT_PREFIX_BYTES: usize = 64;

/// Configuration for generating a paired `systemd --user` oneshot service and timer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SystemdSyncConfig {
    pub unit_prefix: String,
    pub program_arguments: Vec<String>,
    pub interval_secs: u64,
    pub env_path: String,
}

impl SystemdSyncConfig {
    pub fn service_unit_name(&self) -> String {
        format!("{}.service", self.unit_prefix)
    }

    pub fn timer_unit_name(&self) -> String {
        format!("{}.timer", self.unit_prefix)
    }
}

/// Read-only inspection result for a `systemd --user` Sync timer pair.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SystemdSyncStatus {
    pub unit_prefix: String,
    pub service_path: PathBuf,
    pub timer_path: PathBuf,
    pub service_installed: bool,
    pub timer_installed: bool,
    pub active: bool,
    pub enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// Outcome of uninstalling a `systemd --user` Sync timer pair.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct SystemdUninstallResult {
    pub unloaded: bool,
    pub removed_service: bool,
    pub removed_timer: bool,
}

impl SystemdUninstallResult {
    pub fn removed(&self) -> bool {
        self.removed_service || self.removed_timer
    }
}

/// Validates a systemd unit prefix (without `.service` / `.timer` suffix).
/// Accepts 1..=64 ASCII bytes starting with an ASCII alphanumeric character, not ending in `.`,
/// containing only `[A-Za-z0-9._-]`, and rejecting `..`, `/`, `\`, whitespace, control
/// characters, and trailing `.service` / `.timer` suffixes.
pub fn validate_unit_prefix(prefix: &str) -> io::Result<&str> {
    if prefix.is_empty() || prefix.len() > MAX_UNIT_PREFIX_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("systemd unit prefix must be 1..={MAX_UNIT_PREFIX_BYTES} characters"),
        ));
    }
    let bytes = prefix.as_bytes();
    if !bytes[0].is_ascii_alphanumeric() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "systemd unit prefix must start with an ASCII letter or digit",
        ));
    }
    if prefix.ends_with('.')
        || prefix.contains("..")
        || !bytes
            .iter()
            .all(|&b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "systemd unit prefix may contain only ASCII letters, digits, '-', '_', and interior '.'",
        ));
    }
    if prefix.ends_with(".service") || prefix.ends_with(".timer") {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "pass the systemd unit prefix without '.service' or '.timer' (e.g. 'everyindex-sync')",
        ));
    }
    Ok(prefix)
}

/// Validates a single-line unit value so it cannot inject directives or control characters.
fn validate_unit_line_value(name: &str, value: &str) -> io::Result<()> {
    if value.is_empty() || value.chars().any(char::is_control) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("systemd {name} must be non-empty and free of control characters"),
        ));
    }
    Ok(())
}

/// Escapes command-line arguments for systemd's `ExecStart=` parser (without a shell),
/// rejecting empty `args[0]` and any control character so directive injection is impossible.
pub fn quote_systemd_args(args: &[String]) -> io::Result<String> {
    let Some(program) = args.first() else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "systemd ExecStart requires at least one argument",
        ));
    };
    if program.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "systemd ExecStart program path cannot be empty",
        ));
    }
    let mut parts = Vec::with_capacity(args.len());
    for arg in args {
        if arg.chars().any(char::is_control) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "systemd ExecStart arguments cannot contain control characters",
            ));
        }
        let escaped = arg
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('%', "%%")
            .replace('$', "$$");
        parts.push(format!("\"{escaped}\""));
    }
    Ok(parts.join(" "))
}

/// Renders the `<unit_prefix>.service` oneshot unit file.
pub fn render_sync_service(config: &SystemdSyncConfig) -> io::Result<String> {
    validate_unit_prefix(&config.unit_prefix)?;
    validate_unit_line_value("PATH", &config.env_path)?;
    let exec = quote_systemd_args(&config.program_arguments)?;
    let escaped_path = config.env_path.replace('\\', "\\\\").replace('"', "\\\"");
    Ok(format!(
        "[Unit]\n\
         Description=Everyindex incremental background Sync\n\
         \n\
         [Service]\n\
         Type=oneshot\n\
         Environment=\"PATH={escaped_path}\"\n\
         ExecStart={exec}\n\
         Nice=10\n\
         IOSchedulingClass=idle\n"
    ))
}

/// Renders the `<unit_prefix>.timer` monotonic unit file.
pub fn render_sync_timer(config: &SystemdSyncConfig) -> io::Result<String> {
    let prefix = validate_unit_prefix(&config.unit_prefix)?;
    if config.interval_secs == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "systemd sync --interval-secs must be at least 1",
        ));
    }
    Ok(format!(
        "[Unit]\n\
         Description=Run Everyindex incremental background Sync periodically\n\
         \n\
         [Timer]\n\
         OnBootSec=2min\n\
         OnUnitInactiveSec={}s\n\
         Unit={prefix}.service\n\
         \n\
         [Install]\n\
         WantedBy=timers.target\n",
        config.interval_secs
    ))
}

/// Default per-user systemd unit directory (`$HOME/.config/systemd/user`), matching
/// `peer::service::unit_path`.
pub fn default_unit_dir() -> io::Result<PathBuf> {
    let home = std::env::var_os("HOME")
        .filter(|s| !s.is_empty())
        .ok_or_else(|| io::Error::other("HOME is unset"))?;
    Ok(Path::new(&home).join(".config/systemd/user"))
}

/// Returns `(service_path, timer_path)` under `unit_dir` for a validated `unit_prefix`.
pub fn unit_paths(unit_dir: &Path, unit_prefix: &str) -> io::Result<(PathBuf, PathBuf)> {
    let prefix = validate_unit_prefix(unit_prefix)?;
    Ok((
        unit_dir.join(format!("{prefix}.service")),
        unit_dir.join(format!("{prefix}.timer")),
    ))
}

/// True iff both default `everyindex-sync.service` and `everyindex-sync.timer` exist on disk.
pub fn default_sync_installed() -> bool {
    default_unit_dir()
        .and_then(|dir| unit_paths(&dir, DEFAULT_SYSTEMD_UNIT_PREFIX))
        .is_ok_and(|(svc, timer)| svc.is_file() && timer.is_file())
}

fn canonicalize_best_effort(path: &Path) -> PathBuf {
    if let Ok(canon) = fs::canonicalize(path) {
        return canon;
    }
    let abs = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    abs.ancestors()
        .find_map(|base| {
            let canon = fs::canonicalize(base).ok()?;
            let tail = abs.strip_prefix(base).ok()?;
            Some(canon.join(tail))
        })
        .unwrap_or(abs)
}

fn paths_match(a: &Path, b: &Path) -> bool {
    canonicalize_best_effort(a) == canonicalize_best_effort(b)
}

fn is_default_unit_dir(unit_dir: &Path) -> bool {
    default_unit_dir().is_ok_and(|d| paths_match(&d, unit_dir))
}

fn entry_exists(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

fn write_atomic_bytes(path: &Path, content: &[u8]) -> io::Result<()> {
    let dir = path
        .parent()
        .ok_or_else(|| io::Error::other("invalid systemd unit path"))?;
    fs::create_dir_all(dir)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(content)?;
    tmp.as_file().sync_all()?;
    tmp.persist(path).map_err(|e| e.error)?;
    Ok(())
}

fn run_systemctl(args: &[&str]) -> io::Result<Output> {
    Command::new("systemctl")
        .arg("--user")
        .args(args)
        .output()
        .map_err(|err| {
            if err.kind() == io::ErrorKind::NotFound {
                io::Error::new(
                    io::ErrorKind::NotFound,
                    "systemctl not found; systemd user units require Linux with systemd",
                )
            } else {
                err
            }
        })
}

fn format_systemctl_error(subcommand: &str, output: &Output) -> io::Error {
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let detail = if !stderr.is_empty() {
        stderr
    } else if !stdout.is_empty() {
        stdout
    } else {
        output.status.to_string()
    };
    io::Error::other(format!("systemctl --user {subcommand} failed: {detail}"))
}

fn systemctl(args: &[&str]) -> io::Result<()> {
    let output = run_systemctl(args)?;
    if !output.status.success() {
        return Err(format_systemctl_error(args[0], &output));
    }
    Ok(())
}

fn is_absent_unit_stderr(stderr: &str) -> bool {
    let lower = stderr.to_ascii_lowercase();
    lower.contains("does not exist")
        || lower.contains("not found")
        || lower.contains("not loaded")
        || lower.contains("no files found")
}

/// Disables and stops `unit` when present in `systemd --user`.
/// Returns `Ok(true)` if systemd disabled it, `Ok(false)` if the unit was already absent,
/// and `Err` on real `systemctl` / D-Bus failures.
fn disable_unit_if_present(unit: &str, stop_now: bool) -> io::Result<bool> {
    let args: &[&str] = if stop_now {
        &["disable", "--now", unit]
    } else {
        &["disable", unit]
    };
    let output = run_systemctl(args)?;
    if output.status.success() {
        return Ok(true);
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    if is_absent_unit_stderr(&stderr) {
        return Ok(false);
    }
    Err(format_systemctl_error("disable", &output))
}

/// Queries whether `unit` is currently active in `systemctl --user`.
pub fn unit_active(unit: &str) -> io::Result<bool> {
    let output = run_systemctl(&["is-active", unit])?;
    match output.status.code() {
        Some(0) => Ok(true),
        Some(3 | 4) => Ok(false),
        _ => Err(format_systemctl_error("is-active", &output)),
    }
}

fn unit_enabled(unit: &str) -> io::Result<bool> {
    let output = run_systemctl(&["is-enabled", unit])?;
    if output.status.success() {
        return Ok(true);
    }
    let state = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let stderr = String::from_utf8_lossy(&output.stderr);
    let known_inactive_state = matches!(
        state.as_str(),
        "disabled"
            | "static"
            | "indirect"
            | "masked"
            | "masked-runtime"
            | "linked"
            | "linked-runtime"
            | "generated"
            | "transient"
            | "alias"
            | "not-found"
            | "bad"
    );
    if known_inactive_state || is_absent_unit_stderr(&stderr) {
        return Ok(false);
    }
    // Exit code 4 means unit file not found; some minimal shims return 1 with empty stderr.
    if output.status.code() == Some(4)
        || (output.status.code() == Some(1) && stderr.trim().is_empty() && state.is_empty())
    {
        return Ok(false);
    }
    Err(format_systemctl_error("is-enabled", &output))
}

fn unit_fragment_path(unit: &str) -> io::Result<Option<PathBuf>> {
    let output = run_systemctl(&["show", "-p", "FragmentPath", "--value", unit])?;
    if !output.status.success() {
        return Err(format_systemctl_error("show", &output));
    }
    let text = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if text.is_empty() {
        Ok(None)
    } else {
        Ok(Some(PathBuf::from(text)))
    }
}

/// Enables and starts (or restarts when `replacing`) a Sync timer already written to disk.
pub fn load_sync_timer(unit_dir: &Path, unit_prefix: &str, replacing: bool) -> io::Result<()> {
    let prefix = validate_unit_prefix(unit_prefix)?;
    let (service_path, timer_path) = unit_paths(unit_dir, prefix)?;
    let timer_unit = format!("{prefix}.timer");
    let is_default_dir = is_default_unit_dir(unit_dir);
    if !is_default_dir {
        let service_str = service_path
            .to_str()
            .ok_or_else(|| io::Error::other("service unit path must be UTF-8"))?;
        if replacing {
            systemctl(&["link", "--force", service_str])?;
        } else {
            systemctl(&["link", service_str])?;
        }
    }
    systemctl(&["daemon-reload"])?;
    let target = if is_default_dir {
        timer_unit.as_str()
    } else {
        timer_path
            .to_str()
            .ok_or_else(|| io::Error::other("timer unit path must be UTF-8"))?
    };
    systemctl(&["enable", "--now", target])?;
    if replacing {
        systemctl(&["restart", &timer_unit])?;
    }
    Ok(())
}

/// Atomically writes `<prefix>.service` and `<prefix>.timer` into `unit_dir`, optionally
/// reloading and enabling the timer with `systemctl --user`.
pub fn install_sync_units(
    unit_dir: &Path,
    config: &SystemdSyncConfig,
    load: bool,
) -> io::Result<(PathBuf, PathBuf)> {
    let service_content = render_sync_service(config)?;
    let timer_content = render_sync_timer(config)?;
    let (service_path, timer_path) = unit_paths(unit_dir, &config.unit_prefix)?;
    let replacing = entry_exists(&service_path)? || entry_exists(&timer_path)?;

    let prev_service = match fs::read(&service_path) {
        Ok(bytes) => Some(bytes),
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => return Err(e),
    };
    write_atomic_bytes(&service_path, service_content.as_bytes())?;
    if let Err(err) = write_atomic_bytes(&timer_path, timer_content.as_bytes()) {
        // Best-effort atomic rollback so we don't leave a half-written unit pair on disk.
        match prev_service {
            Some(bytes) => {
                let _ = write_atomic_bytes(&service_path, &bytes);
            }
            None => {
                let _ = fs::remove_file(&service_path);
            }
        }
        return Err(err);
    }

    if load {
        load_sync_timer(unit_dir, &config.unit_prefix, replacing)?;
    }
    Ok((service_path, timer_path))
}

fn remove_if_present(path: &Path) -> io::Result<bool> {
    match fs::remove_file(path) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

/// Disables (when `unload == true`) and removes `<prefix>.timer` and `<prefix>.service`.
pub fn uninstall_sync_units(
    unit_dir: &Path,
    unit_prefix: &str,
    unload: bool,
) -> io::Result<SystemdUninstallResult> {
    let prefix = validate_unit_prefix(unit_prefix)?;
    let (service_path, timer_path) = unit_paths(unit_dir, prefix)?;
    let has_service = entry_exists(&service_path)?;
    let has_timer = entry_exists(&timer_path)?;
    let is_default_dir = is_default_unit_dir(unit_dir);

    let mut unloaded = false;
    if unload && (has_timer || has_service) {
        let timer_unit = format!("{prefix}.timer");
        unloaded |= disable_unit_if_present(&timer_unit, true)?;
        if !is_default_dir {
            let service_unit = format!("{prefix}.service");
            unloaded |= disable_unit_if_present(&service_unit, false)?;
        }
    }

    let removed_timer = if has_timer {
        remove_if_present(&timer_path)?
    } else {
        false
    };
    let removed_service = if has_service {
        remove_if_present(&service_path)?
    } else {
        false
    };

    if unload && (unloaded || removed_timer || removed_service) {
        systemctl(&["daemon-reload"])?;
    }

    Ok(SystemdUninstallResult {
        unloaded,
        removed_service,
        removed_timer,
    })
}

/// Inspects on-disk installation and (when available) `systemctl --user` active/enabled state.
/// Never modifies files or creates a Catalog.
pub fn sync_timer_status(unit_dir: &Path, unit_prefix: &str) -> io::Result<SystemdSyncStatus> {
    let prefix = validate_unit_prefix(unit_prefix)?;
    let (service_path, timer_path) = unit_paths(unit_dir, prefix)?;
    let service_installed = service_path.is_file();
    let timer_installed = timer_path.is_file();
    let timer_unit = format!("{prefix}.timer");
    let is_default_dir = is_default_unit_dir(unit_dir);

    let (active, enabled, detail) = match (unit_active(&timer_unit), unit_enabled(&timer_unit)) {
        (Ok(act), Ok(en)) => {
            if !is_default_dir && (act || en) {
                match unit_fragment_path(&timer_unit) {
                    Ok(Some(fragment)) if !paths_match(&fragment, &timer_path) => (
                        false,
                        false,
                        Some(format!(
                            "systemd user unit '{timer_unit}' is loaded from a different directory ({})",
                            fragment.display()
                        )),
                    ),
                    Ok(_) => (act, en, None),
                    Err(_) => (act, en, None),
                }
            } else {
                (act, en, None)
            }
        }
        (Err(err), _) | (_, Err(err)) => (false, false, Some(err.to_string())),
    };

    Ok(SystemdSyncStatus {
        unit_prefix: prefix.to_owned(),
        service_path,
        timer_path,
        service_installed,
        timer_installed,
        active,
        enabled,
        detail,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unit_prefix_validation_accepts_safe_names_and_rejects_traversal_and_suffixes() {
        for ok in ["everyindex-sync", "eidx_sync.work", "sync01"] {
            assert_eq!(validate_unit_prefix(ok).unwrap(), ok);
        }
        for bad in [
            "",
            "-leading",
            ".hidden",
            "trailing.",
            "a..b",
            "a/../b",
            "a/b",
            "template@1",
            "everyindex-sync.service",
            "everyindex-sync.timer",
            "bad space",
            "bad\nline",
        ] {
            assert!(
                validate_unit_prefix(bad).is_err(),
                "expected '{bad}' to be rejected"
            );
        }
        let too_long = "a".repeat(MAX_UNIT_PREFIX_BYTES + 1);
        assert!(validate_unit_prefix(&too_long).is_err());
    }

    #[test]
    fn render_service_and_timer_escape_args_and_reject_injection() {
        let cfg = SystemdSyncConfig {
            unit_prefix: DEFAULT_SYSTEMD_UNIT_PREFIX.into(),
            program_arguments: vec![
                "/opt/my app/100%/eidx".into(),
                "--catalog".into(),
                r#"/home/u/a\b"c$HOME/catalog.sqlite"#.into(),
                "sync".into(),
            ],
            interval_secs: 600,
            env_path: DEFAULT_SYSTEMD_ENV_PATH.into(),
        };
        let svc = render_sync_service(&cfg).unwrap();
        assert!(svc.contains("Type=oneshot"));
        assert!(svc.contains(r#"Environment="PATH=%h/.local/bin:/usr/local/bin:/usr/bin:/bin""#));
        assert!(svc.contains(r#"ExecStart="/opt/my app/100%%/eidx" "--catalog" "/home/u/a\\b\"c$$HOME/catalog.sqlite" "sync""#));
        assert!(svc.contains("IOSchedulingClass=idle"));

        let timer = render_sync_timer(&cfg).unwrap();
        assert!(timer.contains("OnBootSec=2min"));
        assert!(timer.contains("OnUnitInactiveSec=600s"));
        assert!(timer.contains("Unit=everyindex-sync.service"));
        assert!(!timer.contains("Persistent=true"));
        assert!(timer.contains("WantedBy=timers.target"));

        // Spaces, quotes, and trailing backslash in env_path must stay safely inside PATH="...".
        let mut tricky_path = cfg.clone();
        tricky_path.env_path = r#"/usr/bin LD_PRELOAD="/tmp/evil.so" \"#.into();
        let tricky_svc = render_sync_service(&tricky_path).unwrap();
        assert!(
            tricky_svc.contains(r#"Environment="PATH=/usr/bin LD_PRELOAD=\"/tmp/evil.so\" \\""#),
            "{tricky_svc}"
        );

        // Control characters in args or env_path must be rejected.
        for bad_arg in [
            "ok\nExecStartPre=/bin/evil",
            "ok\tbad",
            "ok\x1bbad",
            "ok\x7fbad",
        ] {
            let mut injected = cfg.clone();
            injected.program_arguments.push(bad_arg.into());
            assert!(render_sync_service(&injected).is_err(), "{bad_arg:?}");
        }
        let mut bad_env = cfg.clone();
        bad_env.env_path = "/usr/bin\x1b".into();
        assert!(render_sync_service(&bad_env).is_err());

        // Empty program path must be rejected.
        let mut empty_prog = cfg.clone();
        empty_prog.program_arguments[0] = String::new();
        assert!(render_sync_service(&empty_prog).is_err());

        // Zero interval must be rejected.
        let mut zero = cfg;
        zero.interval_secs = 0;
        assert!(render_sync_timer(&zero).is_err());
    }
}
