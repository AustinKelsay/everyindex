//! Local speech-to-text Interpreter boundary and Segment transcript alignment.
//!
//! All audio probing, temporary WAV extraction, and transcription run strictly on-host
//! without copying source files into the Catalog (ADR 0002, ADR 0003, ADR 0006).

use crate::interpreter::{InterpreterError, VideoSegmentSpec};
use crate::subprocess::{
    MEDIA_EXTRACT_TIMEOUT, MEDIA_PROBE_TIMEOUT, SPEECH_TIMEOUT, run_command_with_timeout,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use tempfile::TempDir;

/// A single timestamped spoken utterance produced by a local SpeechInterpreter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranscriptSpan {
    pub start_ms: i64,
    pub end_ms: i64,
    pub text: String,
}

/// Narrow contract for local speech-to-text Interpreters (ADR 0003).
///
/// Implementations transcribe a local 16kHz mono PCM WAV file into timestamped
/// `TranscriptSpan` entries without sending audio off-host.
pub trait SpeechInterpreter: Send + Sync {
    fn name(&self) -> &str;
    fn version(&self) -> &str;
    fn transcribe_audio(&self, audio_path: &Path) -> Result<Vec<TranscriptSpan>, InterpreterError>;
}

/// Temporary directory holding an extracted 16kHz mono WAV track; auto-cleaned on Drop (ADR 0002).
pub struct ExtractedAudio {
    _temp_dir: TempDir,
    pub wav_path: PathBuf,
}

/// Transcript text aligned to one bounded Segment coordinate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AlignedSegmentTranscript {
    pub segment_index: usize,
    pub text: String,
}

/// Probes via `ffprobe` whether a media file contains at least one audio stream.
pub fn probe_has_audio_stream(path: &Path) -> Result<bool, InterpreterError> {
    let mut cmd = Command::new("ffprobe");
    cmd.args([
        "-v",
        "error",
        "-select_streams",
        "a",
        "-show_entries",
        "stream=index",
        "-of",
        "csv=p=0",
    ])
    .arg(path);
    let output = run_command_with_timeout(&mut cmd, MEDIA_PROBE_TIMEOUT).map_err(|err| {
        InterpreterError::SpeechTranscription {
            path: path.display().to_string(),
            message: format!(
                "failed to invoke ffprobe for audio stream check: {}",
                err.with_missing_hint("install FFmpeg with `brew install ffmpeg`")
            ),
        }
    })?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(InterpreterError::SpeechTranscription {
            path: path.display().to_string(),
            message: if stderr.is_empty() {
                format!("ffprobe audio stream probe exited with {}", output.status)
            } else {
                stderr
            },
        });
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    Ok(stdout.lines().any(|line| !line.trim().is_empty()))
}

/// Extracts a temporary 16kHz mono 16-bit PCM WAV from a video or audio Item using `ffmpeg`.
///
/// The temporary directory is deleted automatically when `ExtractedAudio` is dropped (ADR 0002).
pub fn extract_audio_wav(path: &Path) -> Result<ExtractedAudio, InterpreterError> {
    let temp_dir = tempfile::Builder::new()
        .prefix("eidx-audio-extract-")
        .tempdir()?;

    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .map(sanitize_stem)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "audio".to_string());
    let wav_path = temp_dir.path().join(format!("{stem}.wav"));

    let mut cmd = Command::new("ffmpeg");
    cmd.args(["-y", "-v", "error", "-i"])
        .arg(path)
        .args(["-vn", "-ac", "1", "-ar", "16000", "-c:a", "pcm_s16le"])
        .arg(&wav_path);
    let output = run_command_with_timeout(&mut cmd, MEDIA_EXTRACT_TIMEOUT).map_err(|err| {
        InterpreterError::SpeechTranscription {
            path: path.display().to_string(),
            message: format!(
                "failed to invoke ffmpeg for audio extraction: {}",
                err.with_missing_hint("install FFmpeg with `brew install ffmpeg`")
            ),
        }
    })?;

    if !output.status.success() || !wav_path.is_file() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(InterpreterError::SpeechTranscription {
            path: path.display().to_string(),
            message: if stderr.is_empty() {
                format!("ffmpeg audio extraction exited with {}", output.status)
            } else {
                stderr
            },
        });
    }

    Ok(ExtractedAudio {
        _temp_dir: temp_dir,
        wav_path,
    })
}

