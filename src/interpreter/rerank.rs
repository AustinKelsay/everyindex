//! Persistent, locked NDJSON bridge to the disposable local reranking helper.
use crate::interpreter::InterpreterError;
use crate::subprocess::{
    configure_process_group, graceful_shutdown_child, read_line_with_deadline,
    write_all_with_deadline,
};
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

pub const DEFAULT_RERANK_MODEL: &str = "mlx-community/Qwen3-Reranker-0.6B-4bit";
/// Pinned Hugging Face revision of [`DEFAULT_RERANK_MODEL`]; keep in step with `helpers/rerank/rerank.py`.
pub const RERANK_MODEL_REVISION: &str = "5f324548f1d20c2b5a450f126fc6ef2fb1126524";
/// Size of the one-time model download, in megabytes, for user-facing notes.
pub const RERANK_MODEL_DOWNLOAD_MB: u32 = 335;
const RERANK_REQUEST_TIMEOUT: Duration = Duration::from_secs(3);
const RERANK_STARTUP_TIMEOUT: Duration = Duration::from_secs(120);

/// The MLX helper runs only on Apple Silicon.
pub fn helper_platform_supported(os: &str, arch: &str) -> bool {
    os == "macos" && arch == "aarch64"
}

/// Hugging Face hub cache directory, resolved like `huggingface_hub` does.
fn hub_cache_dir() -> Option<PathBuf> {
    let var = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty());
    if let Some(dir) = var("HF_HUB_CACHE").or_else(|| var("HUGGINGFACE_HUB_CACHE")) {
        return Some(PathBuf::from(dir));
    }
    if let Some(home) = var("HF_HOME") {
        return Some(PathBuf::from(home).join("hub"));
    }
    if let Some(xdg) = var("XDG_CACHE_HOME") {
        return Some(PathBuf::from(xdg).join("huggingface").join("hub"));
    }
    var("HOME").map(|home| {
        PathBuf::from(home)
            .join(".cache")
            .join("huggingface")
            .join("hub")
    })
}

/// True when everything the helper needs to load the model is on disk, so a search can use it
/// without downloading anything: `EIDX_RERANK_MODEL_PATH` names a model directory, or the pinned
/// revision is complete in the Hugging Face cache. Complete means the config, both tokenizer
/// files the helper's allow-patterns fetch, and every weight shard. A filesystem probe only;
/// never spawns.
pub fn rerank_model_cached() -> bool {
    fn has_model(dir: &Path) -> bool {
        let present = |name: &str| dir.join(name).is_file();
        if !(present("config.json")
            && present("tokenizer.json")
            && present("tokenizer_config.json"))
        {
            return false;
        }
        // A sharded model lists its shards in the index; otherwise any one weights file will do.
        if let Ok(index) = std::fs::read_to_string(dir.join("model.safetensors.index.json")) {
            return serde_json::from_str::<serde_json::Value>(&index)
                .ok()
                .and_then(|v| v["weight_map"].as_object().cloned())
                .is_some_and(|map| {
                    !map.is_empty() && map.values().all(|f| f.as_str().is_some_and(present))
                });
        }
        std::fs::read_dir(dir).is_ok_and(|entries| {
            entries.flatten().any(|e| {
                e.path().extension().is_some_and(|x| x == "safetensors") && e.path().is_file()
            })
        })
    }
    if let Some(path) = std::env::var_os("EIDX_RERANK_MODEL_PATH").filter(|v| !v.is_empty()) {
        return has_model(Path::new(&path));
    }
    hub_cache_dir().is_some_and(|hub| {
        has_model(
            &hub.join(format!(
                "models--{}",
                DEFAULT_RERANK_MODEL.replace('/', "--")
            ))
            .join("snapshots")
            .join(RERANK_MODEL_REVISION),
        )
    })
}

fn uv_helper_args(script: &Path) -> Vec<String> {
    let mut args = vec!["run".to_string()];
    if let Some(parent) = script.parent()
        && parent.join("pyproject.toml").is_file()
    {
        args.push("--project".to_string());
        args.push(parent.to_string_lossy().into_owned());
        if parent.join("uv.lock").is_file() {
            args.push("--frozen".to_string());
        }
    }
    args.push(script.to_string_lossy().into_owned());
    args
}

