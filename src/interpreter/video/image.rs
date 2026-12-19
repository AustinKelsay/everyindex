//! Bounded JPEG stills: video keyframes for `peek` and size-capped images for Decision
//! models, plus the JPEG dimension parser and base64 encoder they share.

use crate::interpreter::InterpreterError;
#[cfg(target_os = "macos")]
use crate::subprocess::MEDIA_PROBE_TIMEOUT;
use crate::subprocess::{
    MEDIA_EXTRACT_TIMEOUT, run_command_with_timeout, run_command_with_timeout_and_stdout_cap,
};
use std::path::{Path, PathBuf};
use std::process::Command;

/// Default maximum width/height in pixels for bounded keyframe previews returned by `peek`.
pub const DEFAULT_KEYFRAME_MAX_DIM: u32 = 512;

/// Hard upper bound on keyframe dimensions returned by `peek` to protect Agent context windows.
pub const MAX_KEYFRAME_MAX_DIM: u32 = 1024;

/// Default maximum width/height in pixels for bounded JPEG images sent to Decision models (Clef).
pub const DEFAULT_DECISION_IMAGE_MAX_DIM: u32 = MAX_KEYFRAME_MAX_DIM;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractedKeyframe {
    pub timestamp_ms: i64,
    pub mime_type: String,
    pub width: u32,
    pub height: u32,
    pub bytes: Vec<u8>,
}

/// Extracts a single bounded JPEG keyframe at `timestamp_ms` directly over stdout (no temp files).
pub fn extract_keyframe_jpeg(
    path: &Path,
    timestamp_ms: i64,
    max_dim: u32,
) -> Result<ExtractedKeyframe, InterpreterError> {
    let clamped_dim = max_dim.clamp(32, MAX_KEYFRAME_MAX_DIM);
    let ts_ms = timestamp_ms.max(0);
    let ts_sec = (ts_ms as f64) / 1000.0;
    let vf = format!(
        "scale='min({clamped_dim},iw)':'min({clamped_dim},ih)':force_original_aspect_ratio=decrease"
    );

    let mut cmd = Command::new("ffmpeg");
    cmd.args(["-v", "error", "-ss", &format!("{ts_sec:.3}"), "-i"])
        .arg(path)
        .args([
            "-vf",
            &vf,
            "-frames:v",
            "1",
            "-q:v",
            "4",
            "-f",
            "image2pipe",
            "-vcodec",
            "mjpeg",
            "pipe:1",
        ]);
    let output = run_command_with_timeout(&mut cmd, MEDIA_EXTRACT_TIMEOUT).map_err(|err| {
        InterpreterError::VideoProcessing {
            path: path.display().to_string(),
            message: format!(
                "failed to invoke ffmpeg for keyframe extraction: {}",
                err.with_missing_hint("install FFmpeg with `brew install ffmpeg`")
            ),
        }
    })?;

    if !output.status.success() || output.stdout.is_empty() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(InterpreterError::VideoProcessing {
            path: path.display().to_string(),
            message: if stderr.is_empty() {
                format!(
                    "ffmpeg keyframe extraction produced no data (status {})",
                    output.status
                )
            } else {
                stderr
            },
        });
    }

    let (width, height) =
        parse_jpeg_dimensions(&output.stdout).ok_or_else(|| InterpreterError::VideoProcessing {
            path: path.display().to_string(),
            message: "failed to parse JPEG dimensions from extracted keyframe".to_string(),
        })?;

    Ok(ExtractedKeyframe {
        timestamp_ms: ts_ms,
        mime_type: "image/jpeg".to_string(),
        width,
        height,
        bytes: output.stdout,
    })
}

