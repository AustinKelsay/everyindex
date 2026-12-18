//! Shared timeout-enforcing subprocess runner with Unix process-group cleanup.
//!
//! Keeps Everyindex resilient against hung external tools (`ffmpeg`, `ffprobe`,
//! `pdftotext`, `sips`, `whisper-cli`, `rclone`, and the Clipstral `uv` helper)
//! without adding extra crate dependencies.

use std::io::{self, Read, Write};
use std::path::Path;
use std::process::{Child, Command, Output, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

pub(crate) const PDF_EXTRACT_TIMEOUT: Duration = Duration::from_secs(60);
pub(crate) const OCR_TIMEOUT: Duration = Duration::from_secs(60);
pub(crate) const MEDIA_PROBE_TIMEOUT: Duration = Duration::from_secs(30);
pub(crate) const MEDIA_EXTRACT_TIMEOUT: Duration = Duration::from_secs(120);
pub(crate) const SPEECH_TIMEOUT: Duration = Duration::from_secs(600);
pub(crate) const RCLONE_LIST_TIMEOUT: Duration = Duration::from_secs(120);
pub(crate) const RCLONE_COPY_TIMEOUT: Duration = Duration::from_secs(300);
pub(crate) const CLIPSTRAL_REQUEST_TIMEOUT: Duration = Duration::from_secs(180);
/// Hard cap on captured subprocess `stderr` (and diagnostic `stdout` for file-writing commands)
/// so noisy/corrupt media or PDF tool loops cannot exhaust RAM.
const MAX_SUBPROCESS_DIAG_BYTES: usize = 256 * 1024;

#[derive(Debug)]
pub(crate) enum SubprocessError {
    Io(io::Error),
    TimedOut(Duration),
}

impl SubprocessError {
    pub(crate) fn with_missing_hint(&self, hint: &str) -> String {
        match self {
            SubprocessError::Io(io_err) if io_err.kind() == io::ErrorKind::NotFound => {
                format!("{io_err} ({hint})")
            }
            other => other.to_string(),
        }
    }
}

impl std::fmt::Display for SubprocessError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SubprocessError::Io(err) => write!(f, "{err}"),
            SubprocessError::TimedOut(timeout) => {
                write!(f, "timed out after {:.1}s", timeout.as_secs_f64())
            }
        }
    }
}

impl From<io::Error> for SubprocessError {
    fn from(err: io::Error) -> Self {
        SubprocessError::Io(err)
    }
}

#[cfg(unix)]
unsafe extern "C" {
    fn kill(pid: i32, sig: i32) -> i32;
    fn poll(fds: *mut PollFd, nfds: NfdsT, timeout: i32) -> i32;
    fn fcntl(fd: i32, cmd: i32, ...) -> i32;
    fn access(pathname: *const std::os::raw::c_char, mode: i32) -> i32;
}

#[cfg(unix)]
const X_OK: i32 = 1;

#[cfg(unix)]
#[repr(C)]
struct PollFd {
    fd: i32,
    events: i16,
    revents: i16,
}

#[cfg(target_os = "macos")]
type NfdsT = u32;
#[cfg(all(unix, not(target_os = "macos")))]
type NfdsT = std::ffi::c_ulong;

#[cfg(unix)]
const SIGKILL: i32 = 9;
#[cfg(unix)]
const POLLIN: i16 = 0x0001;
#[cfg(unix)]
const POLLOUT: i16 = 0x0004;
#[cfg(unix)]
const F_GETFL: i32 = 3;
#[cfg(unix)]
const F_SETFL: i32 = 4;
#[cfg(target_os = "macos")]
const O_NONBLOCK: i32 = 0x0004;
#[cfg(all(unix, not(target_os = "macos")))]
const O_NONBLOCK: i32 = 0x0800;

