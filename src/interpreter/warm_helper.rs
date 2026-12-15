//! On-demand Unix helpers. Only a failed startup belongs to this caller.
//! A connected daemon owns its own lifetime, independent of any CLI or MCP worker.
use crate::subprocess::{kill_process_group, read_line_with_deadline, write_all_with_deadline};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use socket2::{Domain, SockAddr, Socket, Type};
use std::fs::{self, DirBuilder, File, Metadata, OpenOptions, TryLockError};
use std::io::{self, ErrorKind};
use std::os::unix::{
    fs::{DirBuilderExt, FileTypeExt, MetadataExt, OpenOptionsExt},
    net::UnixStream,
    process::CommandExt,
};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

const POLL: Duration = Duration::from_millis(15);
const CONTROL: Duration = Duration::from_secs(1);

fn uid() -> u32 {
    // SAFETY: geteuid has no preconditions.
    unsafe { libc::geteuid() }
}

fn override_dir() -> Option<PathBuf> {
    std::env::var_os("EIDX_HELPER_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

fn directory(create: bool) -> io::Result<PathBuf> {
    let dir = override_dir().unwrap_or_else(|| {
        std::env::var_os("XDG_RUNTIME_DIR")
            .filter(|v| !v.is_empty())
            .map(|d| PathBuf::from(d).join("eidx"))
            .filter(|d| d.is_absolute() && d.as_os_str().len() + 32 < 100)
            .unwrap_or_else(|| PathBuf::from(format!("/tmp/eidx-{}", uid())))
    });
    // Strip trailing separators and "/." before lstat, or the OS can follow
    // a final symlink even though symlink_metadata was requested.
    let dir: PathBuf = dir.components().collect();
    if !dir.is_absolute() || dir.as_os_str().len() + 32 >= 100 {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "expected a short absolute helper directory",
        ));
    }
    if create
        && let Err(e) = DirBuilder::new().mode(0o700).create(&dir)
        && e.kind() != ErrorKind::AlreadyExists
    {
        return Err(e);
    }
    let meta = fs::symlink_metadata(&dir)?;
    if !meta.is_dir() || meta.uid() != uid() || meta.mode() & 0o7777 != 0o700 {
        return Err(io::Error::new(
            ErrorKind::PermissionDenied,
            "expected an owner-only helper directory (0700)",
        ));
    }
    Ok(dir)
}

fn socket_metadata(path: &Path) -> io::Result<Metadata> {
    let meta = fs::symlink_metadata(path)?;
    if !meta.file_type().is_socket() || meta.uid() != uid() || meta.mode() & 0o777 != 0o600 {
        return Err(io::Error::new(
            ErrorKind::PermissionDenied,
            "unsafe helper socket",
        ));
    }
    Ok(meta)
}

fn startup_lock(path: &Path, deadline: Instant) -> io::Result<File> {
    let lock = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path.with_extension("sock.lock"))?;
    let meta = lock.metadata()?;
    if !meta.is_file() || meta.uid() != uid() || meta.mode() & 0o777 != 0o600 {
        return Err(ErrorKind::PermissionDenied.into());
    }
    loop {
        match lock.try_lock() {
            Ok(()) => return Ok(lock),
            Err(TryLockError::WouldBlock) if Instant::now() < deadline => thread::sleep(POLL),
            Err(TryLockError::WouldBlock) => return Err(ErrorKind::TimedOut.into()),
            Err(TryLockError::Error(e)) => return Err(e),
        }
    }
}

fn connect(path: &Path, deadline: Instant) -> io::Result<UnixStream> {
    socket_metadata(path)?;
    let socket = Socket::new(Domain::UNIX, Type::STREAM, None)?;
    let remaining = deadline
        .checked_duration_since(Instant::now())
        .ok_or(ErrorKind::TimedOut)?;
    socket.connect_timeout(&SockAddr::unix(path)?, remaining)?;
    Ok(std::os::fd::OwnedFd::from(socket).into())
}

