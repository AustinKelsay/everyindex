//! Visual embedding Interpreter boundary (1,024-dim L2-normalized vectors) and the
//! cross-platform loopback HTTP multimodal Adapter (`HttpVisualEmbeddingInterpreter`, ADR 0030).

use crate::interpreter::InterpreterError;
use crate::interpreter::local_http::{Endpoint, PROBE_TIMEOUT, ordered};
use crate::interpreter::video::{
    MAX_KEYFRAME_MAX_DIM, MAX_SEGMENT_SAMPLE_FRAMES, encode_base64, render_bounded_image_jpeg,
};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::fs::OpenOptions;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Embedding dimensionality of Clipstral (`Mistral-Multimodal-Embed-1B`) and `vec_embeddings`.
pub const CLIPSTRAL_EMBEDDING_DIM: usize = 1024;

/// Maximum raw image bytes accepted for direct or transcoded HTTP data URL encoding (4 MiB).
pub const MAX_VISUAL_IMAGE_BYTES: usize = 4 * 1024 * 1024;

/// Maximum total encoded `data:image/...;base64,...` payload bytes across one video Segment batch
/// (16 MiB), keeping HTTP POST bodies bounded even for 16-frame segments.
pub const MAX_VIDEO_BATCH_IMAGE_BYTES: usize = 16 * 1024 * 1024;

const QUERY_TEXT_TIMEOUT: Duration = Duration::from_secs(5);
const QUERY_IMAGE_TIMEOUT: Duration = Duration::from_secs(10);
const SYNC_IMAGE_TIMEOUT: Duration = Duration::from_secs(120);
const SINGLE_RESPONSE_LIMIT: u64 = 1024 * 1024;
const BATCH_RESPONSE_LIMIT: u64 = 4 * 1024 * 1024;

/// Static 1x1 opaque PNG data URL used by `HttpVisualEmbeddingInterpreter::probe` so `eidx doctor`
/// validates that the configured server accepts both text and `image_url` inputs.
const PROBE_IMAGE_DATA_URL: &str = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4z8AAAAMBAQDJ/pLvAAAAAElFTkSuQmCC";

/// Rejects control characters in `--visual-model` / `EIDX_VISUAL_MODEL` so generated LaunchAgent
/// XML and systemd unit files stay valid.
pub fn validate_visual_model(model: &str) -> Result<(), &'static str> {
    if model.chars().any(char::is_control) {
        return Err("model name must not contain control characters");
    }
    Ok(())
}

/// Narrow contract for local multimodal visual embedding Interpreters (ADR 0007, ADR 0030).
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

#[derive(Deserialize)]
struct VisualEmbeddingResponse {
    data: Vec<VisualEmbeddingRow>,
}

#[derive(Deserialize)]
struct VisualEmbeddingRow {
    index: usize,
    embedding: Vec<f32>,
}

/// Cross-platform local loopback HTTP multimodal visual embedding Adapter (ADR 0030).
///
/// Speaks OpenAI-compatible `/v1/embeddings` (root URLs default to `/v1/embeddings`; non-root
/// paths are used verbatim), encoding bounded images as `data:image/jpeg;base64,...` or
/// `data:image/png;base64,...` data URLs without ever transmitting raw host paths.
pub struct HttpVisualEmbeddingInterpreter {
    endpoint: Endpoint,
    model: Option<String>,
    version: String,
}

impl HttpVisualEmbeddingInterpreter {
    pub fn new(url: &str, model: Option<&str>) -> Result<Self, InterpreterError> {
        let endpoint = Endpoint::new(url, "/v1/embeddings").map_err(|message| {
            InterpreterError::VisualEmbedding {
                message: format!("--visual-url: {message}"),
            }
        })?;
        let model = match model {
            Some(raw) => {
                validate_visual_model(raw).map_err(|message| {
                    InterpreterError::VisualEmbedding {
                        message: format!("--visual-model: {message}"),
                    }
                })?;
                let trimmed = raw.trim();
                (!trimmed.is_empty()).then(|| trimmed.to_owned())
            }
            None => None,
        };
        let version = match model.as_deref() {
            Some(m) => format!("v1:{m}"),
            None => "v1:default".to_string(),
        };
        Ok(Self {
            endpoint,
            model,
            version,
        })
    }

