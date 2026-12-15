//! Subprocess bridge to the disposable local Python Clipstral MLX helper (ADR 0007).

use crate::interpreter::{
    CLIPSTRAL_EMBEDDING_DIM, InterpreterError, VisualEmbeddingInterpreter, l2_normalize_embedding,
};
use crate::subprocess::{
    CLIPSTRAL_REQUEST_TIMEOUT, configure_process_group, graceful_shutdown_child,
    read_line_with_deadline, write_all_with_deadline,
};
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Default HuggingFace MLX repo for Clipstral on Apple Silicon.
pub const DEFAULT_CLIPSTRAL_MODEL: &str = "notnotsamuel/mistral-multimodal-embed-1B-MLX";

/// Default Clipstral MLX weight preset (8-bit eliminates 4-bit quantization noise with faster query latency).
pub const DEFAULT_CLIPSTRAL_PRESET: &str = "8bit";

#[derive(Debug, Serialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum HelperRequest<'a> {
    Ping,
    EmbedText { text: &'a str },
    EmbedImage { path: &'a str },
    EmbedVideoFrames { frames: &'a [String] },
}

#[derive(Debug, Deserialize)]
struct HelperResponse {
    ok: bool,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    embedding: Option<Vec<f32>>,
    #[serde(default)]
    error: Option<String>,
}

struct WorkerProcess {
    child: Child,
    cache_only: bool,
    stdin: Option<ChildStdin>,
    stdout: ChildStdout,
    pending_stdout: Vec<u8>,
}

impl WorkerProcess {
    fn spawn(program: &str, args: &[String], cache_only: bool) -> Result<Self, InterpreterError> {
        let mut cmd = Command::new(program);
        if cache_only {
            cmd.env("EIDX_CLIPSTRAL_CACHE_ONLY", "1")
                .env("HF_HUB_OFFLINE", "1")
                .env("UV_OFFLINE", "1");
        }
        cmd.args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());
        configure_process_group(&mut cmd);
        let mut child = cmd
            .spawn()
            .map_err(|err| InterpreterError::VisualEmbedding {
                message: if err.kind() == std::io::ErrorKind::NotFound && program == "uv" {
                    format!(
                        "failed to launch Clipstral helper '{program}': {err} (install uv with `brew install uv`)"
                    )
                } else {
                    format!("failed to launch Clipstral helper '{program}': {err}")
                },
            })?;

        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| InterpreterError::VisualEmbedding {
                message: "failed to capture Clipstral helper stdin".to_string(),
            })?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| InterpreterError::VisualEmbedding {
                message: "failed to capture Clipstral helper stdout".to_string(),
            })?;

        Ok(Self {
            child,
            cache_only,
            stdin: Some(stdin),
            stdout,
            pending_stdout: Vec::new(),
        })
    }

    fn send_request(
        &mut self,
        req: &HelperRequest<'_>,
        timeout: Duration,
    ) -> Result<HelperResponse, InterpreterError> {
        let deadline = Instant::now() + timeout;
        let mut payload =
            serde_json::to_string(req).map_err(|err| InterpreterError::VisualEmbedding {
                message: format!("failed to serialize helper request: {err}"),
            })?;
        payload.push('\n');
        let stdin = self
            .stdin
            .as_mut()
            .ok_or_else(|| InterpreterError::VisualEmbedding {
                message: "Clipstral helper stdin already closed".to_string(),
            })?;
        write_all_with_deadline(stdin, payload.as_bytes(), deadline, timeout).map_err(|err| {
            InterpreterError::VisualEmbedding {
                message: format!("failed writing request to Clipstral helper: {err}"),
            }
        })?;

        let Some(line) = read_line_with_deadline(
            &mut self.stdout,
            &mut self.pending_stdout,
            deadline,
            timeout,
        )
        .map_err(|err| InterpreterError::VisualEmbedding {
            message: format!("failed reading response from Clipstral helper: {err}"),
        })?
        else {
            return Err(InterpreterError::VisualEmbedding {
                message: "Clipstral helper exited unexpectedly (EOF on stdout)".to_string(),
            });
        };

        serde_json::from_str::<HelperResponse>(&line).map_err(|err| {
            InterpreterError::VisualEmbedding {
                message: format!(
                    "invalid JSON response from Clipstral helper: {err} (raw: {})",
                    line.trim()
                ),
            }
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

/// Local Clipstral NDJSON adapter with a private socket or a direct pipe worker.
pub struct ClipstralSubprocessInterpreter {
    program: String,
    args: Vec<String>,
    model_id: String,
    version: String,
    request_timeout: Duration,
    worker: Mutex<Option<WorkerProcess>>,
    #[cfg(unix)]
    bundled: bool,
}

impl ClipstralSubprocessInterpreter {
    pub fn from_command(
        program: impl Into<String>,
        args: Vec<String>,
        model_id: impl Into<String>,
    ) -> Self {
        let model_id = model_id.into();
        let version = model_id.clone();
        Self {
            program: program.into(),
            args,
            model_id,
            version,
            request_timeout: CLIPSTRAL_REQUEST_TIMEOUT,
            worker: Mutex::new(None),
            #[cfg(unix)]
            bundled: false,
        }
    }

    /// Overrides the per-request wall-clock timeout for the persistent helper worker.
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.request_timeout = timeout;
        self
    }

    /// Launches the disposable `helpers/clipstral/clipstral_embed.py` helper via `uv run`.
    pub fn for_uv_helper(helper_script: impl AsRef<Path>, model_id: impl Into<String>) -> Self {
        let resolved = helper_script.as_ref().canonicalize();
        let script = resolved.as_deref().unwrap_or(helper_script.as_ref());
        let model_id = model_id.into();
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
        args.push("--model".to_string());
        args.push(model_id.clone());
        let mut interp = Self::from_command("uv", args, model_id);
        #[cfg(unix)]
        {
            interp.bundled = script
                .parent()
                .is_some_and(|p| p.join("../warm_socket.py").is_file());
        }
        interp.version = format!("{}@{}", interp.model_id, DEFAULT_CLIPSTRAL_PRESET);
        interp
    }

    /// Appends `--preset <PRESET>` (e.g. `4bit`, `6bit`, `8bit`, `fp16`) for native Clipstral MLX helpers.
    pub fn with_preset(mut self, preset: impl Into<String>) -> Self {
        let preset = preset.into();
        let trimmed = preset.trim();
        if !trimmed.is_empty() {
            self.args.push("--preset".to_string());
            self.args.push(trimmed.to_string());
            self.version = format!("{}@{}", self.model_id, trimmed);
        }
        self
    }

    /// Parses a simple command string (supporting single/double quotes) into program + args.
    pub fn from_command_line(
        command_line: &str,
        model_id: impl Into<String>,
    ) -> Result<Self, InterpreterError> {
        let parts = crate::interpreter::split_command_line(command_line).map_err(|message| {
            InterpreterError::VisualEmbedding {
                message: format!("invalid Clipstral command: {message}"),
            }
        })?;
        let (program, rest) =
            parts
                .split_first()
                .ok_or_else(|| InterpreterError::VisualEmbedding {
                    message: "Clipstral helper command line is empty".to_string(),
                })?;
        Ok(Self::from_command(program.clone(), rest.to_vec(), model_id))
    }

    /// Sends a lightweight `ping` to verify the helper speaks the protocol without loading weights.
    pub fn ping(&self) -> Result<String, InterpreterError> {
        let resp = self.call(&HelperRequest::Ping, true)?;
        if !resp.ok {
            return Err(InterpreterError::VisualEmbedding {
                message: resp
                    .error
                    .unwrap_or_else(|| "Clipstral helper ping failed".to_string()),
            });
        }
        Ok(resp.model.unwrap_or_else(|| self.model_id.clone()))
    }

    fn call(
        &self,
        req: &HelperRequest<'_>,
        cache_only: bool,
    ) -> Result<HelperResponse, InterpreterError> {
        let mut guard = self
            .worker
            .lock()
            .map_err(|_| InterpreterError::VisualEmbedding {
                message: "Clipstral worker mutex poisoned".to_string(),
            })?;

        // A shared adapter may switch from Sync to Search or vice versa.
        // Never reuse a download-enabled process for a query.
        if guard
            .as_ref()
            .is_none_or(|worker| worker.cache_only != cache_only)
        {
            *guard = None;
            #[cfg(unix)]
            {
                let helper = super::warm_helper::Helper {
                    kind: "clipstral",
                    program: &self.program,
                    args: &self.args,
                    model: &self.version,
                    cache_only,
                    bundled: self.bundled,
                };
                if let Some(response) = helper.request(req, self.request_timeout, None) {
                    return response.map_err(|err| InterpreterError::VisualEmbedding {
                        message: format!("Clipstral socket request failed: {err}"),
                    });
                }
            }
            *guard = Some(WorkerProcess::spawn(&self.program, &self.args, cache_only)?);
        }

        let worker = guard.as_mut().expect("worker initialized above");
        match worker.send_request(req, self.request_timeout) {
            Ok(resp) => Ok(resp),
            Err(err) => {
                // Drop dead worker so a future call can cleanly respawn if needed.
                *guard = None;
                Err(err)
            }
        }
    }

    fn expect_embedding(&self, resp: HelperResponse) -> Result<Vec<f32>, InterpreterError> {
        if !resp.ok {
            return Err(InterpreterError::VisualEmbedding {
                message: resp
                    .error
                    .unwrap_or_else(|| "Clipstral helper returned error".to_string()),
            });
        }
        let raw = resp
            .embedding
            .ok_or_else(|| InterpreterError::VisualEmbedding {
                message: "Clipstral helper response missing 'embedding' field".to_string(),
            })?;
        l2_normalize_embedding(raw, CLIPSTRAL_EMBEDDING_DIM)
    }
}

impl VisualEmbeddingInterpreter for ClipstralSubprocessInterpreter {
    fn name(&self) -> &str {
        "clipstral_mlx"
    }

    fn version(&self) -> &str {
        &self.version
    }

    fn embed_text(&self, text: &str) -> Result<Vec<f32>, InterpreterError> {
        let resp = self.call(&HelperRequest::EmbedText { text }, true)?;
        self.expect_embedding(resp)
    }

    fn embed_image(&self, path: &Path) -> Result<Vec<f32>, InterpreterError> {
        let resp = self.call(
            &HelperRequest::EmbedImage {
                path: &path.to_string_lossy(),
            },
            false,
        )?;
        self.expect_embedding(resp)
    }

    fn embed_query_image(&self, path: &Path) -> Result<Vec<f32>, InterpreterError> {
        let resp = self.call(
            &HelperRequest::EmbedImage {
                path: &path.to_string_lossy(),
            },
            true,
        )?;
        self.expect_embedding(resp)
    }

    fn embed_video_frames(&self, frame_paths: &[PathBuf]) -> Result<Vec<f32>, InterpreterError> {
        let frames: Vec<String> = frame_paths
            .iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect();
        let resp = self.call(&HelperRequest::EmbedVideoFrames { frames: &frames }, false)?;
        self.expect_embedding(resp)
    }
}
