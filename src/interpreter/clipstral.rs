//! Subprocess bridge to the disposable local Python Clipstral MLX helper (ADR 0007).

use crate::interpreter::{
    CLIPSTRAL_EMBEDDING_DIM, InterpreterError, VisualEmbeddingInterpreter, l2_normalize_embedding,
};
use serde::{Deserialize, Serialize};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::Mutex;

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
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

impl WorkerProcess {
    fn spawn(program: &str, args: &[String]) -> Result<Self, InterpreterError> {
        let mut child = Command::new(program)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .map_err(|err| InterpreterError::VisualEmbedding {
                message: format!("failed to launch Clipstral helper '{program}': {err}"),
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
            stdin,
            stdout: BufReader::new(stdout),
        })
    }

    fn send_request(
        &mut self,
        req: &HelperRequest<'_>,
    ) -> Result<HelperResponse, InterpreterError> {
        let mut payload =
            serde_json::to_string(req).map_err(|err| InterpreterError::VisualEmbedding {
                message: format!("failed to serialize helper request: {err}"),
            })?;
        payload.push('\n');
        self.stdin.write_all(payload.as_bytes()).map_err(|err| {
            InterpreterError::VisualEmbedding {
                message: format!("failed writing request to Clipstral helper: {err}"),
            }
        })?;
        self.stdin
            .flush()
            .map_err(|err| InterpreterError::VisualEmbedding {
                message: format!("failed flushing request to Clipstral helper: {err}"),
            })?;

        let mut line = String::new();
        let bytes =
            self.stdout
                .read_line(&mut line)
                .map_err(|err| InterpreterError::VisualEmbedding {
                    message: format!("failed reading response from Clipstral helper: {err}"),
                })?;
        if bytes == 0 {
            return Err(InterpreterError::VisualEmbedding {
                message: "Clipstral helper exited unexpectedly (EOF on stdout)".to_string(),
            });
        }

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
        let _ = self.stdin.flush();
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// VisualEmbeddingInterpreter delegating to a disposable local subprocess over NDJSON stdin/stdout.
pub struct ClipstralSubprocessInterpreter {
    program: String,
    args: Vec<String>,
    model_id: String,
    version: String,
    worker: Mutex<Option<WorkerProcess>>,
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
            worker: Mutex::new(None),
        }
    }

    /// Launches the disposable `helpers/clipstral/clipstral_embed.py` helper via `uv run`.
    pub fn for_uv_helper(helper_script: impl AsRef<Path>, model_id: impl Into<String>) -> Self {
        let script = helper_script.as_ref();
        let model_id = model_id.into();
        let mut args = vec!["run".to_string()];
        if let Some(parent) = script.parent()
            && parent.join("pyproject.toml").is_file()
        {
            args.push("--project".to_string());
            args.push(parent.to_string_lossy().into_owned());
        }
        args.push(script.to_string_lossy().into_owned());
        args.push("--model".to_string());
        args.push(model_id.clone());
        let mut interp = Self::from_command("uv", args, model_id);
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
        let resp = self.call(&HelperRequest::Ping)?;
        if !resp.ok {
            return Err(InterpreterError::VisualEmbedding {
                message: resp
                    .error
                    .unwrap_or_else(|| "Clipstral helper ping failed".to_string()),
            });
        }
        Ok(resp.model.unwrap_or_else(|| self.model_id.clone()))
    }

    fn call(&self, req: &HelperRequest<'_>) -> Result<HelperResponse, InterpreterError> {
        let mut guard = self
            .worker
            .lock()
            .map_err(|_| InterpreterError::VisualEmbedding {
                message: "Clipstral worker mutex poisoned".to_string(),
            })?;

        if guard.is_none() {
            *guard = Some(WorkerProcess::spawn(&self.program, &self.args)?);
        }

        let worker = guard.as_mut().expect("worker initialized above");
        match worker.send_request(req) {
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
        let resp = self.call(&HelperRequest::EmbedText { text })?;
        self.expect_embedding(resp)
    }

    fn embed_image(&self, path: &Path) -> Result<Vec<f32>, InterpreterError> {
        let path_str = path.to_string_lossy();
        let resp = self.call(&HelperRequest::EmbedImage {
            path: path_str.as_ref(),
        })?;
        self.expect_embedding(resp)
    }

    fn embed_video_frames(&self, frame_paths: &[PathBuf]) -> Result<Vec<f32>, InterpreterError> {
        let frames: Vec<String> = frame_paths
            .iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect();
        let resp = self.call(&HelperRequest::EmbedVideoFrames { frames: &frames })?;
        self.expect_embedding(resp)
    }
}
