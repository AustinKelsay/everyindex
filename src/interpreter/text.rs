//! Plain-text **Interpreter**: reads text-like Items as bounded lossy UTF-8.

use crate::interpreter::InterpreterError;
use std::io::Read;
use std::path::Path;

/// Default maximum bytes extracted from a single plain-text or PDF Item (8 MiB).
/// Override via `EIDX_MAX_TEXT_BYTES`.
pub const DEFAULT_MAX_EXTRACTED_TEXT_BYTES: usize = 8 * 1024 * 1024;

pub(crate) fn max_extracted_text_bytes() -> usize {
    std::env::var("EIDX_MAX_TEXT_BYTES")
        .ok()
        .and_then(|v| v.trim().parse::<usize>().ok())
        .filter(|&n| n > 0)
        .unwrap_or(DEFAULT_MAX_EXTRACTED_TEXT_BYTES)
}

/// Decodes up to `max_bytes` bytes of UTF-8 text without allocating beyond the cap or
/// producing a spurious trailing `U+FFFD` when a valid multi-byte UTF-8 character straddles
/// the byte boundary.
pub(crate) fn decode_utf8_prefix_lossy(bytes: &[u8], max_bytes: usize) -> String {
    if bytes.is_empty() || max_bytes == 0 {
        return String::new();
    }
    let truncated = bytes.len() > max_bytes;
    let mut slice = &bytes[..bytes.len().min(max_bytes)];

    if truncated {
        // Trim any incomplete trailing multi-byte UTF-8 sequence split by the byte cap so
        // valid UTF-8 never acquires a synthetic trailing U+FFFD replacement character.
        let mut back = 0usize;
        while back < 3 && back < slice.len() {
            let b = slice[slice.len() - 1 - back];
            if (b & 0b1100_0000) == 0b1000_0000 {
                back += 1;
            } else {
                let expected_len = if b < 0x80 {
                    1
                } else if (b & 0b1110_0000) == 0b1100_0000 {
                    2
                } else if (b & 0b1111_0000) == 0b1110_0000 {
                    3
                } else if (b & 0b1111_1000) == 0b1111_0000 {
                    4
                } else {
                    1
                };
                let present_len = back + 1;
                if present_len < expected_len {
                    slice = &slice[..slice.len() - present_len];
                }
                break;
            }
        }
    }

    let text = String::from_utf8_lossy(slice).into_owned();
    truncate_utf8_to_max_bytes(text, max_bytes)
}

/// Truncates a UTF-8 string to at most `max_bytes` bytes on a clean character boundary.
pub(crate) fn truncate_utf8_to_max_bytes(mut text: String, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text;
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text.truncate(end);
    text
}

pub struct PlainTextInterpreter;

impl PlainTextInterpreter {
    pub fn new() -> Self {
        Self
    }

    pub fn name(&self) -> &str {
        "plain_text"
    }

    pub fn version(&self) -> &str {
        "1.0"
    }

    pub fn extract_text(&self, path: &Path) -> Result<String, InterpreterError> {
        let max_bytes = max_extracted_text_bytes();
        let file = std::fs::File::open(path)?;
        let mut bytes = Vec::new();
        // Read 1 extra byte beyond `max_bytes` so we can distinguish an exact-length file
        // from a truncated multi-byte UTF-8 sequence without allocating unbounded memory.
        file.take((max_bytes as u64).saturating_add(1))
            .read_to_end(&mut bytes)?;
        Ok(decode_utf8_prefix_lossy(&bytes, max_bytes))
    }
}

impl Default for PlainTextInterpreter {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncate_utf8_to_max_bytes_preserves_char_boundaries() {
        // Multi-byte UTF-8 ("é" is 2 bytes, "🚀" is 4 bytes).
        let input = "abé🚀z".to_string();
        assert_eq!(truncate_utf8_to_max_bytes(input.clone(), 100), "abé🚀z");
        assert_eq!(truncate_utf8_to_max_bytes(input.clone(), 3), "ab");
        assert_eq!(truncate_utf8_to_max_bytes(input.clone(), 4), "abé");
        assert_eq!(truncate_utf8_to_max_bytes(input.clone(), 6), "abé");
        assert_eq!(truncate_utf8_to_max_bytes(input, 8), "abé🚀");
    }

    #[test]
    fn decode_utf8_prefix_lossy_avoids_spurious_replacement_at_split_boundary() {
        // "ab" (2 bytes) + "é" (2 bytes) + "🚀" (4 bytes) + "z" (1 byte) = 9 bytes
        let raw = "abé🚀z".as_bytes();
        // Splitting inside "🚀" at byte 7 (3 of 4 bytes) must drop the partial sequence cleanly
        // rather than emitting a trailing U+FFFD.
        assert_eq!(decode_utf8_prefix_lossy(raw, 7), "abé");
        assert_eq!(decode_utf8_prefix_lossy(raw, 6), "abé");
        assert_eq!(decode_utf8_prefix_lossy(raw, 5), "abé");
        assert_eq!(decode_utf8_prefix_lossy(raw, 8), "abé🚀");
        assert_eq!(decode_utf8_prefix_lossy(raw, 9), "abé🚀z");
        assert_eq!(decode_utf8_prefix_lossy(raw, 3), "ab");
        assert_eq!(decode_utf8_prefix_lossy(raw, 0), "");
    }
}
