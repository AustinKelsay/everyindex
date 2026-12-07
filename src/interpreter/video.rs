//! Video Segment slicing via ffprobe/ffmpeg within Clipstral's <=60s window.

use crate::interpreter::InterpreterError;
use crate::subprocess::{MEDIA_EXTRACT_TIMEOUT, MEDIA_PROBE_TIMEOUT, run_command_with_timeout};
use serde::Deserialize;
use std::path::{Path, PathBuf};
use std::process::Command;
use tempfile::TempDir;

/// Default bounded Segment window (15 seconds).
pub const DEFAULT_VIDEO_SEGMENT_WINDOW_MS: i64 = 15_000;

/// Maximum bounded Segment window matching Clipstral's ~1-minute training envelope.
pub const MAX_VIDEO_SEGMENT_WINDOW_MS: i64 = 60_000;

/// Minimum sensible Segment window (1 second).
pub const MIN_VIDEO_SEGMENT_WINDOW_MS: i64 = 1_000;

/// Maximum evenly spaced frames sampled per Segment for Clipstral video embedding.
pub const MAX_SEGMENT_SAMPLE_FRAMES: usize = 16;

/// Temporary directory holding sampled video Segment frames; cleans up automatically on Drop (ADR 0002).
pub struct SampledFrames {
    _temp_dir: TempDir,
    pub frame_paths: Vec<PathBuf>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VideoSegmentSpec {
    pub segment_index: usize,
    pub start_ms: i64,
    pub end_ms: i64,
}

/// Clamps a requested Segment window into the valid Clipstral envelope `[1s, 60s]`.
pub fn clamp_segment_window_ms(window_ms: i64) -> i64 {
    window_ms.clamp(MIN_VIDEO_SEGMENT_WINDOW_MS, MAX_VIDEO_SEGMENT_WINDOW_MS)
}

/// Computes bounded, non-overlapping Segment coordinates for a video of `duration_ms`.
pub fn plan_segments(duration_ms: i64, window_ms: i64) -> Vec<VideoSegmentSpec> {
    let duration_ms = duration_ms.max(0);
    if duration_ms == 0 {
        return Vec::new();
    }
    let window_ms = clamp_segment_window_ms(window_ms);
    let mut segments = Vec::new();
    let mut start_ms = 0i64;
    let mut segment_index = 0usize;

    while start_ms < duration_ms {
        let end_ms = (start_ms + window_ms).min(duration_ms);
        segments.push(VideoSegmentSpec {
            segment_index,
            start_ms,
            end_ms,
        });
        start_ms = end_ms;
        segment_index += 1;
    }

    segments
}

/// Combined media container metadata returned by a single `ffprobe` JSON invocation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MediaProbe {
    pub duration_ms: i64,
    /// Active video-stream time range `[start_ms, end_ms]` relative to container start when
    /// reported by `ffprobe` (via `stream.duration` or container tags such as Matroska `DURATION`).
    /// Accounts for non-zero stream start offsets and audio streams outlasting the video track.
    pub video_window_ms: Option<(i64, i64)>,
    pub has_video: bool,
    pub has_audio: bool,
}

#[derive(Debug, Deserialize)]
struct FfprobeJsonOutput {
    #[serde(default)]
    format: Option<FfprobeFormat>,
    #[serde(default)]
    streams: Vec<FfprobeStream>,
}

#[derive(Debug, Deserialize)]
struct FfprobeFormat {
    #[serde(default)]
    start_time: Option<String>,
    #[serde(default)]
    duration: Option<String>,
}

#[derive(Debug, Deserialize)]
struct FfprobeStream {
    #[serde(default)]
    codec_type: Option<String>,
    #[serde(default)]
    start_time: Option<String>,
    #[serde(default)]
    duration: Option<String>,
    #[serde(default)]
    tags: Option<std::collections::HashMap<String, String>>,
}

fn parse_valid_duration_secs(raw: &str) -> Option<f64> {
    raw.trim()
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite() && *v >= 0.0)
}

fn parse_finite_secs(raw: &str) -> Option<f64> {
    raw.trim().parse::<f64>().ok().filter(|v| v.is_finite())
}