/// Deadline for the background download run by `eidx sync`: generous for 335 MB on a slow
/// link, but finite so a hung connection (captive portal, stalled network) cannot stall a
/// LaunchAgent Sync forever.
pub const RERANK_FETCH_TIMEOUT: Duration = Duration::from_secs(600);

fn fetch_launch_error(err: &std::io::Error) -> InterpreterError {
    InterpreterError::Rerank {
        message: if err.kind() == std::io::ErrorKind::NotFound {
            format!(
                "failed to launch Reranker helper 'uv': {err} (install uv with `brew install uv`)"
            )
        } else {
            format!("failed to launch Reranker helper 'uv': {err}")
        },
    }
}

/// Downloads the pinned reranker weights into the Hugging Face cache by running the helper's
/// `--fetch` mode, in the foreground with its progress on this process's stderr and no deadline
/// (the user can interrupt). Sends no Catalog, query or Source content. Also completes a partial
/// snapshot.
pub fn fetch_rerank_model(helper_script: impl AsRef<Path>) -> Result<(), InterpreterError> {
    let mut args = uv_helper_args(helper_script.as_ref());
    args.push("--fetch".to_string());
    let status = Command::new("uv")
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .status()
        .map_err(|err| fetch_launch_error(&err))?;
    if status.success() {
        Ok(())
    } else {
        Err(InterpreterError::Rerank {
            message: format!("Reranker model download failed ({status})"),
        })
    }
}

/// Like [`fetch_rerank_model`] for unattended use (Sync): bounded by `timeout`, output captured,
/// and a failure carries a short tail of the helper's stderr. Fetching involves no query or
/// passage text, so that tail is safe to log.
pub fn fetch_rerank_model_with_timeout(
    helper_script: impl AsRef<Path>,
    timeout: Duration,
) -> Result<(), InterpreterError> {
    let mut args = uv_helper_args(helper_script.as_ref());
    args.push("--fetch".to_string());
    let mut cmd = Command::new("uv");
    cmd.args(&args).stdin(Stdio::null());
    let output = match crate::subprocess::run_command_with_timeout(&mut cmd, timeout) {
        Ok(output) => output,
        Err(crate::subprocess::SubprocessError::Io(err)) => return Err(fetch_launch_error(&err)),
        Err(err @ crate::subprocess::SubprocessError::TimedOut(_)) => {
            return Err(InterpreterError::Rerank {
                message: format!("Reranker model download {err}"),
            });
        }
    };
    if output.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    let lines: Vec<&str> = stderr
        .split(['\n', '\r'])
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let mut tail = lines[lines.len().saturating_sub(3)..].join(" | ");
    if let Some((cut, _)) = tail.char_indices().rev().nth(299) {
        tail = tail[cut..].to_string();
    }
    Err(InterpreterError::Rerank {
        message: if tail.is_empty() {
            format!("Reranker model download failed ({})", output.status)
        } else {
            format!("Reranker model download failed ({}): {tail}", output.status)
        },
    })
}

/// Local search-time relevance probabilities; no indexing or Source access.
pub trait RerankInterpreter: Send + Sync {
    fn rerank(&self, query: &str, documents: &[String]) -> Result<Vec<f64>, InterpreterError>;
}
#[derive(Serialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum HelperRequest<'a> {
    Ping,
    Rerank {
        query: &'a str,
        documents: &'a [String],
    },
}
#[derive(Deserialize)]
struct HelperResponse {
    ok: bool,
    model: Option<String>,
    scores: Option<Vec<f64>>,
    error: Option<String>,
}
struct WorkerProcess {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: ChildStdout,
    pending_stdout: Vec<u8>,
    model_loaded: bool,
}

impl WorkerProcess {
    fn spawn(program: &str, args: &[String]) -> Result<Self, InterpreterError> {
        let mut cmd = Command::new(program);
        cmd.args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        configure_process_group(&mut cmd);
        let mut child = cmd
            .spawn()
            .map_err(|err| InterpreterError::Rerank {
                message: if err.kind() == std::io::ErrorKind::NotFound && program == "uv" {
                    format!(
                        "failed to launch Reranker helper '{program}': {err} (install uv with `brew install uv`)"
                    )
                } else {
                    format!("failed to launch Reranker helper '{program}': {err}")
                },
            })?;

        let stdin = child.stdin.take().ok_or_else(|| InterpreterError::Rerank {
            message: "failed to capture Reranker helper stdin".to_string(),
        })?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| InterpreterError::Rerank {
                message: "failed to capture Reranker helper stdout".to_string(),
            })?;