    /// Validates synthetic text and image embeddings against the server without opening any Catalog.
    pub fn probe(url: &str, model: Option<&str>) -> Result<(), InterpreterError> {
        Self::new(url, model)?
            .post_embeddings(
                vec![
                    Value::String("everyindex".to_string()),
                    json!({
                        "type": "image_url",
                        "image_url": { "url": PROBE_IMAGE_DATA_URL },
                    }),
                ],
                SINGLE_RESPONSE_LIMIT,
                PROBE_TIMEOUT,
            )
            .map(|_| ())
    }

    fn build_request_body(&self, inputs: Vec<Value>) -> Value {
        let mut obj = Map::new();
        if let Some(ref model) = self.model {
            obj.insert("model".to_string(), Value::String(model.clone()));
        }
        obj.insert("input".to_string(), Value::Array(inputs));
        Value::Object(obj)
    }

    fn post_embeddings(
        &self,
        inputs: Vec<Value>,
        response_limit: u64,
        timeout: Duration,
    ) -> Result<Vec<Vec<f32>>, InterpreterError> {
        let expected = inputs.len();
        let body = self.build_request_body(inputs);
        let rows = self
            .endpoint
            .post::<VisualEmbeddingResponse>(body, response_limit, timeout)
            .and_then(|resp| ordered(resp.data, expected, |row| row.index))
            .map_err(|err| InterpreterError::VisualEmbedding {
                message: format!("HTTP visual embeddings: {err}"),
            })?;
        rows.into_iter()
            .map(|row| l2_normalize_embedding(row.embedding, CLIPSTRAL_EMBEDDING_DIM))
            .collect()
    }

    fn embed_single_image(
        &self,
        path: &Path,
        timeout: Duration,
    ) -> Result<Vec<f32>, InterpreterError> {
        let max_encoded = max_single_image_encoded_bytes();
        let data_url = prepare_bounded_image_data_url(path, max_encoded)?;
        let item = json!({
            "type": "image_url",
            "image_url": { "url": data_url },
        });
        let mut vectors = self.post_embeddings(vec![item], SINGLE_RESPONSE_LIMIT, timeout)?;
        Ok(vectors.remove(0))
    }
}

impl VisualEmbeddingInterpreter for HttpVisualEmbeddingInterpreter {
    fn name(&self) -> &str {
        "http_visual"
    }

    fn version(&self) -> &str {
        &self.version
    }

    fn embed_text(&self, text: &str) -> Result<Vec<f32>, InterpreterError> {
        if text.trim().is_empty() {
            return Err(InterpreterError::VisualEmbedding {
                message: "embed_text requires non-empty text".to_string(),
            });
        }
        let mut vectors = self.post_embeddings(
            vec![Value::String(text.to_string())],
            SINGLE_RESPONSE_LIMIT,
            QUERY_TEXT_TIMEOUT,
        )?;
        Ok(vectors.remove(0))
    }

    fn embed_image(&self, path: &Path) -> Result<Vec<f32>, InterpreterError> {
        self.embed_single_image(path, SYNC_IMAGE_TIMEOUT)
    }

    fn embed_query_image(&self, path: &Path) -> Result<Vec<f32>, InterpreterError> {
        self.embed_single_image(path, QUERY_IMAGE_TIMEOUT)
    }

    fn embed_video_frames(&self, frame_paths: &[PathBuf]) -> Result<Vec<f32>, InterpreterError> {
        if frame_paths.is_empty() {
            return Err(InterpreterError::VisualEmbedding {
                message: "embed_video_frames requires at least one frame path".to_string(),
            });
        }
        let indices = select_frame_indices(frame_paths.len(), MAX_SEGMENT_SAMPLE_FRAMES);
        let mut inputs = Vec::with_capacity(indices.len());
        let mut remaining_encoded_bytes = MAX_VIDEO_BATCH_IMAGE_BYTES;
        for idx in indices {
            let max_for_frame = remaining_encoded_bytes.min(max_single_image_encoded_bytes());
            let data_url = prepare_bounded_image_data_url(&frame_paths[idx], max_for_frame)?;
            remaining_encoded_bytes = remaining_encoded_bytes.saturating_sub(data_url.len());
            inputs.push(json!({
                "type": "image_url",
                "image_url": { "url": data_url },
            }));
        }
        let frame_vectors =
            self.post_embeddings(inputs, BATCH_RESPONSE_LIMIT, SYNC_IMAGE_TIMEOUT)?;
        pool_embeddings(&frame_vectors, CLIPSTRAL_EMBEDDING_DIM)
    }
}