/// Configures `cmd` to launch in its own Unix process group so killing on timeout
/// or Drop terminates both the wrapper (e.g. `uv`) and all descendant processes.
pub(crate) fn configure_process_group(cmd: &mut Command) {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    #[cfg(not(unix))]
    {
        let _ = cmd;
    }
}

/// Force-kills a child process and its Unix process group, then reaps it.
pub(crate) fn kill_process_group(child: &mut Child) {
    #[cfg(unix)]
    {
        let pid = child.id() as i32;
        if pid > 0 {
            // SAFETY: Negative PID targets the child's process group created via `process_group(0)`.
            unsafe {
                let _ = kill(-pid, SIGKILL);
            }
        }
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// Waits up to `wait_budget` for a child (whose stdin was closed) to exit cleanly,
/// then kills its entire process group so no descendant (e.g. a Python MLX child
/// spawned by `uv`) can survive orphaned.
pub(crate) fn graceful_shutdown_child(child: &mut Child, wait_budget: Duration) {
    let deadline = Instant::now() + wait_budget;
    let mut poll_ms = 5u64;
    let mut exited = false;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => {
                exited = true;
                break;
            }
            Ok(None) => {
                let now = Instant::now();
                if now >= deadline {
                    break;
                }
                let sleep_for = Duration::from_millis(poll_ms).min(deadline - now);
                thread::sleep(sleep_for);
                poll_ms = (poll_ms * 2).min(40);
            }
            Err(_) => break,
        }
    }
    if exited {
        #[cfg(unix)]
        {
            let pid = child.id() as i32;
            if pid > 0 {
                // SAFETY: Reap any lingering descendants in the exited leader's process group.
                unsafe {
                    let _ = kill(-pid, SIGKILL);
                }
            }
        }
    } else {
        kill_process_group(child);
    }
}

/// Runs `cmd` capturing stdout and stderr concurrently with a hard wall-clock timeout
/// enforced through both process exit and pipe draining (so descendants holding stdout/stderr
/// open cannot block past the deadline).
pub(crate) fn run_command_with_timeout(
    cmd: &mut Command,
    timeout: Duration,
) -> Result<Output, SubprocessError> {
    run_command_impl(cmd, timeout, None, None)
}

/// Runs `cmd` with a hard wall-clock timeout while retaining at most `max_stdout_bytes` of
/// stdout in memory (draining any excess stdout until EOF so the child never stalls on a
/// full pipe or dies with SIGPIPE before exiting).
pub(crate) fn run_command_with_timeout_and_stdout_cap(
    cmd: &mut Command,
    timeout: Duration,
    max_stdout_bytes: usize,
) -> Result<Output, SubprocessError> {
    run_command_impl(cmd, timeout, None, Some(max_stdout_bytes))
}

/// Runs `cmd` with a hard wall-clock timeout and an optional live directory byte-size cap
/// (checked on every poll tick; if total bytes under `dir` exceed `max_bytes`, the child
/// process group is killed immediately).
pub(crate) fn run_command_with_timeout_and_dir_cap(
    cmd: &mut Command,
    timeout: Duration,
    dir_cap: Option<(&Path, u64)>,
) -> Result<Output, SubprocessError> {
    run_command_impl(cmd, timeout, dir_cap, Some(MAX_SUBPROCESS_DIAG_BYTES))
}

