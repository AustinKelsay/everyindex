//! Persistent peer configuration and local Tailscale discovery.
use crate::launchd::{LaunchdConfig, default_log_paths_for_catalog};
use crate::subprocess::{SubprocessError, run_command_with_timeout};
use std::{
    fs,
    io::{self, Write},
    net::Ipv4Addr,
    path::Path,
    process::Command,
    time::Duration,
};

pub const LABEL: &str = "com.everyindex.peer";
const MAC_PATH: &str = "/opt/homebrew/bin:/usr/local/bin:/Applications/Tailscale.app/Contents/MacOS:/usr/bin:/bin:/usr/sbin:/sbin";

pub fn launch_agent(label: &str, catalog: &Path, program_arguments: Vec<String>) -> LaunchdConfig {
    let (stdout_log_path, stderr_log_path) = default_log_paths_for_catalog(catalog, label);
    LaunchdConfig {
        label: label.into(),
        program_arguments,
        keep_alive: true,
        watch_paths: vec![],
        start_interval_secs: 0,
        throttle_interval_secs: 5,
        working_directory: None,
        stdout_log_path,
        stderr_log_path,
        env_path: Some(MAC_PATH.into()),
        extra_env: vec![],
    }
}

/// Doctor, serving and discovery must all consult the same local installation.
pub(super) fn tailscale(
    args: &[&str],
    timeout: Duration,
) -> Result<std::process::Output, SubprocessError> {
    let run = |bin: &Path| run_command_with_timeout(Command::new(bin).args(args), timeout);
    if let Some(bin) = std::env::var_os("EIDX_TAILSCALE_BIN") {
        return run(Path::new(&bin));
    }
    let result = run(Path::new("tailscale"));
    #[cfg(target_os = "macos")]
    if matches!(&result, Err(SubprocessError::Io(e)) if e.kind() == io::ErrorKind::NotFound) {
        return run(Path::new(
            "/Applications/Tailscale.app/Contents/MacOS/Tailscale",
        ));
    }
    result
}

/// Distinguish an unavailable CLI from a disconnected node. Never relay CLI output.
pub fn tailscale_ipv4() -> io::Result<Option<Ipv4Addr>> {
    let output = tailscale(&["ip", "-4"], Duration::from_secs(2)).map_err(|error| match error {
        SubprocessError::Io(e) => e,
        SubprocessError::TimedOut(_) => io::ErrorKind::TimedOut.into(),
    })?;
    Ok(String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| line.trim().parse::<Ipv4Addr>().ok())
        .find(|ip| output.status.success() && !ip.is_loopback() && super::safe_ip((*ip).into())))
}

pub fn validate_token_file(path: &Path) -> io::Result<()> {
    let token = fs::read_to_string(path).map_err(|e| {
        io::Error::new(
            e.kind(),
            format!(
                "cannot read token file {} ({e}); supply --token-file or --generate-token",
                path.display()
            ),
        )
    })?;
    super::check_token(token.trim()).map_err(io::Error::other)
}

/// Write the entire secret with private permissions before making it visible at its final path.
pub fn generate_token(path: &Path, force: bool) -> io::Result<()> {
    let dir = path
        .parent()
        .ok_or_else(|| io::Error::other("invalid token path"))?;
    fs::create_dir_all(dir)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        tmp.as_file()
            .set_permissions(fs::Permissions::from_mode(0o600))?;
    }
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|_| io::Error::other("OS randomness unavailable"))?;
    for b in bytes {
        write!(tmp, "{b:02x}")?;
    }
    writeln!(tmp)?;
    tmp.as_file().sync_all()?;
    if force {
        tmp.persist(path)?;
    } else if let Err(e) = tmp.persist_noclobber(path) {
        if e.error.kind() == io::ErrorKind::AlreadyExists {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "token file already exists; omit --generate-token to reuse it or pass --force to rotate it",
            ));
        }
        return Err(e.error);
    }
    Ok(())
}

pub const UNIT: &str = "everyindex-peer.service";

pub fn unit_path(unit: &str) -> io::Result<std::path::PathBuf> {
    let home = std::env::var_os("HOME")
        .filter(|s| !s.is_empty())
        .ok_or_else(|| io::Error::other("HOME is unset"))?;
    Ok(Path::new(&home).join(".config/systemd/user").join(unit))
}