fn max_single_image_encoded_bytes() -> usize {
    "data:image/jpeg;base64,".len() + MAX_VISUAL_IMAGE_BYTES.div_ceil(3) * 4
}

fn select_frame_indices(total: usize, max_frames: usize) -> Vec<usize> {
    if total <= max_frames {
        return (0..total).collect();
    }
    if max_frames <= 1 {
        return vec![0];
    }
    (0..max_frames)
        .map(|i| i * (total - 1) / (max_frames - 1))
        .collect()
}

/// Validates complete PNG framing (`IHDR` length 13, at least one `IDAT`, terminating `IEND`)
/// and returns `(width, height)` when valid.
fn parse_valid_png_dimensions(data: &[u8]) -> Option<(u32, u32)> {
    const PNG_SIG: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
    if data.len() < 45 || &data[..8] != PNG_SIG {
        return None;
    }
    let ihdr_len = u32::from_be_bytes([data[8], data[9], data[10], data[11]]);
    if ihdr_len != 13 || &data[12..16] != b"IHDR" {
        return None;
    }
    let width = u32::from_be_bytes([data[16], data[17], data[18], data[19]]);
    let height = u32::from_be_bytes([data[20], data[21], data[22], data[23]]);
    if width == 0 || height == 0 {
        return None;
    }
    let mut pos = 8usize;
    let mut saw_idat = false;
    let mut saw_iend = false;
    while pos + 12 <= data.len() {
        let len =
            u32::from_be_bytes([data[pos], data[pos + 1], data[pos + 2], data[pos + 3]]) as usize;
        let chunk_type = &data[pos + 4..pos + 8];
        let next = pos.checked_add(12)?.checked_add(len)?;
        if next > data.len() {
            return None;
        }
        if chunk_type == b"IDAT" {
            saw_idat = true;
        } else if chunk_type == b"IEND" {
            if len != 0 || next != data.len() {
                return None;
            }
            saw_iend = true;
            break;
        }
        pos = next;
    }
    (saw_idat && saw_iend).then_some((width, height))
}

/// Inspects an APP1 EXIF payload and returns `true` when Orientation (`0x0112`) is present and
/// not `1` (requiring transcoding so pixels are upright for servers that ignore EXIF orientation).
fn exif_app1_needs_rotation(app1: &[u8]) -> bool {
    if app1.len() < 14 || &app1[..6] != b"Exif\0\0" {
        return false;
    }
    let tiff = &app1[6..];
    let little = match &tiff[..2] {
        b"II" => true,
        b"MM" => false,
        _ => return false,
    };
    let read_u16 = |off: usize| -> Option<u16> {
        let slice = tiff.get(off..off + 2)?;
        Some(if little {
            u16::from_le_bytes([slice[0], slice[1]])
        } else {
            u16::from_be_bytes([slice[0], slice[1]])
        })
    };
    let read_u32 = |off: usize| -> Option<u32> {
        let slice = tiff.get(off..off + 4)?;
        Some(if little {
            u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]])
        } else {
            u32::from_be_bytes([slice[0], slice[1], slice[2], slice[3]])
        })
    };
    if read_u16(2) != Some(42) {
        return false;
    }
    let Some(ifd0) = read_u32(4).map(|v| v as usize) else {
        return false;
    };
    let Some(count) = read_u16(ifd0).map(usize::from) else {
        return false;
    };
    for i in 0..count.min(128) {
        let entry = ifd0.saturating_add(2).saturating_add(i.saturating_mul(12));
        if read_u16(entry) == Some(0x0112) {
            // Tag 0x0112 (Orientation) is a SHORT (type 3) stored in the first 2 bytes of value.
            if let Some(orient) = read_u16(entry + 8) {
                return orient != 1;
            }
            return true;
        }
    }
    false
}