fn read_pipe_bounded(mut pipe: impl Read, max_bytes: Option<usize>) -> Vec<u8> {
    let Some(limit) = max_bytes else {
        let mut buf = Vec::new();
        let _ = pipe.read_to_end(&mut buf);
        return buf;
    };
    let mut buf = Vec::with_capacity(limit.min(64 * 1024));
    let mut chunk = [0u8; 16 * 1024];
    loop {
        match pipe.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                if buf.len() < limit {
                    let take = n.min(limit - buf.len());
                    buf.extend_from_slice(&chunk[..take]);
                }
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    buf
}

fn run_command_impl(
    cmd: &mut Command,
    timeout: Duration,
    dir_cap: Option<(&Path, u64)>,
    max_stdout_bytes: Option<usize>,
) -> Result<Output, SubprocessError> {
    configure_process_group(cmd);
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;

    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();

    let (stdout_tx, stdout_rx) = mpsc::channel();
    let (stderr_tx, stderr_rx) = mpsc::channel();

    let stdout_thread = thread::spawn(move || {
        let buf = match stdout_pipe {
            Some(pipe) => read_pipe_bounded(pipe, max_stdout_bytes),
            None => Vec::new(),
        };
        let _ = stdout_tx.send(buf);
    });
    let stderr_thread = thread::spawn(move || {
        let buf = match stderr_pipe {
            Some(pipe) => read_pipe_bounded(pipe, Some(MAX_SUBPROCESS_DIAG_BYTES)),
            None => Vec::new(),
        };
        let _ = stderr_tx.send(buf);
    });

    let deadline = Instant::now() + timeout;
    let mut poll_ms = 2u64;
    let status = loop {
        if let Some((dir, max_bytes)) = dir_cap {
            match directory_file_bytes(dir) {
                Ok(bytes) if bytes > max_bytes => {
                    kill_process_group(&mut child);
                    let _ = stdout_rx.recv_timeout(Duration::from_millis(100));
                    let _ = stderr_rx.recv_timeout(Duration::from_millis(100));
                    return Err(SubprocessError::Io(io::Error::other(format!(
                        "transfer exceeded maximum allowed size of {max_bytes} bytes"
                    ))));
                }
                Ok(_) => {}
                Err(err) => {
                    kill_process_group(&mut child);
                    let _ = stdout_rx.recv_timeout(Duration::from_millis(100));
                    let _ = stderr_rx.recv_timeout(Duration::from_millis(100));
                    return Err(SubprocessError::Io(io::Error::other(format!(
                        "failed inspecting temporary transfer directory size: {err}"
                    ))));
                }
            }
        }

        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                let now = Instant::now();
                if now >= deadline {
                    kill_process_group(&mut child);
                    let _ = stdout_rx.recv_timeout(Duration::from_millis(100));
                    let _ = stderr_rx.recv_timeout(Duration::from_millis(100));
                    return Err(SubprocessError::TimedOut(timeout));
                }
                let sleep_for = Duration::from_millis(poll_ms).min(deadline - now);
                thread::sleep(sleep_for);
                poll_ms = (poll_ms * 2).min(25);
            }
            Err(err) => {
                kill_process_group(&mut child);
                let _ = stdout_rx.recv_timeout(Duration::from_millis(100));
                let _ = stderr_rx.recv_timeout(Duration::from_millis(100));
                return Err(SubprocessError::Io(err));
            }
        }
    };

    // Enforce the same deadline while draining stdout/stderr so any grandchild holding
    // a pipe open cannot block indefinitely after the direct child exits.
    // On timeout, never block on unbounded thread::JoinHandle::join().
    let stdout = match stdout_rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
        Ok(buf) => buf,
        Err(_) => {
            kill_process_group(&mut child);
            let _ = stdout_rx.recv_timeout(Duration::from_millis(100));
            let _ = stderr_rx.recv_timeout(Duration::from_millis(100));
            return Err(SubprocessError::TimedOut(timeout));
        }
    };
    let stderr = match stderr_rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
        Ok(buf) => buf,
        Err(_) => {
            kill_process_group(&mut child);
            let _ = stderr_rx.recv_timeout(Duration::from_millis(100));
            return Err(SubprocessError::TimedOut(timeout));
        }
    };

    // Both channels delivered their buffers above, so the reader threads have already exited.
    let _ = stdout_thread.join();
    let _ = stderr_thread.join();
    // Final post-exit directory cap check closes the window between the last poll tick and exit.
    if let Some((dir, max_bytes)) = dir_cap {
        match directory_file_bytes(dir) {
            Ok(bytes) if bytes > max_bytes => {
                return Err(SubprocessError::Io(io::Error::other(format!(
                    "transfer exceeded maximum allowed size of {max_bytes} bytes"
                ))));
            }
            Ok(_) => {}
            Err(err) => {
                return Err(SubprocessError::Io(io::Error::other(format!(
                    "failed inspecting temporary transfer directory size: {err}"
                ))));
            }
        }
    }
    Ok(Output {
        status,
        stdout,
        stderr,
    })
}

