//! Media probing via `ffprobe`: container duration, active video-stream window, and
//! whether a file has a video stream.

use super::exif::{parse_iso6709_coords, parse_iso8601_to_unix_ns};
use crate::interpreter::InterpreterError;
use crate::subprocess::{MEDIA_PROBE_TIMEOUT, run_command_with_timeout};
use serde::Deserialize;
use std::path::Path;
use std::process::Command;

/// Combined media container metadata returned by a single `ffprobe` JSON invocation.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MediaProbe {
    pub duration_ms: i64,
    /// Active video-stream time range `[start_ms, end_ms]` relative to container start when
    /// reported by `ffprobe` (via `stream.duration` or container tags such as Matroska `DURATION`).
    /// Accounts for non-zero stream start offsets and audio streams outlasting the video track.
    pub video_window_ms: Option<(i64, i64)>,
    pub has_video: bool,
    pub has_audio: bool,
    /// Display width and height of the first video stream (rotation applied), when reported.
    pub dimensions: Option<(u32, u32)>,
    /// Container creation timestamp (Unix epoch nanoseconds), when reported in `format.tags`.
    pub creation_time_ns: Option<i64>,
    /// Container GPS coordinates `(latitude, longitude)` parsed from ISO-6709 tags, when present.
    pub location: Option<(f64, f64)>,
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
    #[serde(default)]
    tags: Option<std::collections::HashMap<String, String>>,
}

#[derive(Debug, Deserialize)]
struct FfprobeStream {
    #[serde(default)]
    codec_type: Option<String>,
    #[serde(default)]
    width: Option<u32>,
    #[serde(default)]
    height: Option<u32>,
    #[serde(default)]
    side_data_list: Vec<FfprobeSideData>,
    #[serde(default)]
    start_time: Option<String>,
    #[serde(default)]
    duration: Option<String>,
    #[serde(default)]
    tags: Option<std::collections::HashMap<String, String>>,
}

#[derive(Debug, Deserialize)]
struct FfprobeSideData {
    #[serde(default)]
    rotation: Option<f64>,
}

#[derive(Debug, Deserialize)]
struct FfprobeStreamsOnly {
    #[serde(default)]
    streams: Vec<FfprobeStream>,
}

/// Display size of a stream: `width × height`, swapped when a display matrix or legacy
/// `rotate` tag turns it by a quarter turn.
fn stream_display_dimensions(stream: &FfprobeStream) -> Option<(u32, u32)> {
    let (w, h) = (stream.width?, stream.height?);
    if w == 0 || h == 0 {
        return None;
    }
    let rotation = stream
        .side_data_list
        .iter()
        .find_map(|d| d.rotation)
        .or_else(|| {
            stream
                .tags
                .as_ref()
                .and_then(|t| t.get("rotate"))
                .and_then(|v| v.trim().parse::<f64>().ok())
        })
        .unwrap_or(0.0);
    let quarter_turns = (rotation / 90.0).round().rem_euclid(2.0);
    Some(if quarter_turns == 1.0 { (h, w) } else { (w, h) })
}