/// Aligns timestamped `TranscriptSpan`s into each Segment's `[start_ms, end_ms]` window.
///
/// - Whitespace-only spans are ignored.
/// - Each non-empty span is assigned to the Segment with greatest time overlap (or containing
///   point timestamp, clamped to the first/last Segment if slightly outside probed bounds).
/// - Spans within a Segment are sorted chronologically and joined with single spaces.
/// - Segments with no non-empty speech are omitted so silent windows produce zero noise rows.
pub fn align_transcript_to_segments(
    spans: &[TranscriptSpan],
    segments: &[VideoSegmentSpec],
) -> Vec<AlignedSegmentTranscript> {
    if segments.is_empty() || spans.is_empty() {
        return Vec::new();
    }

    let mut buckets: BTreeMap<usize, Vec<(i64, i64, usize, String)>> = BTreeMap::new();

    for (order_idx, span) in spans.iter().enumerate() {
        let cleaned = normalize_span_text(&span.text);
        if cleaned.is_empty() {
            continue;
        }

        let start_ms = span.start_ms.max(0);
        let end_ms = span.end_ms.max(start_ms);
        let target_seg = select_segment_for_span(start_ms, end_ms, segments);
        buckets
            .entry(target_seg.segment_index)
            .or_default()
            .push((start_ms, end_ms, order_idx, cleaned));
    }

    let mut aligned = Vec::with_capacity(buckets.len());
    for (segment_index, mut entries) in buckets {
        entries.sort_by_key(|(s, e, idx, _)| (*s, *e, *idx));
        let text = entries
            .into_iter()
            .map(|(_, _, _, t)| t)
            .collect::<Vec<_>>()
            .join(" ");
        if !text.is_empty() {
            aligned.push(AlignedSegmentTranscript {
                segment_index,
                text,
            });
        }
    }

    aligned
}

fn select_segment_for_span(
    start_ms: i64,
    end_ms: i64,
    segments: &[VideoSegmentSpec],
) -> VideoSegmentSpec {
    if end_ms > start_ms {
        let mut best: Option<(i64, VideoSegmentSpec)> = None;
        for &seg in segments {
            let overlap = (end_ms.min(seg.end_ms) - start_ms.max(seg.start_ms)).max(0);
            if overlap > 0 {
                let is_better = match best {
                    None => true,
                    Some((best_overlap, _)) => overlap > best_overlap,
                };
                if is_better {
                    best = Some((overlap, seg));
                }
            }
        }
        if let Some((_, seg)) = best {
            return seg;
        }
    }

    let mid_ms = start_ms + (end_ms - start_ms) / 2;
    for &seg in segments {
        if mid_ms >= seg.start_ms && mid_ms < seg.end_ms {
            return seg;
        }
    }
    if mid_ms < segments[0].start_ms {
        segments[0]
    } else {
        segments[segments.len() - 1]
    }
}

fn normalize_span_text(raw: &str) -> String {
    let collapsed: Vec<&str> = raw.split_whitespace().collect();
    let joined = collapsed.join(" ");
    let trimmed = joined.trim();
    if trimmed.is_empty() || is_non_speech_placeholder(trimmed) {
        String::new()
    } else {
        trimmed.to_string()
    }
}

/// Filters common local ASR silence placeholders such as `[BLANK_AUDIO]` or `(silence)`.
fn is_non_speech_placeholder(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "[blank_audio]" | "(blank audio)" | "[silence]" | "(silence)" | "[no speech]"
    )
}

fn sanitize_stem(raw: &str) -> String {
    raw.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .take(48)
        .collect()
}

/// Default local `whisper.cpp` CLI executable name.
pub const DEFAULT_WHISPER_BIN: &str = "whisper-cli";