fn exchange<T: DeserializeOwned>(
    mut stream: UnixStream,
    request: &impl Serialize,
    start: Instant,
    timeout: Duration,
) -> io::Result<T> {
    let mut bytes = serde_json::to_vec(request)?;
    bytes.push(b'\n');
    let deadline = start + timeout;
    write_all_with_deadline(&mut stream, &bytes, deadline, timeout)
        .map_err(|e| io::Error::other(e.to_string()))?;
    let line = read_line_with_deadline(&mut stream, &mut Vec::new(), deadline, timeout)
        .map_err(|e| io::Error::other(e.to_string()))?
        .ok_or(ErrorKind::UnexpectedEof)?;
    if !line.ends_with('\n') {
        return Err(ErrorKind::UnexpectedEof.into());
    }
    Ok(serde_json::from_str(&line)?)
}

pub(super) struct Helper<'a> {
    pub kind: &'static str,
    pub program: &'a str,
    pub args: &'a [String],
    pub model: &'a str,
    pub cache_only: bool,
    pub bundled: bool,
}

impl Helper<'_> {
    fn path(&self) -> io::Result<PathBuf> {
        let mut hash = Sha256::new();
        hash.update(serde_json::to_vec(&(
            self.kind,
            self.program,
            self.args,
            self.model,
            self.cache_only,
        ))?);
        // Resolve relative commands and local model overrides in the caller's
        // checkout. Bundled Hub models should be shared across CLI working dirs.
        let relative_model = self.args.windows(2).any(|pair| {
            pair[0] == "--model"
                && Path::new(&pair[1]).is_relative()
                && Path::new(&pair[1]).is_dir()
        }) || ["EIDX_RERANK_MODEL_PATH", "EIDX_VISUAL_RERANK_MODEL_PATH"]
            .iter()
            .filter_map(std::env::var_os)
            .any(|v| !v.is_empty() && Path::new(&v).is_relative());
        if !self.bundled || relative_model {
            hash.update(std::env::current_dir()?.as_os_str().as_encoded_bytes());
        }
        let settings: &[&str] = if self.kind == "clipstral" {
            &[
                "EIDX_CLIPSTRAL_REVISION",
                "EIDX_CLIPSTRAL_PRESET",
                "EIDX_CLIPSTRAL_CACHE_ONLY",
            ]
        } else {
            &["EIDX_RERANK_MODEL_PATH", "EIDX_VISUAL_RERANK_MODEL_PATH"]
        };
        // Search forces both offline settings. Sync inherits them and must
        // never borrow a download-enabled worker for an offline invocation.
        let inherited = ["HF_HUB_OFFLINE", "UV_OFFLINE"]
            .into_iter()
            .filter(|_| !self.cache_only);
        for name in settings.iter().copied().chain(inherited).chain([
            "HOME",
            "HF_HOME",
            "HF_HUB_CACHE",
            "HUGGINGFACE_HUB_CACHE",
            "XDG_CACHE_HOME",
        ]) {
            hash.update([0]);
            hash.update(
                std::env::var_os(name)
                    .unwrap_or_default()
                    .as_encoded_bytes(),
            );
        }
        let digest = format!("{:x}", hash.finalize());
        Ok(directory(true)?.join(format!("{}-{}.sock", self.kind, &digest[..16])))
    }

    fn ready(&self, path: &Path, deadline: Instant) -> io::Result<(UnixStream, bool)> {
        match connect(path, deadline) {
            Ok(stream) => return Ok((stream, false)),
            Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::ConnectionRefused) => (),
            Err(e) => return Err(e),
        }
        let _lock = startup_lock(path, deadline)?;
        match connect(path, deadline) {
            Ok(stream) => return Ok((stream, false)),
            Err(e) if e.kind() == ErrorKind::NotFound => (),
            Err(e) if e.kind() == ErrorKind::ConnectionRefused => {
                socket_metadata(path)?;
                fs::remove_file(path)?;
            }
            Err(e) => return Err(e),
        }
        let mut cmd = Command::new(self.program);
        cmd.args(self.args)
            .arg("--socket")
            .arg(path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if self.cache_only {
            cmd.env("HF_HUB_OFFLINE", "1").env("UV_OFFLINE", "1");
            if self.kind == "clipstral" {
                cmd.env("EIDX_CLIPSTRAL_CACHE_ONLY", "1");
            }
        }
        // SAFETY: setsid is async-signal-safe. No allocations or locks before exec.
        unsafe {
            cmd.pre_exec(|| {
                if libc::setsid() < 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let mut child = cmd.spawn()?;
        loop {
            if child.try_wait()?.is_some() {
                return Err(io::Error::other("helper exited before binding"));
            }
            if Instant::now() >= deadline {
                kill_process_group(&mut child);
                return Err(ErrorKind::TimedOut.into());
            }
            match connect(path, deadline) {
                Ok(stream) => {
                    // Reap on long-lived hosts. Detached threads don't delay CLI exit.
                    thread::spawn(move || {
                        let _ = child.wait();
                    });
                    return Ok((stream, true));
                }
                Err(e)
                    if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::ConnectionRefused) =>
                {
                    thread::sleep(POLL)
                }
                Err(e) => {
                    kill_process_group(&mut child);
                    return Err(e);
                }
            }
        }
    }

    /// None means no request was sent and the caller can safely use pipes.
    /// Never replay a timed-out inference or a partial write.
    pub fn request<T: DeserializeOwned>(
        &self,
        request: &impl Serialize,
        timeout: Duration,
        load_timeout: Option<Duration>,
    ) -> Option<io::Result<T>> {
        let enabled = match std::env::var("EIDX_WARM_HELPER").as_deref() {
            Ok("0") => false,
            Ok("1") => true,
            _ => self.bundled || override_dir().is_some(),
        };
        if !enabled {
            return None;
        }
        let start = Instant::now();
        let deadline = start + load_timeout.unwrap_or(timeout);
        let path = self.path().ok()?;
        let (stream, spawned) = match self.ready(&path, deadline) {
            Ok(ready) => ready,
            // An expired lock or startup budget cannot buy a second cold
            // start. In particular, never race a slow launcher with a direct worker.
            Err(err) if err.kind() == ErrorKind::TimedOut || Instant::now() >= deadline => {
                return Some(Err(err));
            }
            Err(_) => return None,
        };
        Some(if spawned {
            exchange(stream, request, start, load_timeout.unwrap_or(timeout))
        } else if let Some(load_timeout) = load_timeout {
            // Loading is per daemon, not per CLI. A ping never consumes the
            // first inference allowance, even across text and image calls.
            exchange::<Value>(stream, &json!({"op":"ping"}), start, timeout).and_then(|info| {
                let budget = if info["model_loaded"] == true {
                    timeout
                } else {
                    load_timeout
                };
                exchange(connect(&path, start + budget)?, request, start, budget)
            })
        } else {
            exchange(stream, request, start, timeout)
        })
    }
}

fn sockets() -> io::Result<Vec<(String, PathBuf)>> {
    let dir = match directory(false) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        other => other?,
    };
    let mut entries = Vec::new();
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        let Some((kind, hash)) = path
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(|n| n.strip_suffix(".sock"))
            .and_then(|n| n.split_once('-'))
        else {
            continue;
        };
        if matches!(kind, "clipstral" | "rerank")
            && hash.len() == 16
            && hash.bytes().all(|b| b.is_ascii_hexdigit())
            && socket_metadata(&path).is_ok()
        {
            entries.push((kind.to_owned(), path));
        }
    }
    entries.sort();
    Ok(entries)
}