fn first_video_dimensions(streams: &[FfprobeStream]) -> Option<(u32, u32)> {
    streams
        .iter()
        .filter(|s| s.codec_type.as_deref() == Some("video"))
        .find_map(stream_display_dimensions)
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

    let format_tags = parsed.format.as_ref().and_then(|f| f.tags.as_ref());
    let creation_time_ns = format_tags.and_then(|tags| {
        for key in ["com.apple.quicktime.creationdate", "creation_time"] {
            if let Some((_, val)) = tags.iter().find(|(k, _)| k.eq_ignore_ascii_case(key))
                && let Some(ns) = parse_iso8601_to_unix_ns(val)
            {
                return Some(ns);
            }
        }
        None
    });
    let location = format_tags.and_then(|tags| {
        for key in [
            "com.apple.quicktime.location.iso6709",
            "location",
            "location-eng",
        ] {
            if let Some((_, val)) = tags.iter().find(|(k, _)| k.eq_ignore_ascii_case(key))
                && let Some(coords) = parse_iso6709_coords(val)
            {
                return Some(coords);
            }
        }
        None
    });

    Ok(MediaProbe {
        duration_ms: (seconds * 1000.0).round() as i64,
        video_window_ms,
        has_video,
        has_audio,
        dimensions: first_video_dimensions(&parsed.streams),
        creation_time_ns,
        location,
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

/// Pixel width and height of a still image. HEIC/HEIF goes through `sips` on macOS (FFmpeg
/// may report a single tile's size for those); everything else through `ffprobe`.
pub fn probe_image_dimensions(path: &Path) -> Result<(u32, u32), InterpreterError> {
    #[cfg(target_os = "macos")]
    {
        let is_heif = path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("heic") || e.eq_ignore_ascii_case("heif"));
        if is_heif {
            return probe_image_dimensions_via_sips(path);
        }
    }
    let mut cmd = Command::new("ffprobe");
    cmd.args([
        "-v",
        "error",
        "-select_streams",
        "v:0",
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
    let parsed: Option<FfprobeStreamsOnly> = output
        .status
        .success()
        .then(|| serde_json::from_slice(&output.stdout).ok())
        .flatten();
    if let Some(dims) = parsed.and_then(|p| first_video_dimensions(&p.streams)) {
        return Ok(dims);
    }
    #[cfg(target_os = "macos")]
    if let Ok(dims) = probe_image_dimensions_via_sips(path) {
        return Ok(dims);
    }
    Err(InterpreterError::VideoProcessing {
        path: path.display().to_string(),
        message: "could not read image dimensions".to_string(),
    })
}

#[cfg(target_os = "macos")]
fn probe_image_dimensions_via_sips(path: &Path) -> Result<(u32, u32), InterpreterError> {
    let mut cmd = Command::new("sips");
    cmd.args(["-g", "pixelWidth", "-g", "pixelHeight"])
        .arg(path);
    let output = run_command_with_timeout(&mut cmd, MEDIA_PROBE_TIMEOUT).map_err(|err| {
        InterpreterError::VideoProcessing {
            path: path.display().to_string(),
            message: format!("failed to invoke sips: {err}"),
        }
    })?;
    let text = String::from_utf8_lossy(&output.stdout);
    let field = |name: &str| {
        text.lines()
            .find_map(|l| l.trim().strip_prefix(name))
            .and_then(|v| v.trim().parse::<u32>().ok())
            .filter(|v| *v > 0)
    };
    match (field("pixelWidth:"), field("pixelHeight:")) {
        (Some(w), Some(h)) if output.status.success() => Ok((w, h)),
        _ => Err(InterpreterError::VideoProcessing {
            path: path.display().to_string(),
            message: "sips reported no pixel dimensions".to_string(),
        }),
    }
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

#[cfg(test)]
mod tests {
    use super::*;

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

    #[test]
    fn dimensions_come_from_the_first_video_stream_and_follow_quarter_turn_rotation() {
        let probe = |json: &str| {
            parse_ffprobe_media_json(json.as_bytes(), Path::new("clip.mov"))
                .unwrap()
                .dimensions
        };
        let portrait_phone = r#"{"format": {"duration": "3.0"}, "streams": [
            {"codec_type": "audio"},
            {"codec_type": "video", "width": 1920, "height": 1080,
             "side_data_list": [{"side_data_type": "Display Matrix", "rotation": -90}]}
        ]}"#;
        assert_eq!(probe(portrait_phone), Some((1080, 1920)));
        let legacy_tag = r#"{"format": {"duration": "3.0"}, "streams": [
            {"codec_type": "video", "width": 640, "height": 480, "tags": {"rotate": "270"}}
        ]}"#;
        assert_eq!(probe(legacy_tag), Some((480, 640)));
        let upside_down = r#"{"format": {"duration": "3.0"}, "streams": [
            {"codec_type": "video", "width": 640, "height": 480,
             "side_data_list": [{"side_data_type": "Display Matrix", "rotation": 180}]}
        ]}"#;
        assert_eq!(probe(upside_down), Some((640, 480)));
        let audio_only = r#"{"format": {"duration": "3.0"}, "streams": [{"codec_type": "audio"}]}"#;
        assert_eq!(probe(audio_only), None);
    }
}
