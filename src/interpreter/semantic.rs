//! Text-embedding **Interpreter** boundary for semantic (dense) document search.
//!
//! A [`TextEmbeddingInterpreter`] maps stored text (PDF text, plain text, OCR, and
//! speech transcripts) and natural-language queries into one L2-normalized vector
//! space. The default [`OllamaTextEmbeddingInterpreter`] calls a local
//! Ollama embedding model (`qwen3-embedding:0.6b` by default). [`OpenAiTextEmbeddingInterpreter`]
//! supports other on-host servers (ADR 0027). This space is separate from the Clipstral visual space.

use super::local_http::{Endpoint, PROBE_TIMEOUT, RequestError, ordered};
use crate::interpreter::InterpreterError;
use serde::Deserialize;
use serde_json::json;
use std::time::Duration;

/// Default local Ollama embedding model for `--semantic`.
pub const DEFAULT_SEMANTIC_MODEL: &str = "qwen3-embedding:0.6b";

/// Embedding dimensionality of the stored text-chunk vector table (`vec_text_chunks`).
pub const TEXT_EMBEDDING_DIM: usize = 1024;

/// Bump when [`chunk_text_for_embedding`] or the head-entry recipe changes, so every
/// Adapter version (and therefore the `text_embedding` stage) is re-run once.
pub const TEXT_CHUNKING_VERSION: &str = "c1200o200m60h600";

/// Target characters per chunk.
pub const CHUNK_CHARS: usize = 1200;
/// Characters of overlap between consecutive chunks.
pub const CHUNK_OVERLAP_CHARS: usize = 200;
/// Maximum chunks embedded per Item (longer text is truncated).
pub const MAX_CHUNKS_PER_ITEM: usize = 60;
/// Characters of the first chunk that follow the filename in the Item head entry.
pub const HEAD_TEXT_CHARS: usize = 600;

/// Query-side instruction for Qwen3-Embedding. Documents are embedded without one, so changing
/// it needs no re-embed (and no `version()` bump). Chosen by the 2026-12-08 hill climb
/// (`evals/hillclimb/ledgers/2026-12-08-semantic-gate.md`) over the model card's generic
/// "Given a search query, retrieve relevant documents that answer the query".
const QUERY_INSTRUCTION_PREFIX: &str =
    "Instruct: Retrieve the personal document that matches this description\nQuery:";
const DOCUMENT_BATCH: usize = 16;
const OLLAMA_TIMEOUT_SECS: u64 = 120;

/// Narrow contract for local text-embedding Interpreters (the `--semantic` Seam).
///
/// `version()` must change whenever the model or the chunking recipe changes: the
/// Catalog compares `(name, version)` against `interpreter_runs` to decide whether the
/// `text_embedding` stage re-runs. Implementations return L2-normalized vectors of
/// length [`TextEmbeddingInterpreter::dimension`].
pub trait TextEmbeddingInterpreter: Send + Sync {
    fn name(&self) -> &str;
    fn version(&self) -> &str;

    fn dimension(&self) -> usize {
        TEXT_EMBEDDING_DIM
    }

    /// Embeds document passages (raw text, no query instruction), one vector per input.
    fn embed_documents(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, InterpreterError>;

    /// Embeds one search query with whatever query-side instruction the model expects.
    fn embed_query(&self, query: &str) -> Result<Vec<f32>, InterpreterError>;
}

/// Lets one embedder serve both Sync (via [`crate::interpreter::InterpreterSuite`]) and
/// query-time search (via the Catalog) without loading the model twice.
impl<T: TextEmbeddingInterpreter + ?Sized> TextEmbeddingInterpreter for std::sync::Arc<T> {
    fn name(&self) -> &str {
        (**self).name()
    }

    fn version(&self) -> &str {
        (**self).version()
    }

    fn dimension(&self) -> usize {
        (**self).dimension()
    }