/// Renders a still image as a bounded JPEG, downscaling oversized Retina captures
/// while preserving aspect ratio and never upscaling.
///
/// Uses `ffmpeg` over stdout (zero temp files) for standard formats, and macOS `sips`
/// (in an auto-cleaned `TempDir`) for Apple `.heic`/`.heif` or formats `ffmpeg` cannot decode.
pub fn render_bounded_image_jpeg(
    path: &Path,
    max_dim: u32,
) -> Result<ExtractedKeyframe, InterpreterError> {
    let clamped_dim = max_dim.clamp(32, MAX_KEYFRAME_MAX_DIM);

    #[cfg(target_os = "macos")]
    {
        let is_apple_heif = path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|ext| {
                ext.eq_ignore_ascii_case("heic") || ext.eq_ignore_ascii_case("heif")
            });
        if is_apple_heif {
            return render_bounded_image_jpeg_via_sips(path, clamped_dim);
        }
    }

    match render_bounded_image_jpeg_via_ffmpeg(path, clamped_dim) {
        Ok(frame) => Ok(frame),
        Err(ffmpeg_err) => {
            #[cfg(target_os = "macos")]
            {
                if let Ok(frame) = render_bounded_image_jpeg_via_sips(path, clamped_dim) {
                    return Ok(frame);
                }
            }
            Err(ffmpeg_err)
        }
    }
}

/// Prevents relative paths starting with `-` or containing `:` from being parsed as CLI flags
/// or protocol prefixes by `ffmpeg -i` or `sips`.
fn safe_media_input_path(path: &Path) -> PathBuf {
    if path.is_absolute() {
        return path.to_path_buf();
    }
    if let Ok(canon) = std::fs::canonicalize(path) {
        return canon;
    }
    Path::new(".").join(path)
}

fn render_bounded_image_jpeg_via_ffmpeg(
    path: &Path,
    clamped_dim: u32,
) -> Result<ExtractedKeyframe, InterpreterError> {
    const MAX_RENDERED_JPEG_BYTES: usize = 4 * 1024 * 1024;
    let safe_path = safe_media_input_path(path);
    let vf = format!(
        "scale='min({clamped_dim},iw)':'min({clamped_dim},ih)':force_original_aspect_ratio=decrease"
    );

    let mut cmd = Command::new("ffmpeg");
    cmd.args(["-v", "error", "-i"]).arg(&safe_path).args([
        "-vf",
        &vf,
        "-frames:v",
        "1",
        "-q:v",
        "4",
        "-f",
        "image2pipe",
        "-vcodec",
        "mjpeg",
        "pipe:1",
    ]);
    let output = run_command_with_timeout_and_stdout_cap(
        &mut cmd,
        MEDIA_EXTRACT_TIMEOUT,
        MAX_RENDERED_JPEG_BYTES + 1,
    )
    .map_err(|err| InterpreterError::VideoProcessing {
        path: path.display().to_string(),
        message: format!(
            "failed to invoke ffmpeg for bounded image rendering: {}",
            err.with_missing_hint("install FFmpeg with `brew install ffmpeg`")
        ),
    })?;

    if output.stdout.len() > MAX_RENDERED_JPEG_BYTES {
        return Err(InterpreterError::VideoProcessing {
            path: path.display().to_string(),
            message: format!("rendered JPEG image exceeds {MAX_RENDERED_JPEG_BYTES}-byte limit"),
        });
    }

    if !output.status.success() || output.stdout.is_empty() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(InterpreterError::VideoProcessing {
            path: path.display().to_string(),
            message: if stderr.is_empty() {
                format!(
                    "ffmpeg bounded image rendering produced no data (status {})",
                    output.status
                )
            } else {
                stderr
            },
        });
    }

    let (width, height) =
        parse_jpeg_dimensions(&output.stdout).ok_or_else(|| InterpreterError::VideoProcessing {
            path: path.display().to_string(),
            message: "failed to parse JPEG dimensions from rendered image".to_string(),
        })?;

    Ok(ExtractedKeyframe {
        timestamp_ms: 0,
        mime_type: "image/jpeg".to_string(),
        width,
        height,
        bytes: output.stdout,
    })
}