pub fn installed() -> bool {
    if cfg!(target_os = "macos") {
        crate::launchd::default_plist_path(LABEL).is_file()
    } else {
        unit_path(UNIT).is_ok_and(|path| path.is_file())
    }
}

/// Quote each argument for systemd's command parser, including specifier and variable expansion.
pub fn render_unit(args: &[String]) -> String {
    let exec = args
        .iter()
        .map(|arg| {
            let escaped = arg
                .replace('\\', "\\\\")
                .replace('"', "\\\"")
                .replace('%', "%%")
                .replace('$', "$$");
            format!("\"{escaped}\"")
        })
        .collect::<Vec<_>>()
        .join(" ");
    format!(
        "[Unit]\nDescription=Everyindex read-only peer\n\n[Service]\nEnvironment=PATH=/usr/local/bin:/usr/bin:/bin\nExecStart={exec}\nRestart=on-failure\nRestartSec=5\n\n[Install]\nWantedBy=default.target\n"
    )
}

fn systemctl(args: &[&str]) -> io::Result<()> {
    let status = Command::new("systemctl")
        .arg("--user")
        .args(args)
        .stdout(std::process::Stdio::null())
        .status()?;
    if !status.success() {
        return Err(io::Error::other(format!(
            "systemctl --user {} failed ({status})",
            args[0]
        )));
    }
    Ok(())
}

pub fn unit_active(unit: &str) -> io::Result<bool> {
    let result = Command::new("systemctl")
        .args(["--user", "is-active", unit])
        .output()?;
    match result.status.code() {
        Some(0) => Ok(true),
        Some(3 | 4) => Ok(false),
        _ => Err(io::Error::other("cannot query systemd user manager")),
    }
}

pub fn install_unit(unit: &str, path: &Path, content: &str, load: bool) -> io::Result<()> {
    let dir = path
        .parent()
        .ok_or_else(|| io::Error::other("invalid unit path"))?;
    let replacing = path.is_file();
    fs::create_dir_all(dir)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(content.as_bytes())?;
    tmp.persist(path).map_err(|e| e.error)?;
    if load {
        load_unit(unit, path, replacing)?;
    }
    Ok(())
}

/// Activate a unit already on disk, optionally restarting a running instance.
pub fn load_unit(unit: &str, path: &Path, replacing: bool) -> io::Result<()> {
    systemctl(&["daemon-reload"])?;
    let target = if path == unit_path(unit)? {
        unit
    } else {
        path.to_str()
            .ok_or_else(|| io::Error::other("unit path must be UTF-8"))?
    };
    systemctl(&["enable", "--now", target])?;
    // enable --now alone leaves a running process using its old configuration and token.
    if replacing {
        systemctl(&["restart", unit])?;
    }
    Ok(())
}

pub fn uninstall_unit(unit: &str, path: &Path, unload: bool) -> io::Result<()> {
    if !path.try_exists()? {
        return Ok(());
    }
    if unload {
        systemctl(&["disable", "--now", unit])?;
    }
    fs::remove_file(path)?;
    if unload {
        systemctl(&["daemon-reload"])?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn persistent_job_has_no_sync_triggers_or_inherited_environment() {
        let job = launch_agent(
            LABEL,
            Path::new("/demo/data/index.sqlite"),
            vec!["/demo/eidx".into()],
        );
        let plist = crate::launchd::render_launchd_plist(&job);
        assert!(!plist.contains("WatchPaths") && !plist.contains("StartInterval"));
        assert!(plist.contains("/demo/data/logs/com.everyindex.peer.err.log"));
        assert!(job.extra_env.is_empty());
        for dir in [
            "/opt/homebrew/bin",
            "/usr/local/bin",
            "/Applications/Tailscale.app/Contents/MacOS",
        ] {
            assert!(plist.contains(dir));
        }
    }

    #[test]
    fn systemd_escapes_paths_and_specifiers_without_a_shell() {
        let unit = render_unit(&[
            r#"/path with spaces/100%/eidx"#.into(),
            r#"a\b"c${USER}"#.into(),
        ]);
        assert!(unit.contains(r#"ExecStart="/path with spaces/100%%/eidx" "a\\b\"c$${USER}""#));
    }
}
