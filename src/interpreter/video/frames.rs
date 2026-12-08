//! Segment slicing and evenly spaced frame sampling into auto-cleaned temporary
//! directories (ADR 0002: no raw media copies persist).

use super::{
    MAX_KEYFRAME_MAX_DIM, MAX_SEGMENT_SAMPLE_FRAMES, VideoSegmentSpec, plan_segments,
    probe_duration_ms,
};
use crate::interpreter::InterpreterError;
use crate::subprocess::{MEDIA_EXTRACT_TIMEOUT, run_command_with_timeout};
use std::path::{Path, PathBuf};
use std::process::Command;
use tempfile::TempDir;

/// Temporary directory holding sampled video Segment frames; cleans up automatically on Drop (ADR 0002).
pub struct SampledFrames {
    _temp_dir: TempDir,
    pub frame_paths: Vec<PathBuf>,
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
