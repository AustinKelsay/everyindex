//! Persistent, locked NDJSON bridge to the disposable local reranking helper.
use crate::interpreter::InterpreterError;
use crate::subprocess::{
    configure_process_group, graceful_shutdown_child, read_line_with_deadline,
    write_all_with_deadline,
};
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub const DEFAULT_RERANK_MODEL: &str = "mlx-community/Qwen3-Reranker-0.6B-4bit";
const RERANK_REQUEST_TIMEOUT: Duration = Duration::from_secs(3);
const RERANK_STARTUP_TIMEOUT: Duration = Duration::from_secs(120);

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
        }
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

    /// Launches the disposable `helpers/rerank/rerank.py` helper via `uv run`.
    pub fn for_uv_helper(helper_script: impl AsRef<Path>) -> Self {
        let script = helper_script.as_ref();
        let model_id = DEFAULT_RERANK_MODEL.to_string();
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
        Self::from_command("uv", args, model_id)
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
        let mut guard = self.worker.lock().map_err(|_| InterpreterError::Rerank {
            message: "Reranker worker mutex poisoned".to_string(),
        })?;

        if guard.is_none() {
            *guard = Some(WorkerProcess::spawn(&self.program, &self.args)?);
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
            }
            Ok(resp)
        });
        match response {
            Ok(resp) => Ok(resp),
            Err(err) => {
                // Drop dead worker so a future call can cleanly respawn if needed.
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