        Ok(Self {
            child,
            stdin: Some(stdin),
            stdout,
            pending_stdout: Vec::new(),
            model_loaded: false,
        })
    }

    fn send_request(
        &mut self,
        req: &HelperRequest<'_>,
        timeout: Duration,
    ) -> Result<HelperResponse, InterpreterError> {
        let deadline = Instant::now() + timeout;
        let mut payload = serde_json::to_string(req).map_err(|err| InterpreterError::Rerank {
            message: format!("failed to serialize helper request: {err}"),
        })?;
        payload.push('\n');
        let stdin = self
            .stdin
            .as_mut()
            .ok_or_else(|| InterpreterError::Rerank {
                message: "Reranker helper stdin already closed".to_string(),
            })?;
        write_all_with_deadline(stdin, payload.as_bytes(), deadline, timeout).map_err(|err| {
            InterpreterError::Rerank {
                message: format!("failed writing request to Reranker helper: {err}"),
            }
        })?;

        let Some(line) = read_line_with_deadline(
            &mut self.stdout,
            &mut self.pending_stdout,
            deadline,
            timeout,
        )
        .map_err(|err| InterpreterError::Rerank {
            message: format!("failed reading response from Reranker helper: {err}"),
        })?
        else {
            return Err(InterpreterError::Rerank {
                message: "Reranker helper exited unexpectedly (EOF on stdout)".to_string(),
            });
        };

        serde_json::from_str::<HelperResponse>(&line).map_err(|err| InterpreterError::Rerank {
            message: format!("invalid JSON response from Reranker helper: {err}"),
        })
    }
}

impl Drop for WorkerProcess {
    fn drop(&mut self) {
        if let Some(mut stdin) = self.stdin.take() {
            let _ = stdin.flush();
            drop(stdin);
        }
        graceful_shutdown_child(&mut self.child, Duration::from_millis(300));
    }
}

/// RerankInterpreter delegating to a disposable local subprocess over NDJSON stdin/stdout.
pub struct RerankSubprocessInterpreter {
    program: String,
    args: Vec<String>,
    model_id: String,
    request_timeout: Duration,
    startup_timeout: Duration,
    worker: Mutex<Option<WorkerProcess>>,
    platform_supported: bool,
    availability: Option<Box<dyn Fn() -> bool + Send + Sync>>,
    /// A model request has succeeded in this process, so later failures are runtime failures.
    started: AtomicBool,
    /// The helper failed before ever succeeding: stay off for the rest of this process.
    startup_failed: AtomicBool,
}

impl RerankSubprocessInterpreter {
    pub fn from_command(
        program: impl Into<String>,
        args: Vec<String>,
        model_id: impl Into<String>,
    ) -> Self {
        let model_id = model_id.into();
        Self {
            program: program.into(),
            args,
            model_id,
            request_timeout: RERANK_REQUEST_TIMEOUT,
            startup_timeout: RERANK_STARTUP_TIMEOUT,
            worker: Mutex::new(None),
            platform_supported: true,
            availability: None,
            started: AtomicBool::new(false),
            startup_failed: AtomicBool::new(false),
        }
    }

    /// Declares the host platform; unsupported ones (anything but macOS on Apple Silicon)
    /// never spawn the helper.
    pub fn with_platform(mut self, os: &str, arch: &str) -> Self {
        self.platform_supported = helper_platform_supported(os, arch);
        self
    }

    /// Cheap per-request precondition (for example "weights are cached"). While it is false,
    /// requests fail without spawning anything, and the interpreter is not disabled, so
    /// reranking resumes once it holds.
    pub fn with_availability(mut self, probe: impl Fn() -> bool + Send + Sync + 'static) -> Self {
        self.availability = Some(Box::new(probe));
        self
    }