    fn embed_documents(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, InterpreterError> {
        (**self).embed_documents(texts)
    }

    fn embed_query(&self, query: &str) -> Result<Vec<f32>, InterpreterError> {
        (**self).embed_query(query)
    }
}

/// Validates dimensionality and finiteness and returns an L2-normalized unit vector.
pub fn normalize_text_embedding(
    mut vec: Vec<f32>,
    expected_dim: usize,
) -> Result<Vec<f32>, InterpreterError> {
    if vec.len() != expected_dim {
        return Err(InterpreterError::TextEmbedding {
            message: format!(
                "expected {expected_dim}-dimensional embedding, got {}",
                vec.len()
            ),
        });
    }
    let mut norm_sq = 0.0f64;
    for &v in &vec {
        if !v.is_finite() {
            return Err(InterpreterError::TextEmbedding {
                message: "embedding contains non-finite value (NaN or Inf)".to_string(),
            });
        }
        norm_sq += f64::from(v) * f64::from(v);
    }
    if norm_sq <= f64::EPSILON {
        return Err(InterpreterError::TextEmbedding {
            message: "embedding has zero L2 norm".to_string(),
        });
    }
    let inv = 1.0 / norm_sq.sqrt();
    for v in &mut vec {
        *v = (f64::from(*v) * inv) as f32;
    }
    Ok(vec)
}

/// Splits whitespace-normalized `text` into overlapping chunks of about [`CHUNK_CHARS`]
/// characters (preferring to break at a space), at most [`MAX_CHUNKS_PER_ITEM`] chunks.
pub fn chunk_text_for_embedding(text: &str) -> Vec<String> {
    let normalized: Vec<char> = text
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .collect();
    let n = normalized.len();
    let mut chunks = Vec::new();
    let mut start = 0usize;
    while start < n && chunks.len() < MAX_CHUNKS_PER_ITEM {
        let mut end = (start + CHUNK_CHARS).min(n);
        if end < n {
            let lo = start + CHUNK_CHARS / 2;
            if let Some(pos) = (lo..end).rev().find(|&i| normalized[i] == ' ') {
                end = pos;
            }
        }
        chunks.push(normalized[start..end].iter().collect::<String>());
        if end >= n {
            break;
        }
        start = end.saturating_sub(CHUNK_OVERLAP_CHARS).max(start + 1);
    }
    chunks
}

/// The Item-level head entry: a readable filename stem plus the first chunk's opening.
pub fn head_entry_text(relative_path: &str, first_chunk: &str) -> String {
    let file_name = relative_path.rsplit('/').next().unwrap_or(relative_path);
    let stem = match file_name.rfind('.') {
        Some(dot) if dot > 0 => &file_name[..dot],
        _ => file_name,
    };
    let readable: String = stem
        .chars()
        .map(|c| if matches!(c, '_' | '-' | '.') { ' ' } else { c })
        .collect();
    let readable = readable.split_whitespace().collect::<Vec<_>>().join(" ");
    let opening: String = first_chunk.chars().take(HEAD_TEXT_CHARS).collect();
    format!("{readable}. {opening}").trim().to_string()
}

#[derive(Debug, Deserialize)]
struct OllamaEmbedResponse {
    #[serde(default)]
    embeddings: Vec<Vec<f32>>,
    #[serde(default)]
    error: Option<String>,
}

/// Local Ollama `/api/embed` Adapter (default model `qwen3-embedding:0.6b`).
pub struct OllamaTextEmbeddingInterpreter {
    base_url: String,
    model: String,
    version: String,
    agent: ureq::Agent,
}

impl OllamaTextEmbeddingInterpreter {
    pub fn new(base_url: impl Into<String>, model: impl Into<String>) -> Self {
        let model = model.into();
        let config = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(OLLAMA_TIMEOUT_SECS)))
            .http_status_as_error(false)
            .build();
        Self {
            base_url: base_url.into().trim_end_matches('/').to_string(),
            version: format!("{model}+{TEXT_CHUNKING_VERSION}"),
            model,
            agent: ureq::Agent::new_with_config(config),
        }
    }