/// Local SpeechInterpreter invoking a configurable on-host command line (`--speech-cmd` / `EIDX_SPEECH_CMD`).
///
/// If an argument contains `{input}`, it is replaced with the extracted WAV path;
/// otherwise the WAV path is appended as the final argument.
/// Stdout must be JSON in one of three shapes:
/// - `[{"start_ms": 0, "end_ms": 2000, "text": "..."}]`
/// - `{"spans": [...]}` or `{"segments": [...]}`
/// - `whisper.cpp` JSON: `{"transcription": [{"offsets": {"from": 0, "to": 2000}, "text": "..."}]}`
pub struct CommandSpeechInterpreter {
    program: String,
    args: Vec<String>,
    version: String,
}

impl CommandSpeechInterpreter {
    pub fn from_command(program: impl Into<String>, args: Vec<String>) -> Self {
        let program = program.into();
        let version = Path::new(&program)
            .file_name()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(&program)
            .to_string();
        Self {
            program,
            args,
            version,
        }
    }

    pub fn from_command_line(command_line: &str) -> Result<Self, InterpreterError> {
        let parts = crate::interpreter::split_command_line(command_line).map_err(|message| {
            InterpreterError::SpeechTranscription {
                path: String::new(),
                message: format!("invalid speech command: {message}"),
            }
        })?;
        let (program, rest) =
            parts
                .split_first()
                .ok_or_else(|| InterpreterError::SpeechTranscription {
                    path: String::new(),
                    message: "speech command line is empty".to_string(),
                })?;
        Ok(Self::from_command(program.clone(), rest.to_vec()))
    }

    pub fn with_version(mut self, version: impl Into<String>) -> Self {
        self.version = version.into();
        self
    }
}

impl SpeechInterpreter for CommandSpeechInterpreter {
    fn name(&self) -> &str {
        "local_speech_cmd"
    }

    fn version(&self) -> &str {
        &self.version
    }

    fn transcribe_audio(&self, audio_path: &Path) -> Result<Vec<TranscriptSpan>, InterpreterError> {
        let input_str = audio_path.to_string_lossy();
        let mut substituted = false;
        let mut resolved_args = Vec::with_capacity(self.args.len() + 1);
        for arg in &self.args {
            if arg.contains("{input}") {
                resolved_args.push(arg.replace("{input}", input_str.as_ref()));
                substituted = true;
            } else {
                resolved_args.push(arg.clone());
            }
        }
        if !substituted {
            resolved_args.push(input_str.into_owned());
        }

        let mut cmd = Command::new(&self.program);
        cmd.args(&resolved_args);
        let output = run_command_with_timeout(&mut cmd, SPEECH_TIMEOUT).map_err(|err| {
            InterpreterError::SpeechTranscription {
                path: audio_path.display().to_string(),
                message: format!("failed to launch speech command '{}': {err}", self.program),
            }
        })?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
            return Err(InterpreterError::SpeechTranscription {
                path: audio_path.display().to_string(),
                message: if stderr.is_empty() {
                    format!(
                        "speech command '{}' exited with status {}",
                        self.program, output.status
                    )
                } else {
                    stderr
                },
            });
        }

        let stdout = String::from_utf8_lossy(&output.stdout);
        parse_transcript_json(audio_path, &stdout)
    }
}

/// Local SpeechInterpreter backed by `whisper.cpp`'s `whisper-cli` binary.
///
/// Writes temporary JSON output into an auto-cleaned `TempDir` so zero sidecar files
/// are left next to the Owner's media (ADR 0002).
pub struct WhisperCliSpeechInterpreter {
    binary: PathBuf,
    model_path: PathBuf,
    version: String,
    language: Option<String>,
}

impl WhisperCliSpeechInterpreter {
    pub fn new(model_path: impl Into<PathBuf>) -> Self {
        let model_path = model_path.into();
        let model_name = model_path
            .file_name()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("whisper-ggml");
        let version = format!("{model_name}@mc0-sns");
        Self {
            binary: PathBuf::from(DEFAULT_WHISPER_BIN),
            model_path,
            version,
            language: None,
        }
    }

    pub fn with_binary(mut self, binary: impl Into<PathBuf>) -> Self {
        self.binary = binary.into();
        self
    }

    pub fn with_language(mut self, language: impl Into<String>) -> Self {
        let lang = language.into();
        if !lang.trim().is_empty() {
            self.language = Some(lang);
        }
        self
    }
}

impl SpeechInterpreter for WhisperCliSpeechInterpreter {
    fn name(&self) -> &str {
        "whisper_cli"
    }