fn directory_file_bytes(dir: &Path) -> io::Result<u64> {
    let entries = std::fs::read_dir(dir)?;
    let mut total: u64 = 0;
    for entry_res in entries {
        let entry = match entry_res {
            Ok(e) => e,
            Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
            Err(err) => return Err(err),
        };
        let meta = match entry.metadata() {
            Ok(m) => m,
            Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
            Err(err) => return Err(err),
        };
        if meta.is_file() {
            total = total.saturating_add(meta.len());
        } else if meta.is_dir() {
            total = total.saturating_add(directory_file_bytes(&entry.path())?);
        }
    }
    Ok(total)
}

/// Writes `bytes` to a worker pipe or socket before `deadline` without blocking forever
/// on an unresponsive child whose pipe buffer is full.
pub(crate) fn write_all_with_deadline(
    #[cfg(unix)] stdin: &mut (impl Write + std::os::fd::AsRawFd),
    #[cfg(not(unix))] stdin: &mut impl Write,
    bytes: &[u8],
    deadline: Instant,
    total_timeout: Duration,
) -> Result<(), SubprocessError> {
    #[cfg(unix)]
    {
        let fd = stdin.as_raw_fd();
        // SAFETY: The writer owns a valid open descriptor.
        let flags = unsafe { fcntl(fd, F_GETFL) };
        if flags < 0 {
            return Err(SubprocessError::Io(io::Error::last_os_error()));
        }
        if (flags & O_NONBLOCK) == 0 && unsafe { fcntl(fd, F_SETFL, flags | O_NONBLOCK) } < 0 {
            return Err(SubprocessError::Io(io::Error::last_os_error()));
        }
    }

    let mut written = 0usize;
    while written < bytes.len() {
        let now = Instant::now();
        if now >= deadline {
            return Err(SubprocessError::TimedOut(total_timeout));
        }

        #[cfg(unix)]
        {
            let remaining_ms = (deadline - now).as_millis().clamp(1, 250) as i32;
            let mut pfd = PollFd {
                fd: stdin.as_raw_fd(),
                events: POLLOUT,
                revents: 0,
            };
            // SAFETY: Valid single `PollFd` pointer for `nfds = 1`.
            let ready = unsafe { poll(&mut pfd, 1, remaining_ms) };
            if ready < 0 {
                let err = io::Error::last_os_error();
                if err.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(SubprocessError::Io(err));
            }
            if ready == 0 {
                continue;
            }
        }

        match stdin.write(&bytes[written..]) {
            Ok(0) => {
                return Err(SubprocessError::Io(io::Error::new(
                    io::ErrorKind::WriteZero,
                    "failed to write request bytes to subprocess stdin",
                )));
            }
            Ok(n) => written += n,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) if err.kind() == io::ErrorKind::WouldBlock => continue,
            Err(err) => return Err(SubprocessError::Io(err)),
        }
    }
    Ok(())
}