    fn embed_batch(&self, inputs: Vec<String>) -> Result<Vec<Vec<f32>>, InterpreterError> {
        let expected = inputs.len();
        let url = format!("{}/api/embed", self.base_url);
        let mut response = self
            .agent
            .post(&url)
            .send_json(json!({ "model": self.model, "input": inputs, "truncate": true }))
            .map_err(|err| InterpreterError::TextEmbeddingUnavailable {
                message: format!(
                    "POST {url} failed: {err} (is Ollama running with `ollama pull {}`?)",
                    self.model
                ),
            })?;
        let status = response.status();
        let body: OllamaEmbedResponse =
            response
                .body_mut()
                .read_json()
                .map_err(|err| InterpreterError::TextEmbedding {
                    message: format!("invalid Ollama embed response (HTTP {status}): {err}"),
                })?;
        if !status.is_success() || body.embeddings.len() != expected {
            let detail = body.error.unwrap_or_else(|| {
                format!("{} embeddings for {expected} inputs", body.embeddings.len())
            });
            let message = format!("Ollama embed failed (HTTP {status}): {detail}");
            return Err(if status.as_u16() == 404 {
                InterpreterError::TextEmbeddingUnavailable {
                    message: format!("{message}; run `ollama pull {}`", self.model),
                }
            } else {
                InterpreterError::TextEmbedding { message }
            });
        }
        if let Some(bad) = body
            .embeddings
            .iter()
            .find(|v| v.len() != TEXT_EMBEDDING_DIM)
        {
            return Err(InterpreterError::TextEmbedding {
                message: format!(
                    "model '{}' returned {}-dimensional embeddings but the Catalog stores {TEXT_EMBEDDING_DIM}; use a {TEXT_EMBEDDING_DIM}-dimensional model (default qwen3-embedding:0.6b via EIDX_SEMANTIC_MODEL)",
                    self.model,
                    bad.len()
                ),
            });
        }
        body.embeddings
            .into_iter()
            .map(|v| normalize_text_embedding(v, TEXT_EMBEDDING_DIM))
            .collect()
    }
}

impl TextEmbeddingInterpreter for OllamaTextEmbeddingInterpreter {
    fn name(&self) -> &str {
        "ollama_embed"
    }

    fn version(&self) -> &str {
        &self.version
    }

    fn embed_documents(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, InterpreterError> {
        let mut out = Vec::with_capacity(texts.len());
        for batch in texts.chunks(DOCUMENT_BATCH) {
            out.extend(self.embed_batch(batch.to_vec())?);
        }
        Ok(out)
    }

    fn embed_query(&self, query: &str) -> Result<Vec<f32>, InterpreterError> {
        let mut vecs = self.embed_batch(vec![format!("{QUERY_INSTRUCTION_PREFIX}{query}")])?;
        vecs.pop().ok_or_else(|| InterpreterError::TextEmbedding {
            message: "Ollama returned no query embedding".to_string(),
        })
    }
}

#[derive(Deserialize)]
struct EmbeddingResponse {
    data: Vec<EmbeddingRow>,
}

#[derive(Deserialize)]
struct EmbeddingRow {
    index: usize,
    embedding: Vec<f32>,
}

/// Local OpenAI-compatible float embeddings. A root URL selects `/v1/embeddings`.
pub struct OpenAiTextEmbeddingInterpreter {
    endpoint: Endpoint,
    model: String,
    version: String,
}

impl OpenAiTextEmbeddingInterpreter {
    pub fn new(url: &str, model: &str) -> Result<Self, InterpreterError> {
        let endpoint = Endpoint::new(url, "/v1/embeddings").map_err(|message| {
            InterpreterError::TextEmbedding {
                message: format!("--semantic-url: {message}"),
            }
        })?;
        Ok(Self {
            endpoint,
            model: model.to_owned(),
            version: format!("v1:{model}+{TEXT_CHUNKING_VERSION}"),
        })
    }

