//! Caption **Interpreter** boundary: a local vision model describes a video keyframe (or the
//! still of a Photos video) in a sentence or two, so picture-only videos get searchable words
//! (ADR 0016).
//!
//! The shipped Adapter, [`OllamaCaptionInterpreter`], calls a local Ollama vision model over
//! `/api/chat`. Nothing leaves the host (ADR 0006). Captions are made at Sync time only: search
//! never calls a captioner and never downloads a model.

use crate::interpreter::{InterpreterError, encode_base64};
use serde::Deserialize;
use serde_json::json;
use std::path::Path;
use std::time::Duration;

/// Default local Ollama vision model for `--captions`.
pub const DEFAULT_CAPTION_MODEL: &str = "qwen3-vl:2b-instruct";

/// Approximate one-time download size of [`DEFAULT_CAPTION_MODEL`], in megabytes.
pub const CAPTION_MODEL_DOWNLOAD_MB: u32 = 1_900;

/// Longest side, in pixels, of the keyframe sent to the model.
pub const CAPTION_IMAGE_MAX_DIM: u32 = 768;

/// Bump when the prompt, image size or keyframe policy changes, so every caption is made again.
pub const CAPTION_PIPELINE_VERSION: &str = "cap1";

/// What the model is asked. A short literal caption won the 2026-12-10 hill climb over a longer
/// scene description (ADR 0016).
pub const CAPTION_PROMPT: &str =
    "Write a short caption for this picture, 8 to 15 words: the main subject and the setting.";

const OLLAMA_CAPTION_TIMEOUT_SECS: u64 = 180;
const OLLAMA_PULL_TIMEOUT_SECS: u64 = 3_600;
/// Upper bound on the tokens one caption may use.
const CAPTION_MAX_TOKENS: u32 = 160;
/// Context window requested from Ollama: one small image plus the prompt and caption. Without
/// it a model loads with its full (huge) default context and wastes memory and time.
const CAPTION_CONTEXT_TOKENS: u32 = 4096;

/// Narrow contract for local caption Interpreters (the `--captions` Seam).
///
/// `version()` must change whenever the model, prompt or keyframe policy changes: the Catalog
/// compares `(name, version)` against `interpreter_runs` to decide whether the `caption` stage
/// re-runs for an Item.
pub trait CaptionInterpreter: Send + Sync {
    fn name(&self) -> &str;
    fn version(&self) -> &str;

    /// Describes one still image (a bounded JPEG) in plain words.
    fn caption_image(&self, path: &Path) -> Result<String, InterpreterError>;
}

/// Collapses whitespace and strips wrapping quotes and markdown marks from a model's answer.
pub fn clean_caption(raw: &str) -> String {
    let joined = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    joined
        .trim_matches(|c: char| matches!(c, '"' | '*' | '`' | '#') || c.is_whitespace())
        .to_string()
}

#[derive(Debug, Deserialize)]
struct ChatMessage {
    #[serde(default)]
    content: String,
}

#[derive(Debug, Deserialize)]
struct ChatResponse {
    #[serde(default)]
    message: Option<ChatMessage>,
    #[serde(default)]
    error: Option<String>,
}

/// Local Ollama `/api/chat` Adapter for a vision model (default `qwen3-vl:2b-instruct`).
pub struct OllamaCaptionInterpreter {
    base_url: String,
    model: String,
    version: String,
    prompt: String,
    agent: ureq::Agent,
}

impl OllamaCaptionInterpreter {
    pub fn new(base_url: impl Into<String>, model: impl Into<String>) -> Self {
        let model = model.into();
        let config = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(OLLAMA_CAPTION_TIMEOUT_SECS)))
            .http_status_as_error(false)
            .build();
        Self {
            base_url: base_url.into().trim_end_matches('/').to_string(),
            version: format!("{model}+{CAPTION_PIPELINE_VERSION}"),
            model,
            prompt: CAPTION_PROMPT.to_string(),
            agent: ureq::Agent::new_with_config(config),
        }
    }
}

impl CaptionInterpreter for OllamaCaptionInterpreter {
    fn name(&self) -> &str {
        "ollama_caption"
    }

    fn version(&self) -> &str {
        &self.version
    }