/// Reads a single `\n`-terminated UTF-8 line from a worker pipe or socket before `deadline`.
///
/// Any extra bytes read past `\n` remain in `pending` for subsequent calls.
/// Returns `Ok(None)` on clean EOF with no buffered data.
pub(crate) fn read_line_with_deadline(
    #[cfg(unix)] stdout: &mut (impl Read + std::os::fd::AsRawFd),
    #[cfg(not(unix))] stdout: &mut impl Read,
    pending: &mut Vec<u8>,
    deadline: Instant,
    total_timeout: Duration,
) -> Result<Option<String>, SubprocessError> {
    loop {
        if let Some(pos) = pending.iter().position(|&b| b == b'\n') {
            let line_bytes: Vec<u8> = pending.drain(..=pos).collect();
            return Ok(Some(String::from_utf8_lossy(&line_bytes).into_owned()));
        }

        let now = Instant::now();
        if now >= deadline {
            return Err(SubprocessError::TimedOut(total_timeout));
        }

        #[cfg(unix)]
        {
            let remaining_ms = (deadline - now).as_millis().clamp(1, 250) as i32;
            let mut pfd = PollFd {
                fd: stdout.as_raw_fd(),
                events: POLLIN,
                revents: 0,
            };
            // SAFETY: Valid single `PollFd` pointer for `nfds = 1`.
            let ready = unsafe { poll(&mut pfd, 1, remaining_ms) };
            if ready < 0 {
                let err = io::Error::last_os_error();
                if err.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(SubprocessError::Io(err));
            }
            if ready == 0 {
                continue;
            }
        }

        let mut chunk = [0u8; 4096];
        match stdout.read(&mut chunk) {
            Ok(0) => {
                if pending.is_empty() {
                    return Ok(None);
                }
                let line_bytes = std::mem::take(pending);
                return Ok(Some(String::from_utf8_lossy(&line_bytes).into_owned()));
            }
            Ok(n) => pending.extend_from_slice(&chunk[..n]),
            Err(err) if err.kind() == io::ErrorKind::WouldBlock => continue,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(SubprocessError::Io(err)),
        }
    }
}

/// Outcome of a bounded diagnostic binary probe (`--version` / `-v` / `--help`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinaryProbeOutcome {
    Available,
    NonZero(Option<i32>),
    NotFound,
    TimedOut,
    IoError(io::ErrorKind),
}

/// Runs a diagnostic command with a hard wall-clock timeout, Unix process-group cleanup,
/// stdin closed, and zero retained stdout bytes so hung or noisy tools cannot stall or OOM `doctor`.
pub fn probe_binary_with_timeout(
    bin: &Path,
    args: &[&str],
    timeout: Duration,
) -> BinaryProbeOutcome {
    let mut cmd = Command::new(bin);
    cmd.args(args);
    match run_command_with_timeout_and_stdout_cap(&mut cmd, timeout, 0) {
        Ok(out) if out.status.success() => BinaryProbeOutcome::Available,
        Ok(out) => BinaryProbeOutcome::NonZero(out.status.code()),
        Err(SubprocessError::TimedOut(_)) => BinaryProbeOutcome::TimedOut,
        Err(SubprocessError::Io(err)) if err.kind() == io::ErrorKind::NotFound => {
            BinaryProbeOutcome::NotFound
        }
        Err(SubprocessError::Io(err)) => BinaryProbeOutcome::IoError(err.kind()),
    }
}

/// True iff `path` contains a platform path separator (matching POSIX `execvp` lookup rules).
pub(crate) fn has_path_separator(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        path.as_os_str().as_bytes().contains(&b'/')
    }
    #[cfg(not(unix))]
    {
        path.to_string_lossy().chars().any(std::path::is_separator)
    }
}