/// Validates a complete baseline/extended/progressive JPEG (`SOF0`..=`SOF2` before `SOS`, ending
/// with `EOI` `FF D9`, no non-identity EXIF orientation) and returns `(width, height)`.
fn parse_fast_path_jpeg_dimensions(data: &[u8]) -> Option<(u32, u32)> {
    if data.len() < 4 || data[0] != 0xFF || data[1] != 0xD8 {
        return None;
    }
    if data[data.len() - 2] != 0xFF || data[data.len() - 1] != 0xD9 {
        return None;
    }
    let mut i = 2usize;
    let mut dims = None;
    while i + 1 < data.len() {
        if data[i] != 0xFF {
            return None;
        }
        while i < data.len() && data[i] == 0xFF {
            i += 1;
        }
        if i >= data.len() {
            return None;
        }
        let marker = data[i];
        i += 1;

        if matches!(marker, 0xD8 | 0x01 | 0xD0..=0xD7) {
            continue;
        }
        if marker == 0xD9 {
            break;
        }
        if i + 2 > data.len() {
            return None;
        }
        let seg_len = u16::from_be_bytes([data[i], data[i + 1]]) as usize;
        if seg_len < 2 || i + seg_len > data.len() {
            return None;
        }
        let payload = &data[i + 2..i + seg_len];
        if marker == 0xE1 && exif_app1_needs_rotation(payload) {
            return None;
        }
        // Baseline (C0), Extended Sequential (C1), Progressive (C2) only.
        if matches!(marker, 0xC0..=0xC2) && seg_len >= 7 {
            let height = u16::from_be_bytes([data[i + 3], data[i + 4]]) as u32;
            let width = u16::from_be_bytes([data[i + 5], data[i + 6]]) as u32;
            if width == 0 || height == 0 {
                return None;
            }
            dims = Some((width, height));
        } else if matches!(
            marker,
            0xC3 | 0xC5..=0xC7 | 0xC9..=0xCF
        ) {
            // Lossless / differential / arithmetic SOF: transcode via ffmpeg/sips.
            return None;
        } else if marker == 0xDA {
            // Start Of Scan reached; stop header walk and rely on EOI checked above.
            return dims;
        }
        i += seg_len;
    }
    None
}

fn encode_bounded_data_url(
    mime: &str,
    bytes: &[u8],
    max_encoded_bytes: usize,
) -> Result<String, InterpreterError> {
    let prefix = format!("data:{mime};base64,");
    let encoded_len = prefix
        .len()
        .saturating_add(bytes.len().div_ceil(3).saturating_mul(4));
    if bytes.len() > MAX_VISUAL_IMAGE_BYTES || encoded_len > max_encoded_bytes {
        return Err(InterpreterError::VisualEmbedding {
            message: format!(
                "encoded image payload exceeds {max_encoded_bytes}-byte limit ({encoded_len} bytes)"
            ),
        });
    }
    Ok(format!("{prefix}{}", encode_base64(bytes)))
}

/// Encodes an image file into a bounded `data:image/jpeg;base64,...` or `data:image/png;base64,...`
/// URL (at most `MAX_KEYFRAME_MAX_DIM` px on the longest edge and within `max_encoded_bytes`).
///
/// Opens the file once with `O_NONBLOCK` on Unix and validates regular-file metadata on the open
/// descriptor to prevent FIFO hangs, avoids leaking host paths or subprocess stderr, uses a fast
/// pure-Rust path for already-bounded upright JPEG/PNG files, and falls back to
/// `render_bounded_image_jpeg` (`ffmpeg` / macOS `sips`) for oversized, rotated, or other formats.
fn prepare_bounded_image_data_url(
    path: &Path,
    max_encoded_bytes: usize,
) -> Result<String, InterpreterError> {
    let mut open_opts = OpenOptions::new();
    open_opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        open_opts.custom_flags(libc::O_NONBLOCK);
    }
    let file = open_opts
        .open(path)
        .map_err(|_| InterpreterError::VisualEmbedding {
            message: "failed to open image file".to_string(),
        })?;
    let meta = file
        .metadata()
        .map_err(|_| InterpreterError::VisualEmbedding {
            message: "failed to inspect image file".to_string(),
        })?;
    if !meta.is_file() {
        return Err(InterpreterError::VisualEmbedding {
            message: "image path is not a regular file".to_string(),
        });
    }
    if meta.len() == 0 {
        return Err(InterpreterError::VisualEmbedding {
            message: "image file is empty".to_string(),
        });
    }

    if meta.len() <= MAX_VISUAL_IMAGE_BYTES as u64 {
        let mut buf = Vec::with_capacity(meta.len() as usize);
        file.take(MAX_VISUAL_IMAGE_BYTES as u64 + 1)
            .read_to_end(&mut buf)
            .map_err(|_| InterpreterError::VisualEmbedding {
                message: "failed to read image file".to_string(),
            })?;
        if buf.len() <= MAX_VISUAL_IMAGE_BYTES {
            if let Some((w, h)) = parse_fast_path_jpeg_dimensions(&buf)
                && w <= MAX_KEYFRAME_MAX_DIM
                && h <= MAX_KEYFRAME_MAX_DIM
            {
                return encode_bounded_data_url("image/jpeg", &buf, max_encoded_bytes);
            }
            if let Some((w, h)) = parse_valid_png_dimensions(&buf)
                && w <= MAX_KEYFRAME_MAX_DIM
                && h <= MAX_KEYFRAME_MAX_DIM
            {
                return encode_bounded_data_url("image/png", &buf, max_encoded_bytes);
            }
        }
    } else {
        drop(file);
    }

    let rendered = render_bounded_image_jpeg(path, MAX_KEYFRAME_MAX_DIM).map_err(|_| {
        InterpreterError::VisualEmbedding {
            message: "failed to decode or downscale image into a bounded JPEG".to_string(),
        }
    })?;
    encode_bounded_data_url("image/jpeg", &rendered.bytes, max_encoded_bytes)
}