    /// Validate a synthetic embedding without accessing the Catalog.
    pub fn probe(url: &str, model: &str) -> Result<(), InterpreterError> {
        Self::new(url, model)?
            .embed_batch(&["everyindex".into()], PROBE_TIMEOUT)
            .map(|_| ())
    }

    fn embed_batch(
        &self,
        inputs: &[String],
        timeout: Duration,
    ) -> Result<Vec<Vec<f32>>, InterpreterError> {
        let body = json!({"model": self.model, "input": inputs});
        let rows = self
            .endpoint
            .post::<EmbeddingResponse>(body, 4 * 1024 * 1024, timeout)
            .and_then(|response| ordered(response.data, inputs.len(), |row| row.index))
            .map_err(|err| {
                let message = format!("OpenAI-compatible embeddings: {err}");
                match err {
                    RequestError::Unavailable | RequestError::Status(404 | 500..=599) => {
                        InterpreterError::TextEmbeddingUnavailable { message }
                    }
                    _ => InterpreterError::TextEmbedding { message },
                }
            })?;
        rows.into_iter()
            .map(|row| normalize_text_embedding(row.embedding, TEXT_EMBEDDING_DIM))
            .collect()
    }
}

impl TextEmbeddingInterpreter for OpenAiTextEmbeddingInterpreter {
    fn name(&self) -> &str {
        "openai_embed"
    }

    fn version(&self) -> &str {
        &self.version
    }

    fn embed_documents(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, InterpreterError> {
        let mut out = Vec::with_capacity(texts.len());
        for batch in texts.chunks(DOCUMENT_BATCH) {
            out.extend(self.embed_batch(batch, Duration::from_secs(120))?);
        }
        Ok(out)
    }

    fn embed_query(&self, query: &str) -> Result<Vec<f32>, InterpreterError> {
        let input = if self.model.to_ascii_lowercase().contains("qwen3-embedding") {
            format!("{QUERY_INSTRUCTION_PREFIX}{query}")
        } else {
            query.to_owned()
        };
        let mut vectors = self.embed_batch(&[input], Duration::from_secs(5))?;
        Ok(vectors.remove(0)) // embed_batch checked the exact input count.
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunking_overlaps_caps_and_prefers_spaces() {
        assert!(chunk_text_for_embedding("   \n ").is_empty());
        assert_eq!(
            chunk_text_for_embedding("a  b\nc"),
            vec!["a b c".to_string()]
        );
        let long = "word ".repeat(1000);
        let chunks = chunk_text_for_embedding(&long);
        assert!(chunks.len() > 3);
        assert!(chunks.iter().all(|c| c.chars().count() <= CHUNK_CHARS));
        assert!(chunks.iter().all(|c| !c.is_empty() && c.ends_with("word")));
        let huge = "x ".repeat(200_000);
        assert_eq!(chunk_text_for_embedding(&huge).len(), MAX_CHUNKS_PER_ITEM);
    }

    #[test]
    fn head_entry_uses_readable_stem_and_bounded_opening() {
        let head = head_entry_text("dir/my_file-name.v2.pdf", &"z".repeat(2000));
        assert!(head.starts_with("my file name v2. z"));
        assert_eq!(
            head.chars().count(),
            "my file name v2. ".len() + HEAD_TEXT_CHARS
        );
    }

    #[test]
    fn normalization_rejects_bad_vectors() {
        assert!(normalize_text_embedding(vec![1.0, 2.0], 3).is_err());
        assert!(normalize_text_embedding(vec![0.0; 3], 3).is_err());
        assert!(normalize_text_embedding(vec![f32::NAN, 1.0, 0.0], 3).is_err());
        let v = normalize_text_embedding(vec![3.0, 4.0], 2).unwrap();
        assert!((v[0] - 0.6).abs() < 1e-6 && (v[1] - 0.8).abs() < 1e-6);
    }
}