// Never signal a PID supplied by a file or an NDJSON reply. Ask the kernel
// which process actually owns this connection (Python, not its uv wrapper).
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn peer_pid(stream: &UnixStream) -> Option<i32> {
    use std::os::fd::AsRawFd;
    #[cfg(target_os = "macos")]
    let (level, option, mut value) = (libc::SOL_LOCAL, libc::LOCAL_PEERPID, 0i32);
    #[cfg(target_os = "linux")]
    let (level, option, mut value) = (
        libc::SOL_SOCKET,
        libc::SO_PEERCRED,
        libc::ucred {
            pid: 0,
            uid: 0,
            gid: 0,
        },
    );
    let mut size = std::mem::size_of_val(&value) as libc::socklen_t;
    // SAFETY: value has the type and size required by the platform socket option.
    if unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            level,
            option,
            std::ptr::addr_of_mut!(value).cast(),
            &mut size,
        )
    } != 0
    {
        return None;
    }
    #[cfg(target_os = "linux")]
    let value = value.pid;
    (value > 1 && value as u32 != std::process::id()).then_some(value)
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn peer_pid(_: &UnixStream) -> Option<i32> {
    None
}

/// One entry per listening helper. A busy worker may not answer its ping.
#[derive(Serialize)]
pub struct Status {
    pub kind: String,
    pub pid: Option<i32>,
    pub model: Option<String>,
    pub idle_timeout: Option<u64>,
    pub ready: bool,
    pub socket: PathBuf,
}