#[cfg(target_os = "macos")]
fn render_bounded_image_jpeg_via_sips(
    path: &Path,
    clamped_dim: u32,
) -> Result<ExtractedKeyframe, InterpreterError> {
    let temp_dir = tempfile::Builder::new()
        .prefix("eidx-sips-img-")
        .tempdir()?;
    let out_path = temp_dir.path().join("bounded.jpg");

    let safe_path = safe_media_input_path(path);
    // Probe native dimensions first so we never upscale images smaller than clamped_dim.
    let mut probe_cmd = Command::new("sips");
    probe_cmd
        .args(["-g", "pixelWidth", "-g", "pixelHeight"])
        .arg(&safe_path);
    let should_downscale = run_command_with_timeout(&mut probe_cmd, MEDIA_PROBE_TIMEOUT)
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| {
            let stdout = String::from_utf8_lossy(&o.stdout);
            let mut max_side = 0u32;
            for line in stdout.lines() {
                if let Some(val) = line
                    .split_once(':')
                    .filter(|(k, _)| k.contains("pixelWidth") || k.contains("pixelHeight"))
                    .and_then(|(_, v)| v.trim().parse::<u32>().ok())
                {
                    max_side = max_side.max(val);
                }
            }
            (max_side > 0).then_some(max_side > clamped_dim)
        })
        .unwrap_or(true);

    let mut cmd = Command::new("sips");
    cmd.args(["-s", "format", "jpeg", "-s", "formatOptions", "85"]);
    if should_downscale {
        cmd.args(["-Z", &clamped_dim.to_string()]);
    }
    cmd.arg(&safe_path).arg("--out").arg(&out_path);

    let output = run_command_with_timeout(&mut cmd, MEDIA_EXTRACT_TIMEOUT).map_err(|err| {
        InterpreterError::VideoProcessing {
            path: path.display().to_string(),
            message: format!("failed to invoke sips for bounded image rendering: {err}"),
        }
    })?;

    if !output.status.success() || !out_path.is_file() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(InterpreterError::VideoProcessing {
            path: path.display().to_string(),
            message: if stderr.is_empty() {
                format!("sips image rendering exited with {}", output.status)
            } else {
                stderr
            },
        });
    }

    let bytes = std::fs::read(&out_path)?;
    let (width, height) =
        parse_jpeg_dimensions(&bytes).ok_or_else(|| InterpreterError::VideoProcessing {
            path: path.display().to_string(),
            message: "failed to parse JPEG dimensions from sips output".to_string(),
        })?;

    Ok(ExtractedKeyframe {
        timestamp_ms: 0,
        mime_type: "image/jpeg".to_string(),
        width,
        height,
        bytes,
    })
}

/// Parses `(width, height)` from a JPEG byte stream by locating its SOF marker.
pub(crate) fn parse_jpeg_dimensions(data: &[u8]) -> Option<(u32, u32)> {
    if data.len() < 4 || data[0] != 0xFF || data[1] != 0xD8 {
        return None;
    }
    let mut i = 2usize;
    while i + 1 < data.len() {
        if data[i] != 0xFF {
            i += 1;
            continue;
        }
        while i < data.len() && data[i] == 0xFF {
            i += 1;
        }
        if i >= data.len() {
            break;
        }
        let marker = data[i];
        i += 1;

        // Standalone markers with no payload length.
        if matches!(marker, 0xD8 | 0xD9 | 0x01 | 0xD0..=0xD7) {
            continue;
        }
        if i + 2 > data.len() {
            break;
        }
        let seg_len = u16::from_be_bytes([data[i], data[i + 1]]) as usize;
        if seg_len < 2 || i + seg_len > data.len() {
            break;
        }

        // Start Of Frame markers (baseline, extended, progressive, etc., excluding DHT/DAC/JPG).
        if matches!(
            marker,
            0xC0 | 0xC1
                | 0xC2
                | 0xC3
                | 0xC5
                | 0xC6
                | 0xC7
                | 0xC9
                | 0xCA
                | 0xCB
                | 0xCD
                | 0xCE
                | 0xCF
        ) && seg_len >= 7
        {
            let height = u16::from_be_bytes([data[i + 3], data[i + 4]]) as u32;
            let width = u16::from_be_bytes([data[i + 5], data[i + 6]]) as u32;
            return Some((width, height));
        }

        i += seg_len;
    }
    None
}