/// Mean-pools L2-normalized frame vectors in `f64` and returns a single L2-normalized vector.
fn pool_embeddings(
    vectors: &[Vec<f32>],
    expected_dim: usize,
) -> Result<Vec<f32>, InterpreterError> {
    if vectors.is_empty() {
        return Err(InterpreterError::VisualEmbedding {
            message: "cannot pool empty embedding list".to_string(),
        });
    }
    if vectors.len() == 1 {
        return l2_normalize_embedding(vectors[0].clone(), expected_dim);
    }
    let mut sum = vec![0.0f64; expected_dim];
    for vec in vectors {
        if vec.len() != expected_dim {
            return Err(InterpreterError::VisualEmbedding {
                message: format!(
                    "expected {expected_dim}-dimensional embedding, got {}",
                    vec.len()
                ),
            });
        }
        for (acc, &val) in sum.iter_mut().zip(vec.iter()) {
            if !val.is_finite() {
                return Err(InterpreterError::VisualEmbedding {
                    message: "embedding contains non-finite value (NaN or Inf)".to_string(),
                });
            }
            *acc += f64::from(val);
        }
    }
    let norm = sum.iter().map(|&v| v * v).sum::<f64>().sqrt();
    if !norm.is_finite() || norm <= f64::from(f32::MIN_POSITIVE) {
        return Err(InterpreterError::VisualEmbedding {
            message: "pooled video embedding has zero L2 norm".to_string(),
        });
    }
    let inv_norm = 1.0 / norm;
    Ok(sum.into_iter().map(|v| (v * inv_norm) as f32).collect())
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
        let d = f64::from(v);
        norm_sq += d * d;
    }

    let norm = norm_sq.sqrt();
    if !norm.is_finite() || norm <= f64::from(f32::MIN_POSITIVE) {
        return Err(InterpreterError::VisualEmbedding {
            message: "embedding has zero L2 norm".to_string(),
        });
    }

    let inv_norm = 1.0 / norm;
    for v in &mut vec {
        *v = (f64::from(*v) * inv_norm) as f32;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn http_visual_rejects_non_loopback_and_control_chars_and_sets_distinct_identity() {
        assert!(HttpVisualEmbeddingInterpreter::new("http://192.0.2.1:8080", None).is_err());
        assert!(
            HttpVisualEmbeddingInterpreter::new("http://user:pass@127.0.0.1:8080", None).is_err()
        );
        assert!(
            HttpVisualEmbeddingInterpreter::new("http://127.0.0.1:8082/\u{0085}", None).is_err()
        );
        assert!(
            HttpVisualEmbeddingInterpreter::new("http://127.0.0.1:8082", Some("bad\nmodel"))
                .is_err()
        );
        let default_model =
            HttpVisualEmbeddingInterpreter::new("http://127.0.0.1:8082", None).unwrap();
        assert_eq!(default_model.name(), "http_visual");
        assert_eq!(default_model.version(), "v1:default");

        let named_model = HttpVisualEmbeddingInterpreter::new(
            "http://127.0.0.1:8082/custom/embed",
            Some("  siglip2-1024  "),
        )
        .unwrap();
        assert_eq!(named_model.name(), "http_visual");
        assert_eq!(named_model.version(), "v1:siglip2-1024");
    }

    #[test]
    fn pool_and_normalize_handle_large_small_and_antipodal_vectors() {
        let a = vec![1.0, 0.0, 0.0];
        let b = vec![0.0, 1.0, 0.0];
        let pooled = pool_embeddings(&[a, b], 3).unwrap();
        let expected = std::f32::consts::FRAC_1_SQRT_2;
        assert!((pooled[0] - expected).abs() < 1e-6);
        assert!((pooled[1] - expected).abs() < 1e-6);
        assert!(pooled[2].abs() < 1e-6);

        // Large finite values must not lose precision through premature f32 inv_norm cast.
        let big = l2_normalize_embedding(vec![3.0e38f32, 0.0], 2).unwrap();
        assert!((big[0] - 1.0).abs() < 1e-6);

        // Small non-zero values above f32::MIN_POSITIVE normalize cleanly.
        let small = l2_normalize_embedding(vec![1e-10f32, 0.0], 2).unwrap();
        assert!((small[0] - 1.0).abs() < 1e-6);

        // Antipodal vectors cancel to zero norm and must be rejected.
        assert!(pool_embeddings(&[vec![1.0, 0.0], vec![-1.0, 0.0]], 2).is_err());
    }

    #[test]
    fn png_and_jpeg_fast_path_validators_reject_truncated_and_rotated_inputs() {
        // Complete 1x1 PNG.
        let valid_png: &[u8] = &[
            0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, b'I', b'H',
            b'D', b'R', 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00,
            0x00, 0x90, 0x77, 0x53, 0xDE, 0x00, 0x00, 0x00, 0x0C, b'I', b'D', b'A', b'T', 0x08,
            0xD7, 0x63, 0xF8, 0xCF, 0xC0, 0x00, 0x00, 0x03, 0x01, 0x01, 0x00, 0x18, 0xDD, 0x8D,
            0xB0, 0x00, 0x00, 0x00, 0x00, b'I', b'E', b'N', b'D', 0xAE, 0x42, 0x60, 0x82,
        ];
        assert_eq!(parse_valid_png_dimensions(valid_png), Some((1, 1)));
        // Truncated PNG (missing IEND) must fail fast-path validation.
        assert_eq!(parse_valid_png_dimensions(&valid_png[..33]), None);
        assert_eq!(parse_valid_png_dimensions(b"not a png"), None);

        // Minimal baseline JPEG with SOI, SOF0 (4x6), SOS, EOI.
        let valid_jpeg: &[u8] = &[
            0xFF, 0xD8, 0xFF, 0xC0, 0x00, 0x0B, 0x08, 0x00, 0x06, 0x00, 0x04, 0x01, 0x01, 0x11,
            0x00, 0xFF, 0xDA, 0x00, 0x08, 0x01, 0x01, 0x00, 0x00, 0x3F, 0x00, 0x00, 0xFF, 0xD9,
        ];
        assert_eq!(parse_fast_path_jpeg_dimensions(valid_jpeg), Some((4, 6)));
        // Missing EOI fails fast-path.
        assert_eq!(
            parse_fast_path_jpeg_dimensions(&valid_jpeg[..valid_jpeg.len() - 2]),
            None
        );

        // EXIF Orientation = 6 (90° CW) must force fallback transcoding.
        let mut exif_rot6 = b"Exif\0\0II\x2A\x00\x08\x00\x00\x00\x01\x00".to_vec();
        exif_rot6.extend_from_slice(&[
            0x12, 0x01, 0x03, 0x00, 0x01, 0x00, 0x00, 0x00, 0x06, 0x00, 0x00, 0x00,
        ]);
        assert!(exif_app1_needs_rotation(&exif_rot6));
        exif_rot6[24] = 1;
        assert!(!exif_app1_needs_rotation(&exif_rot6));

        // Even frame subsampling preserves endpoints.
        assert_eq!(select_frame_indices(4, 16), vec![0, 1, 2, 3]);
        let sampled = select_frame_indices(31, 16);
        assert_eq!(sampled.len(), 16);
        assert_eq!(sampled[0], 0);
        assert_eq!(*sampled.last().unwrap(), 30);
    }
}