    /// Overrides both deadlines, including the first model-loading request.
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.request_timeout = timeout;
        self.startup_timeout = timeout;
        self
    }

    /// Overrides only the first rerank request's model-loading deadline per worker.
    /// A ping does not load the model or consume this allowance.
    pub fn with_startup_timeout(mut self, timeout: Duration) -> Self {
        self.startup_timeout = timeout;
        self
    }

    /// Launches the disposable `helpers/rerank/rerank.py` helper via `uv run`. Search never
    /// downloads weights: without the helper script or cached weights, or off Apple Silicon,
    /// requests fail without spawning anything.
    pub fn for_uv_helper(helper_script: impl AsRef<Path>) -> Self {
        let script = helper_script.as_ref();
        let probe_script = script.to_path_buf();
        Self::from_command(
            "uv",
            uv_helper_args(script),
            DEFAULT_RERANK_MODEL.to_string(),
        )
        .with_platform(std::env::consts::OS, std::env::consts::ARCH)
        .with_availability(move || probe_script.is_file() && rerank_model_cached())
    }

    /// Sends a lightweight `ping` to verify the helper speaks the protocol without loading weights.
    pub fn ping(&self) -> Result<String, InterpreterError> {
        let resp = self.call(&HelperRequest::Ping)?;
        if !resp.ok {
            return Err(InterpreterError::Rerank {
                message: resp
                    .error
                    .unwrap_or_else(|| "Reranker helper ping failed".to_string()),
            });
        }
        Ok(resp.model.unwrap_or_else(|| self.model_id.clone()))
    }

    fn call(&self, req: &HelperRequest<'_>) -> Result<HelperResponse, InterpreterError> {
        if !self.platform_supported {
            return Err(InterpreterError::Rerank {
                message: "local reranking needs macOS on Apple Silicon".to_string(),
            });
        }
        if self.startup_failed.load(Ordering::SeqCst) {
            return Err(InterpreterError::Rerank {
                message: "Reranker helper failed at startup; disabled for this process".to_string(),
            });
        }
        if self.availability.as_ref().is_some_and(|ready| !ready()) {
            return Err(InterpreterError::Rerank {
                message: "Reranker model is not cached; run `eidx fetch-rerank-model`".to_string(),
            });
        }
        let mut guard = self.worker.lock().map_err(|_| InterpreterError::Rerank {
            message: "Reranker worker mutex poisoned".to_string(),
        })?;
        if self.startup_failed.load(Ordering::SeqCst) {
            return Err(InterpreterError::Rerank {
                message: "Reranker helper failed at startup; disabled for this process".to_string(),
            });
        }

        if guard.is_none() {
            match WorkerProcess::spawn(&self.program, &self.args) {
                Ok(worker) => *guard = Some(worker),
                Err(err) => {
                    self.startup_failed.store(true, Ordering::SeqCst);
                    return Err(err);
                }
            }
        }

        let worker = guard.as_mut().expect("worker initialized above");
        let loading = matches!(req, HelperRequest::Rerank { .. }) && !worker.model_loaded;
        let timeout = if loading {
            self.startup_timeout
        } else {
            self.request_timeout
        };
        let response = worker.send_request(req, timeout).and_then(|resp| {
            if let HelperRequest::Rerank { documents, .. } = req {
                if !resp.ok
                    || !resp.scores.as_ref().is_some_and(|scores| {
                        scores.len() == documents.len()
                            && scores
                                .iter()
                                .all(|p| p.is_finite() && (0.0..=1.0).contains(p))
                    })
                {
                    return Err(InterpreterError::Rerank {
                        message: "invalid reranker scores".into(),
                    });
                }
                worker.model_loaded = true;
                self.started.store(true, Ordering::SeqCst);
            }
            Ok(resp)
        });
        match response {
            Ok(resp) => Ok(resp),
            Err(err) => {
                // Drop dead worker so a future call can cleanly respawn if needed, unless the
                // helper never worked in this process (missing MLX, bad install): then stop
                // retrying instead of respawning on every search.
                if !self.started.load(Ordering::SeqCst) {
                    self.startup_failed.store(true, Ordering::SeqCst);
                }
                *guard = None;
                Err(err)
            }
        }
    }
}

impl RerankInterpreter for RerankSubprocessInterpreter {
    fn rerank(&self, query: &str, documents: &[String]) -> Result<Vec<f64>, InterpreterError> {
        let response = self.call(&HelperRequest::Rerank { query, documents })?;
        Ok(response.scores.expect("validated under the worker lock"))
    }
}