/// Probe existing sockets only. Never start a helper or create its directory.
pub fn status() -> io::Result<Vec<Status>> {
    let mut rows = Vec::new();
    for (kind, socket) in sockets()? {
        let start = Instant::now();
        let Ok(stream) = connect(&socket, start + CONTROL) else {
            continue;
        };
        let pid = peer_pid(&stream);
        let info =
            exchange::<Value>(stream, &json!({"op":"ping"}), start, CONTROL).unwrap_or_default();
        rows.push(Status {
            kind,
            socket,
            pid: pid.or_else(|| info["pid"].as_i64()?.try_into().ok()),
            model: info["model"].as_str().map(str::to_owned),
            idle_timeout: info["idle_timeout"].as_u64(),
            ready: info["ok"] == true,
        });
    }
    Ok(rows)
}

fn stop_one(path: &Path) -> io::Result<()> {
    let _lock = startup_lock(path, Instant::now() + CONTROL)?;
    let start = Instant::now();
    let stream = match connect(path, start + CONTROL) {
        Ok(stream) => stream,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        Err(e) if e.kind() == ErrorKind::ConnectionRefused => return fs::remove_file(path),
        Err(e) => return Err(e),
    };
    let pid = peer_pid(&stream);
    let _ = exchange::<Value>(stream, &json!({"op":"shutdown"}), start, CONTROL);
    for attempt in 0..2 {
        let deadline = if attempt == 0 {
            start + CONTROL
        } else {
            Instant::now() + CONTROL
        };
        while path.exists() && Instant::now() < deadline {
            thread::sleep(POLL);
        }
        match connect(path, Instant::now() + CONTROL) {
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
            Err(e) if e.kind() == ErrorKind::ConnectionRefused => return fs::remove_file(path),
            Ok(stream) if attempt == 0 => {
                let Some(pid) = pid.filter(|&p| peer_pid(&stream) == Some(p)) else {
                    break;
                };
                // SAFETY: positive kernel-verified peer PID, never a process group.
                unsafe {
                    libc::kill(pid, libc::SIGTERM);
                }
            }
            _ => break,
        }
    }
    Err(io::Error::other(format!(
        "helper did not stop: {}",
        path.display()
    )))
}

/// Ask all warm helpers to exit, also removing stale socket entries.
pub fn stop() -> io::Result<usize> {
    let entries = sockets()?;
    let mut failure = None;
    for (_, path) in &entries {
        if let Err(e) = stop_one(path) {
            failure = Some(e);
        }
    }
    failure.map_or(Ok(entries.len()), Err)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn truncated_socket_responses_are_never_accepted_as_complete_ndjson() {
        let (client, mut server) = UnixStream::pair().unwrap();
        server.write_all(br#"{"ok":true}"#).unwrap();
        server.shutdown(std::net::Shutdown::Write).unwrap();
        let response = exchange::<Value>(client, &json!({"op":"ping"}), Instant::now(), CONTROL);
        assert_eq!(response.unwrap_err().kind(), ErrorKind::UnexpectedEof);
    }

    #[test]
    fn socket_deadline_includes_partial_response_and_backpressure() {
        for request in [String::new(), "x".repeat(2 * 1024 * 1024)] {
            let (client, mut server) = UnixStream::pair().unwrap();
            server.write_all(b"{").unwrap();
            let start = Instant::now();
            let result = exchange::<Value>(client, &request, start, Duration::from_millis(100));
            assert!(result.unwrap_err().to_string().contains("timed out"));
            assert!(start.elapsed() < Duration::from_secs(2));
        }
    }
}