    fn caption_image(&self, path: &Path) -> Result<String, InterpreterError> {
        let bytes = std::fs::read(path)?;
        let url = format!("{}/api/chat", self.base_url);
        let mut response = self
            .agent
            .post(&url)
            .send_json(json!({
                "model": self.model,
                "stream": false,
                "think": false,
                "messages": [{
                    "role": "user",
                    "content": self.prompt,
                    "images": [encode_base64(&bytes)],
                }],
                "options": { "temperature": 0, "num_predict": CAPTION_MAX_TOKENS, "num_ctx": CAPTION_CONTEXT_TOKENS },
            }))
            .map_err(|err| InterpreterError::CaptionUnavailable {
                message: format!(
                    "POST {url} failed: {err} (is Ollama running with `ollama pull {}`?)",
                    self.model
                ),
            })?;
        let status = response.status();
        let body: ChatResponse =
            response
                .body_mut()
                .read_json()
                .map_err(|err| InterpreterError::Caption {
                    message: format!("invalid Ollama chat response (HTTP {status}): {err}"),
                })?;
        if !status.is_success() {
            let message = format!(
                "Ollama caption failed (HTTP {status}): {}",
                body.error.unwrap_or_default()
            );
            return Err(if status.as_u16() == 404 {
                InterpreterError::CaptionUnavailable {
                    message: format!("{message}; run `eidx fetch-caption-model`"),
                }
            } else {
                InterpreterError::Caption { message }
            });
        }
        let caption = clean_caption(&body.message.map(|m| m.content).unwrap_or_default());
        if caption.is_empty() {
            return Err(InterpreterError::Caption {
                message: "the model returned an empty caption".to_string(),
            });
        }
        Ok(caption)
    }
}

/// The model names a local Ollama serves, or `None` when it is not reachable. Never pulls.
pub fn ollama_installed_models(base_url: &str) -> Option<Vec<String>> {
    let config = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(3)))
        .http_status_as_error(false)
        .build();
    let agent = ureq::Agent::new_with_config(config);
    let url = format!("{}/api/tags", base_url.trim_end_matches('/'));
    let mut response = agent.get(&url).call().ok()?;
    if !response.status().is_success() {
        return None;
    }
    let body: serde_json::Value = response.body_mut().read_json().ok()?;
    Some(
        body["models"]
            .as_array()?
            .iter()
            .filter_map(|m| m["name"].as_str().map(str::to_string))
            .collect(),
    )
}

/// True when `installed` (Ollama model names) includes `model`, treating `name` as `name:latest`.
pub fn caption_model_installed(installed: &[String], model: &str) -> bool {
    let want = if model.contains(':') {
        model.to_string()
    } else {
        format!("{model}:latest")
    };
    installed.contains(&want)
}

/// Downloads `model` into the local Ollama (`/api/pull`, the same as `ollama pull`). The only
/// place a caption model is ever downloaded: Sync and search never call it. Sends no Catalog,
/// query or Source content.
pub fn fetch_caption_model(base_url: &str, model: &str) -> Result<(), InterpreterError> {
    let config = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(OLLAMA_PULL_TIMEOUT_SECS)))
        .http_status_as_error(false)
        .build();
    let agent = ureq::Agent::new_with_config(config);
    let url = format!("{}/api/pull", base_url.trim_end_matches('/'));
    let mut response = agent
        .post(&url)
        .send_json(json!({ "model": model, "stream": false }))
        .map_err(|err| InterpreterError::CaptionUnavailable {
            message: format!("POST {url} failed: {err} (start Ollama with `ollama serve`)"),
        })?;
    let status = response.status();
    let body: serde_json::Value = response.body_mut().read_json().unwrap_or_default();
    if status.is_success() && body["status"].as_str() == Some("success") {
        Ok(())
    } else {
        Err(InterpreterError::Caption {
            message: format!(
                "Ollama could not pull '{model}' (HTTP {status}): {}",
                body["error"].as_str().unwrap_or("unexpected response")
            ),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_caption_collapses_whitespace_and_marks() {
        assert_eq!(
            clean_caption("  **A dog**\n\n runs   on a beach.  "),
            "A dog** runs on a beach."
        );
        assert_eq!(clean_caption("\"A red car.\""), "A red car.");
        assert_eq!(clean_caption(" \n "), "");
    }

    #[test]
    fn installed_model_matching_treats_a_bare_name_as_latest() {
        let installed = vec![
            "qwen3-vl:2b-instruct".to_string(),
            "moondream:latest".to_string(),
        ];
        assert!(caption_model_installed(&installed, "qwen3-vl:2b-instruct"));
        assert!(caption_model_installed(&installed, "moondream"));
        assert!(!caption_model_installed(&installed, "qwen3-vl:8b"));
    }
}