/// Parses either a numeric duration in seconds or an `HH:MM:SS[.frac]` timestamp tag
/// (as emitted by Matroska/WebM `tags.DURATION`).
fn parse_duration_or_hms_secs(raw: &str) -> Option<f64> {
    if let Some(secs) = parse_valid_duration_secs(raw) {
        return Some(secs);
    }
    let parts: Vec<&str> = raw.trim().split(':').collect();
    if parts.len() != 3 {
        return None;
    }
    let hours: f64 = parts[0].trim().parse().ok()?;
    let mins: f64 = parts[1].trim().parse().ok()?;
    let secs: f64 = parts[2].trim().parse().ok()?;
    if !hours.is_finite()
        || !mins.is_finite()
        || !secs.is_finite()
        || hours < 0.0
        || !(0.0..60.0).contains(&mins)
        || !(0.0..60.0).contains(&secs)
    {
        return None;
    }
    let total = hours * 3600.0 + mins * 60.0 + secs;
    (total.is_finite() && total >= 0.0).then_some(total)
}

enum StreamDurationKind {
    /// Explicit `stream.duration` length in seconds (`end = rel_start + length`).
    LengthSecs(f64),
    /// Container metadata `tags.DURATION` (FFmpeg's Matroska muxer records the stream's end
    /// timestamp rather than `end - start`).
    TagEndSecs(f64),
}

fn tags_indicate_mkvtoolnix(tags: &std::collections::HashMap<String, String>) -> bool {
    tags.iter().any(|(k, v)| {
        let is_writer_key = k.eq_ignore_ascii_case("_statistics_writing_app")
            || k.get(..24)
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case("_statistics_writing_app-"));
        if !is_writer_key {
            return false;
        }
        let lower = v.to_ascii_lowercase();
        lower.contains("mkvmerge") || lower.contains("mkvtoolnix")
    })
}

fn stream_duration_kind(stream: &FfprobeStream) -> Option<StreamDurationKind> {
    if let Some(dur) = stream
        .duration
        .as_deref()
        .and_then(parse_valid_duration_secs)
    {
        return Some(StreamDurationKind::LengthSecs(dur));
    }
    let tags = stream.tags.as_ref()?;
    let wrap = |secs: f64| {
        if tags_indicate_mkvtoolnix(tags) {
            StreamDurationKind::LengthSecs(secs)
        } else {
            StreamDurationKind::TagEndSecs(secs)
        }
    };
    // Prefer exact case-insensitive `DURATION` tag, then language-qualified `DURATION-*` tags.
    // Use boundary-safe `.get(..9)` so non-ASCII metadata keys can never panic on UTF-8 slicing.
    for (k, v) in tags {
        if k.eq_ignore_ascii_case("duration")
            && let Some(secs) = parse_duration_or_hms_secs(v)
        {
            return Some(wrap(secs));
        }
    }
    for (k, v) in tags {
        if k.get(..9)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("duration-"))
            && k.len() > 9
            && let Some(secs) = parse_duration_or_hms_secs(v)
        {
            return Some(wrap(secs));
        }
    }
    None
}

fn stream_relative_window_secs(
    stream: &FfprobeStream,
    format_start_secs: f64,
) -> Option<(f64, f64)> {
    let kind = stream_duration_kind(stream)?;
    let start = stream
        .start_time
        .as_deref()
        .and_then(parse_finite_secs)
        .unwrap_or(format_start_secs);
    let rel_start = (start - format_start_secs).max(0.0);
    let rel_end = match kind {
        StreamDurationKind::LengthSecs(dur) => rel_start + dur,
        StreamDurationKind::TagEndSecs(tag_secs) => {
            let shifted = tag_secs - format_start_secs;
            if shifted > rel_start {
                shifted
            } else {
                rel_start + tag_secs
            }
        }
    };
    (rel_end.is_finite() && rel_end >= rel_start).then_some((rel_start, rel_end))
}