/// Standard RFC 4648 base64 encoder with `=` padding.
pub fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    let mut i = 0;
    while i < input.len() {
        let b0 = input[i] as u32;
        let b1 = if i + 1 < input.len() {
            input[i + 1] as u32
        } else {
            0
        };
        let b2 = if i + 2 < input.len() {
            input[i + 2] as u32
        } else {
            0
        };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
        if i + 1 < input.len() {
            out.push(TABLE[((triple >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if i + 2 < input.len() {
            out.push(TABLE[(triple & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        i += 3;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn render_bounded_image_jpeg_downscales_oversized_and_preserves_small() {
        let dir = TempDir::new().unwrap();
        let big_png = dir.path().join("retina.png");
        let small_png = dir.path().join("icon.png");

        let status_big = Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=c=navy:s=2048x1536",
                "-frames:v",
                "1",
            ])
            .arg(&big_png)
            .status()
            .expect("ffmpeg must be installed");
        assert!(status_big.success());

        let status_small = Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=c=green:s=160x120",
                "-frames:v",
                "1",
            ])
            .arg(&small_png)
            .status()
            .expect("ffmpeg must be installed");
        assert!(status_small.success());

        let downscaled = render_bounded_image_jpeg(&big_png, DEFAULT_DECISION_IMAGE_MAX_DIM)
            .expect("downscale big png");
        assert_eq!(downscaled.mime_type, "image/jpeg");
        assert_eq!(downscaled.width, 1024);
        assert_eq!(downscaled.height, 768);
        assert!(!downscaled.bytes.is_empty());

        let preserved = render_bounded_image_jpeg(&small_png, DEFAULT_DECISION_IMAGE_MAX_DIM)
            .expect("preserve small png");
        assert_eq!(preserved.mime_type, "image/jpeg");
        assert_eq!(preserved.width, 160);
        assert_eq!(preserved.height, 120);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn render_bounded_image_jpeg_transcodes_heic_via_sips_without_upscaling() {
        let dir = TempDir::new().unwrap();
        let big_png = dir.path().join("big.png");
        let big_heic = dir.path().join("big.HEIC");
        let small_png = dir.path().join("small.png");
        let small_heic = dir.path().join("small.heic");

        assert!(
            Command::new("ffmpeg")
                .args([
                    "-v",
                    "error",
                    "-f",
                    "lavfi",
                    "-i",
                    "color=c=teal:s=1600x1200",
                    "-frames:v",
                    "1"
                ])
                .arg(&big_png)
                .status()
                .unwrap()
                .success()
        );
        assert!(
            Command::new("sips")
                .args(["-s", "format", "heic"])
                .arg(&big_png)
                .args(["--out"])
                .arg(&big_heic)
                .status()
                .unwrap()
                .success()
        );

        assert!(
            Command::new("ffmpeg")
                .args([
                    "-v",
                    "error",
                    "-f",
                    "lavfi",
                    "-i",
                    "color=c=gold:s=200x150",
                    "-frames:v",
                    "1"
                ])
                .arg(&small_png)
                .status()
                .unwrap()
                .success()
        );
        assert!(
            Command::new("sips")
                .args(["-s", "format", "heic"])
                .arg(&small_png)
                .args(["--out"])
                .arg(&small_heic)
                .status()
                .unwrap()
                .success()
        );

        let downscaled = render_bounded_image_jpeg(&big_heic, DEFAULT_DECISION_IMAGE_MAX_DIM)
            .expect("transcode and downscale HEIC");
        assert_eq!(downscaled.mime_type, "image/jpeg");
        assert_eq!(downscaled.width, 1024);
        assert_eq!(downscaled.height, 768);

        let preserved = render_bounded_image_jpeg(&small_heic, DEFAULT_DECISION_IMAGE_MAX_DIM)
            .expect("transcode small HEIC without upscaling");
        assert_eq!(preserved.mime_type, "image/jpeg");
        assert_eq!(preserved.width, 200);
        assert_eq!(preserved.height, 150);
    }
}