    fn version(&self) -> &str {
        &self.version
    }

    fn transcribe_audio(&self, audio_path: &Path) -> Result<Vec<TranscriptSpan>, InterpreterError> {
        if !self.model_path.is_file() {
            return Err(InterpreterError::SpeechTranscription {
                path: audio_path.display().to_string(),
                message: format!(
                    "whisper model file does not exist: {}",
                    self.model_path.display()
                ),
            });
        }

        let temp_dir = tempfile::Builder::new()
            .prefix("eidx-whisper-out-")
            .tempdir()?;
        let out_prefix = temp_dir.path().join("transcript");
        let out_json = temp_dir.path().join("transcript.json");

        let mut cmd = Command::new(&self.binary);
        cmd.arg("-m")
            .arg(&self.model_path)
            .arg("-f")
            .arg(audio_path)
            .arg("-oj")
            .arg("-of")
            .arg(&out_prefix)
            .arg("-np")
            .arg("-mc")
            .arg("0")
            .arg("-sns");
        if let Some(ref lang) = self.language {
            cmd.arg("-l").arg(lang);
        }

        let output = run_command_with_timeout(&mut cmd, SPEECH_TIMEOUT).map_err(|err| {
            InterpreterError::SpeechTranscription {
                path: audio_path.display().to_string(),
                message: format!(
                    "failed to launch whisper-cli '{}': {}",
                    self.binary.display(),
                    err.with_missing_hint("install whisper.cpp with `brew install whisper-cpp`")
                ),
            }
        })?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
            return Err(InterpreterError::SpeechTranscription {
                path: audio_path.display().to_string(),
                message: if stderr.is_empty() {
                    format!("whisper-cli exited with status {}", output.status)
                } else {
                    stderr
                },
            });
        }

        let raw_json = std::fs::read_to_string(&out_json).map_err(|err| {
            InterpreterError::SpeechTranscription {
                path: audio_path.display().to_string(),
                message: format!("failed reading whisper-cli JSON output: {err}"),
            }
        })?;

        parse_transcript_json(audio_path, &raw_json)
    }
}

#[derive(Debug, Deserialize)]
struct WhisperOffsets {
    from: i64,
    to: i64,
}

#[derive(Debug, Deserialize)]
struct WhisperEntry {
    offsets: WhisperOffsets,
    text: String,
}

#[derive(Debug, Deserialize)]
struct SpeechJsonEnvelope {
    #[serde(default)]
    spans: Option<Vec<TranscriptSpan>>,
    #[serde(default)]
    segments: Option<Vec<TranscriptSpan>>,
    #[serde(default)]
    transcription: Option<Vec<WhisperEntry>>,
}

/// Parses transcript JSON in array, `{spans|segments}`, or `whisper.cpp` `{transcription}` form.
pub(crate) fn parse_transcript_json(
    audio_path: &Path,
    raw: &str,
) -> Result<Vec<TranscriptSpan>, InterpreterError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }

    if trimmed.starts_with('[') {
        return serde_json::from_str::<Vec<TranscriptSpan>>(trimmed).map_err(|err| {
            InterpreterError::SpeechTranscription {
                path: audio_path.display().to_string(),
                message: format!("invalid JSON array from speech interpreter: {err}"),
            }
        });
    }

    let envelope: SpeechJsonEnvelope =
        serde_json::from_str(trimmed).map_err(|err| InterpreterError::SpeechTranscription {
            path: audio_path.display().to_string(),
            message: format!("invalid JSON object from speech interpreter: {err}"),
        })?;

    if let Some(spans) = envelope.spans {
        return Ok(spans);
    }
    if let Some(segments) = envelope.segments {
        return Ok(segments);
    }
    if let Some(transcription) = envelope.transcription {
        return Ok(transcription
            .into_iter()
            .map(|entry| TranscriptSpan {
                start_ms: entry.offsets.from,
                end_ms: entry.offsets.to,
                text: entry.text,
            })
            .collect());
    }

    Err(InterpreterError::SpeechTranscription {
        path: audio_path.display().to_string(),
        message: "speech JSON missing 'spans', 'segments', or 'transcription' array".to_string(),
    })
}