fn parse_ffprobe_media_json(bytes: &[u8], path: &Path) -> Result<MediaProbe, InterpreterError> {
    let parsed: FfprobeJsonOutput =
        serde_json::from_slice(bytes).map_err(|err| InterpreterError::VideoProcessing {
            path: path.display().to_string(),
            message: format!("failed to parse ffprobe JSON output: {err}"),
        })?;

    let has_video = parsed
        .streams
        .iter()
        .any(|s| s.codec_type.as_deref() == Some("video"));
    let has_audio = parsed
        .streams
        .iter()
        .any(|s| s.codec_type.as_deref() == Some("audio"));

    let format_start_secs = parsed
        .format
        .as_ref()
        .and_then(|f| f.start_time.as_deref())
        .and_then(parse_finite_secs)
        .unwrap_or(0.0);

    // Compute the union [min_start, max_end] across all video streams only if every video
    // stream reports a valid duration (so an unmeasured secondary video stream is never clipped).
    let mut video_window_secs: Option<(f64, f64)> = None;
    let mut all_video_streams_measured = has_video;
    for stream in parsed
        .streams
        .iter()
        .filter(|s| s.codec_type.as_deref() == Some("video"))
    {
        if let Some((s_start, s_end)) = stream_relative_window_secs(stream, format_start_secs) {
            video_window_secs = Some(match video_window_secs {
                Some((acc_start, acc_end)) => (acc_start.min(s_start), acc_end.max(s_end)),
                None => (s_start, s_end),
            });
        } else {
            all_video_streams_measured = false;
            break;
        }
    }
    let video_window_ms = if all_video_streams_measured {
        video_window_secs.map(|(s, e)| ((s * 1000.0).round() as i64, (e * 1000.0).round() as i64))
    } else {
        None
    };

    let seconds = parsed
        .format
        .as_ref()
        .and_then(|f| f.duration.as_deref())
        .and_then(parse_valid_duration_secs)
        .or_else(|| {
            let applicable_max = parsed
                .streams
                .iter()
                .filter(|s| matches!(s.codec_type.as_deref(), Some("video" | "audio")))
                .filter_map(|s| stream_relative_window_secs(s, format_start_secs).map(|(_, e)| e))
                .fold(None, |acc: Option<f64>, d| {
                    Some(acc.map_or(d, |a| a.max(d)))
                });
            applicable_max.or_else(|| {
                parsed
                    .streams
                    .iter()
                    .filter_map(|s| {
                        stream_relative_window_secs(s, format_start_secs).map(|(_, e)| e)
                    })
                    .fold(None, |acc: Option<f64>, d| {
                        Some(acc.map_or(d, |a| a.max(d)))
                    })
            })
        })
        .ok_or_else(|| InterpreterError::VideoProcessing {
            path: path.display().to_string(),
            message: "ffprobe JSON output missing valid format/stream duration".to_string(),
        })?;

    Ok(MediaProbe {
        duration_ms: (seconds * 1000.0).round() as i64,
        video_window_ms,
        has_video,
        has_audio,
    })
}

/// Probes duration and video/audio stream presence in a single `ffprobe` JSON call.
pub fn probe_media(path: &Path) -> Result<MediaProbe, InterpreterError> {
    let mut cmd = Command::new("ffprobe");
    cmd.args([
        "-v",
        "error",
        "-show_format",
        "-show_streams",
        "-of",
        "json",
    ])
    .arg(path);
    let output = run_command_with_timeout(&mut cmd, MEDIA_PROBE_TIMEOUT).map_err(|err| {
        InterpreterError::VideoProcessing {
            path: path.display().to_string(),
            message: format!(
                "failed to invoke ffprobe: {}",
                err.with_missing_hint("install FFmpeg with `brew install ffmpeg`")
            ),
        }
    })?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(InterpreterError::VideoProcessing {
            path: path.display().to_string(),
            message: if stderr.is_empty() {
                format!("ffprobe exited with status {}", output.status)
            } else {
                stderr
            },
        });
    }

    parse_ffprobe_media_json(&output.stdout, path)
}

