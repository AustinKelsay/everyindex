//! Visual embedding Interpreter boundary (Clipstral 1,024-dim L2-normalized vectors).

use crate::interpreter::InterpreterError;
use std::path::{Path, PathBuf};

/// Embedding dimensionality of Clipstral (`Mistral-Multimodal-Embed-1B`).
pub const CLIPSTRAL_EMBEDDING_DIM: usize = 1024;

/// Narrow contract for local multimodal visual embedding Interpreters (ADR 0007).
///
/// Implementations map natural-language text queries, still images, and ordered
/// video Segment frames (up to 16 frames) into a shared 1,024-dimensional
/// L2-normalized vector space.
pub trait VisualEmbeddingInterpreter: Send + Sync {
    fn name(&self) -> &str;
    fn version(&self) -> &str;

    fn dimension(&self) -> usize {
        CLIPSTRAL_EMBEDDING_DIM
    }

    fn embed_text(&self, text: &str) -> Result<Vec<f32>, InterpreterError>;
    fn embed_image(&self, path: &Path) -> Result<Vec<f32>, InterpreterError>;
    /// A reference image comes from Search, where model downloads are disallowed.
    fn embed_query_image(&self, path: &Path) -> Result<Vec<f32>, InterpreterError> {
        self.embed_image(path)
    }

    fn embed_video_frames(&self, frame_paths: &[PathBuf]) -> Result<Vec<f32>, InterpreterError>;
}

/// Validates vector dimensionality and finite values, returning an L2-normalized unit vector.
pub fn l2_normalize_embedding(
    mut vec: Vec<f32>,
    expected_dim: usize,
) -> Result<Vec<f32>, InterpreterError> {
    if vec.len() != expected_dim {
        return Err(InterpreterError::VisualEmbedding {
            message: format!(
                "expected {expected_dim}-dimensional embedding, got {}",
                vec.len()
            ),
        });
    }

    let mut norm_sq = 0.0f64;
    for &v in &vec {
        if !v.is_finite() {
            return Err(InterpreterError::VisualEmbedding {
                message: "embedding contains non-finite value (NaN or Inf)".to_string(),
            });
        }
        norm_sq += (v as f64) * (v as f64);
    }

    if norm_sq <= f64::EPSILON {
        return Err(InterpreterError::VisualEmbedding {
            message: "embedding has zero L2 norm".to_string(),
        });
    }

    let inv_norm = (1.0 / norm_sq.sqrt()) as f32;
    for v in &mut vec {
        *v *= inv_norm;
    }
    Ok(vec)
}

/// Encodes an f32 embedding slice into little-endian bytes for `sqlite-vec`.
pub fn embedding_to_le_bytes(embedding: &[f32]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(embedding.len() * 4);
    for &v in embedding {
        bytes.extend_from_slice(&v.to_le_bytes());
    }
    bytes
}