/// Checks whether `binary` resolves to an executable file for the current user
/// (directly if it contains a path separator, or via `PATH` lookup) without spawning a subprocess.
pub(crate) fn binary_is_available(binary: &Path) -> bool {
    if binary.as_os_str().is_empty() {
        return false;
    }
    if has_path_separator(binary) {
        return is_executable_file(binary);
    }
    let Some(path_var) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path_var).any(|dir| is_executable_file(&dir.join(binary)))
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;
        let Ok(c_path) = CString::new(path.as_os_str().as_bytes()) else {
            return false;
        };
        // SAFETY: `c_path` is a valid NUL-terminated path passed to POSIX `access(2)` with `X_OK`.
        unsafe { access(c_path.as_ptr(), X_OK) == 0 }
    }
    #[cfg(not(unix))]
    {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn run_command_with_timeout_kills_hung_process_group() {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "sleep 30 & wait"]);
        let start = Instant::now();
        let err = run_command_with_timeout(&mut cmd, Duration::from_millis(120))
            .expect_err("hung command should time out");
        assert!(matches!(err, SubprocessError::TimedOut(_)));
        assert!(
            start.elapsed() < Duration::from_secs(3),
            "timeout cleanup took too long: {:?}",
            start.elapsed()
        );
    }

    #[cfg(unix)]
    #[test]
    fn run_command_with_timeout_kills_grandchild_holding_stdout_after_child_exits() {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "(sleep 30) & exit 0"]);
        let start = Instant::now();
        let err = run_command_with_timeout(&mut cmd, Duration::from_millis(150))
            .expect_err("grandchild retaining stdout past deadline must time out");
        assert!(matches!(err, SubprocessError::TimedOut(_)));
        assert!(
            start.elapsed() < Duration::from_secs(3),
            "grandchild pipe cleanup took too long: {:?}",
            start.elapsed()
        );
    }

    #[cfg(unix)]
    #[test]
    fn write_all_with_deadline_times_out_when_worker_stops_reading_stdin() {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "sleep 30"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        configure_process_group(&mut cmd);
        let mut child = cmd.spawn().unwrap();
        let mut stdin = child.stdin.take().unwrap();
        // Payload larger than OS pipe buffer (typically 64 KiB) forces blocking write unless timed.
        let payload = vec![b'x'; 512 * 1024];
        let timeout = Duration::from_millis(150);
        let start = Instant::now();
        let err = write_all_with_deadline(&mut stdin, &payload, start + timeout, timeout)
            .expect_err("writing >pipe buffer to non-reading child must time out");
        drop(stdin);
        kill_process_group(&mut child);
        assert!(matches!(err, SubprocessError::TimedOut(_)));
        assert!(
            start.elapsed() < Duration::from_secs(3),
            "write deadline cleanup took too long: {:?}",
            start.elapsed()
        );
    }

    #[cfg(unix)]
    #[test]
    fn run_command_with_timeout_returns_output_on_fast_command() {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "printf 'hello\\n'"]);
        let out = run_command_with_timeout(&mut cmd, Duration::from_secs(5)).unwrap();
        assert!(out.status.success());
        assert_eq!(String::from_utf8_lossy(&out.stdout), "hello\n");
    }

    #[cfg(unix)]
    #[test]
    fn run_command_with_timeout_and_stdout_cap_bounds_memory_while_draining_child() {
        let mut cmd = Command::new("python3");
        cmd.args(["-c", "import sys; sys.stdout.write('A' * 200000)"]);
        let out = run_command_with_timeout_and_stdout_cap(&mut cmd, Duration::from_secs(5), 1025)
            .unwrap();
        assert!(
            out.status.success(),
            "child must exit cleanly without SIGPIPE while excess stdout is drained"
        );
        assert_eq!(out.stdout.len(), 1025);
        assert!(out.stdout.iter().all(|&b| b == b'A'));
    }

    #[cfg(unix)]
    #[test]
    fn run_command_with_timeout_and_dir_cap_enforces_cap_even_on_fast_exit() {
        let dir = tempfile::tempdir().unwrap();
        let out_file = dir.path().join("big.bin");
        let mut cmd = Command::new("python3");
        cmd.args([
            "-c",
            "import sys; open(sys.argv[1], 'wb').write(b'x' * 4096)",
            out_file.to_str().unwrap(),
        ]);
        let err = run_command_with_timeout_and_dir_cap(
            &mut cmd,
            Duration::from_secs(5),
            Some((dir.path(), 1024)),
        )
        .expect_err("fast exit writing past dir cap must still fail");
        assert!(err.to_string().contains("exceeded maximum allowed size"));
    }
}