/// Probes the total media duration in milliseconds using `ffprobe`.
pub fn probe_duration_ms(path: &Path) -> Result<i64, InterpreterError> {
    let mut cmd = Command::new("ffprobe");
    cmd.args([
        "-v",
        "error",
        "-show_entries",
        "format=duration",
        "-of",
        "default=noprint_wrappers=1:nokey=1",
    ])
    .arg(path);
    let output = run_command_with_timeout(&mut cmd, MEDIA_PROBE_TIMEOUT).map_err(|err| {
        InterpreterError::VideoProcessing {
            path: path.display().to_string(),
            message: format!(
                "failed to invoke ffprobe: {}",
                err.with_missing_hint("install FFmpeg with `brew install ffmpeg`")
            ),
        }
    })?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(InterpreterError::VideoProcessing {
            path: path.display().to_string(),
            message: if stderr.is_empty() {
                format!("ffprobe exited with status {}", output.status)
            } else {
                stderr
            },
        });
    }

    let raw = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let seconds: f64 = raw
        .parse()
        .map_err(|err| InterpreterError::VideoProcessing {
            path: path.display().to_string(),
            message: format!("failed to parse ffprobe duration '{raw}': {err}"),
        })?;

    if !seconds.is_finite() || seconds < 0.0 {
        return Err(InterpreterError::VideoProcessing {
            path: path.display().to_string(),
            message: format!("invalid video duration from ffprobe: {seconds}"),
        });
    }

    Ok((seconds * 1000.0).round() as i64)
}

/// Probes whether a media file contains at least one video stream using `ffprobe`.
pub fn probe_has_video_stream(path: &Path) -> Result<bool, InterpreterError> {
    let mut cmd = Command::new("ffprobe");
    cmd.args([
        "-v",
        "error",
        "-select_streams",
        "v",
        "-show_entries",
        "stream=index",
        "-of",
        "csv=p=0",
    ])
    .arg(path);
    let output = run_command_with_timeout(&mut cmd, MEDIA_PROBE_TIMEOUT).map_err(|err| {
        InterpreterError::VideoProcessing {
            path: path.display().to_string(),
            message: format!(
                "failed to invoke ffprobe: {}",
                err.with_missing_hint("install FFmpeg with `brew install ffmpeg`")
            ),
        }
    })?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(InterpreterError::VideoProcessing {
            path: path.display().to_string(),
            message: if stderr.is_empty() {
                format!("ffprobe exited with status {}", output.status)
            } else {
                stderr
            },
        });
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    Ok(stdout.lines().any(|line| !line.trim().is_empty()))
}

/// Probes a video Item and returns its bounded Segment specifications.
pub fn slice_video_segments(
    path: &Path,
    window_ms: i64,
) -> Result<Vec<VideoSegmentSpec>, InterpreterError> {
    let duration_ms = probe_duration_ms(path)?;
    Ok(plan_segments(duration_ms, window_ms))
}

/// Samples up to `max_frames` (capped at 16) evenly spaced JPEG frames from `[start_ms, end_ms]`
/// into an auto-cleaned temporary directory so zero raw media copies persist (ADR 0002).
/// Frames are bounded to [`MAX_KEYFRAME_MAX_DIM`] on both axes so visual embeddings and reused
/// midpoint OCR frames share identical geometry across initial sync and backfill.
pub fn sample_segment_frames(
    path: &Path,
    start_ms: i64,
    end_ms: i64,
    max_frames: usize,
) -> Result<SampledFrames, InterpreterError> {
    sample_segment_frames_with_max_dim(path, start_ms, end_ms, max_frames, MAX_KEYFRAME_MAX_DIM)
}

fn sample_segment_frames_with_max_dim(
    path: &Path,
    start_ms: i64,
    end_ms: i64,
    max_frames: usize,
    max_dim: u32,
) -> Result<SampledFrames, InterpreterError> {
    let temp_dir = tempfile::Builder::new()
        .prefix("eidx-segment-frames-")
        .tempdir()?;

    let target_frames = max_frames.clamp(1, MAX_SEGMENT_SAMPLE_FRAMES);
    let clamped_dim = max_dim.clamp(64, MAX_KEYFRAME_MAX_DIM);
    let duration_ms = (end_ms - start_ms).max(1);
    let start_sec = (start_ms.max(0) as f64) / 1000.0;
    let dur_sec = (duration_ms as f64) / 1000.0;
    let fps = (target_frames as f64 / dur_sec).max(0.05);

    let out_pattern = temp_dir.path().join("frame_%02d.jpg");
    let scale = format!(
        "scale='min({clamped_dim},iw)':'min({clamped_dim},ih)':force_original_aspect_ratio=decrease"
    );
    let vf = format!("fps={fps:.6},{scale}");

    let mut cmd = Command::new("ffmpeg");
    cmd.args([
        "-y",
        "-v",
        "error",
        "-ss",
        &format!("{start_sec:.3}"),
        "-t",
        &format!("{dur_sec:.3}"),
        "-i",
    ])
    .arg(path)
    .args([
        "-vf",
        &vf,
        "-frames:v",
        &target_frames.to_string(),
        "-q:v",
        "4",
    ])
    .arg(&out_pattern);
    let output = run_command_with_timeout(&mut cmd, MEDIA_EXTRACT_TIMEOUT).map_err(|err| {
        InterpreterError::VideoProcessing {
            path: path.display().to_string(),
            message: format!(
                "failed to invoke ffmpeg for frame sampling: {}",
                err.with_missing_hint("install FFmpeg with `brew install ffmpeg`")
            ),
        }
    })?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(InterpreterError::VideoProcessing {
            path: path.display().to_string(),
            message: if stderr.is_empty() {
                format!("ffmpeg frame sampling exited with status {}", output.status)
            } else {
                stderr
            },
        });
    }

    let mut frame_paths = collect_sorted_frames(temp_dir.path())?;

    // Fallback for ultra-short or sparse clips: extract a single frame at the segment midpoint.
    if frame_paths.is_empty() {
        let mid_sec = (start_ms.max(0) + duration_ms / 2) as f64 / 1000.0;
        let fallback_frame = temp_dir.path().join("frame_01.jpg");
        let mut fb_cmd = Command::new("ffmpeg");
        fb_cmd
            .args(["-y", "-v", "error", "-ss", &format!("{mid_sec:.3}"), "-i"])
            .arg(path)
            .args(["-vf", &scale, "-frames:v", "1", "-q:v", "4"])
            .arg(&fallback_frame);
        let fb_out =
            run_command_with_timeout(&mut fb_cmd, MEDIA_EXTRACT_TIMEOUT).map_err(|err| {
                InterpreterError::VideoProcessing {
                    path: path.display().to_string(),
                    message: format!(
                        "failed to invoke ffmpeg for midpoint fallback frame: {}",
                        err.with_missing_hint("install FFmpeg with `brew install ffmpeg`")
                    ),
                }
            })?;
        if !fb_out.status.success() {
            let stderr = String::from_utf8_lossy(&fb_out.stderr).trim().to_string();
            return Err(InterpreterError::VideoProcessing {
                path: path.display().to_string(),
                message: if stderr.is_empty() {
                    format!("ffmpeg fallback exited with status {}", fb_out.status)
                } else {
                    stderr
                },
            });
        }
        frame_paths = collect_sorted_frames(temp_dir.path())?;
    }

    if frame_paths.is_empty() {
        return Err(InterpreterError::VideoProcessing {
            path: path.display().to_string(),
            message: format!("ffmpeg produced 0 frames for segment [{start_ms}ms, {end_ms}ms]"),
        });
    }

    frame_paths.truncate(target_frames);
    Ok(SampledFrames {
        _temp_dir: temp_dir,
        frame_paths,
    })
}

fn collect_sorted_frames(dir: &Path) -> Result<Vec<PathBuf>, InterpreterError> {
    let mut paths: Vec<PathBuf> = std::fs::read_dir(dir)?
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .filter(|path| path.is_file())
        .collect();
    paths.sort();
    Ok(paths)
}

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

fn render_bounded_image_jpeg_via_ffmpeg(
    path: &Path,
    clamped_dim: u32,
) -> Result<ExtractedKeyframe, InterpreterError> {
    let vf = format!(
        "scale='min({clamped_dim},iw)':'min({clamped_dim},ih)':force_original_aspect_ratio=decrease"
    );

    let mut cmd = Command::new("ffmpeg");
    cmd.args(["-v", "error", "-i"]).arg(path).args([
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
                "failed to invoke ffmpeg for bounded image rendering: {}",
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

    // Probe native dimensions first so we never upscale images smaller than clamped_dim.
    let mut probe_cmd = Command::new("sips");
    probe_cmd
        .args(["-g", "pixelWidth", "-g", "pixelHeight"])
        .arg(path);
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
    cmd.arg(path).arg("--out").arg(&out_path);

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
fn parse_jpeg_dimensions(data: &[u8]) -> Option<(u32, u32)> {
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

    #[test]
    fn parse_ffprobe_media_json_falls_back_past_na_format_duration_and_picks_longest_stream() {
        let json = br#"{
            "format": { "duration": "N/A" },
            "streams": [
                { "codec_type": "subtitle", "duration": "99.0" },
                { "codec_type": "video", "duration": "10.000" },
                { "codec_type": "audio", "duration": "18.500" }
            ]
        }"#;
        let probe = parse_ffprobe_media_json(json, Path::new("clip.mkv"))
            .expect("fall back past N/A durations to longest applicable stream duration");
        assert_eq!(probe.duration_ms, 18_500);
        assert_eq!(probe.video_window_ms, Some((0, 10_000)));
        assert!(probe.has_video);
        assert!(probe.has_audio);

        // MKV container with `tags.DURATION` (end timestamp, not length) + delayed stream start_time
        // + non-ASCII metadata key that must not panic on UTF-8 prefix checking.
        let mkv_and_offset = r#"{
            "format": { "start_time": "0.000000", "duration": "8.000000" },
            "streams": [
                {
                    "codec_type": "video",
                    "start_time": "2.000000",
                    "tags": {
                        "日本語テストKEY": "ignored",
                        "DURATION": "00:00:04.000000000"
                    }
                },
                {
                    "codec_type": "audio",
                    "start_time": "0.000000",
                    "tags": { "DURATION": "00:00:08.000000000" }
                }
            ]
        }"#
        .as_bytes();
        let probe_mkv = parse_ffprobe_media_json(mkv_and_offset, Path::new("clip.mkv")).unwrap();
        assert_eq!(probe_mkv.duration_ms, 8_000);
        assert_eq!(probe_mkv.video_window_ms, Some((2_000, 4_000)));

        // MKVToolNix statistics tags report track length (`max_end - min_start`), not end time;
        // also exercise the `DURATION-*` fallback loop with a non-ASCII key whose 9th byte falls
        // inside a 3-byte UTF-8 character (`"abcdefgh日"` -> byte 8..11).
        let mkvtoolnix_and_utf8_prefix = r#"{
            "format": { "start_time": "0.000000", "duration": "8.000000" },
            "streams": [
                {
                    "codec_type": "video",
                    "start_time": "2.000000",
                    "tags": {
                        "abcdefgh日": "ignored",
                        "_STATISTICS_WRITING_APP": "mkvmerge v103.0",
                        "DURATION-eng": "00:00:04.000000000"
                    }
                },
                {
                    "codec_type": "audio",
                    "start_time": "0.000000",
                    "tags": {
                        "_STATISTICS_WRITING_APP": "mkvmerge v103.0",
                        "DURATION": "00:00:08.000000000"
                    }
                }
            ]
        }"#
        .as_bytes();
        let probe_mtx =
            parse_ffprobe_media_json(mkvtoolnix_and_utf8_prefix, Path::new("mtx.mkv")).unwrap();
        assert_eq!(probe_mtx.duration_ms, 8_000);
        assert_eq!(probe_mtx.video_window_ms, Some((2_000, 6_000)));

        let na_video_then_audio = br#"{
            "format": { "duration": "N/A" },
            "streams": [
                { "codec_type": "video", "duration": "N/A" },
                { "codec_type": "audio", "duration": "12.345" }
            ]
        }"#;
        let probe2 = parse_ffprobe_media_json(na_video_then_audio, Path::new("clip.mkv")).unwrap();
        assert_eq!(probe2.duration_ms, 12_345);

        let invalid = br#"{"format": {"duration": "N/A"}, "streams": [{"codec_type": "video"}]}"#;
        assert!(parse_ffprobe_media_json(invalid, Path::new("clip.mkv")).is_err());
    }
}
