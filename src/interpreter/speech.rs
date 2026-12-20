//! Local speech-to-text Interpreter boundary and Segment transcript alignment.
//!
//! All audio probing, temporary WAV extraction, and transcription run strictly on-host
//! without copying source files into the Catalog (ADR 0002, ADR 0003, ADR 0006).

use crate::interpreter::local_http::{Endpoint, PROBE_TIMEOUT};
use crate::interpreter::{InterpreterError, VideoSegmentSpec};
use crate::subprocess::{
    MEDIA_EXTRACT_TIMEOUT, MEDIA_PROBE_TIMEOUT, SPEECH_TIMEOUT, run_command_with_timeout,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::OpenOptions;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;
use tempfile::TempDir;

/// Maximum WAV bytes sent in one local HTTP transcription request (64 MiB ≈ 34 min of 16 kHz mono WAV).
pub const MAX_SPEECH_AUDIO_BYTES: usize = 64 * 1024 * 1024;

const HTTP_SPEECH_RESPONSE_LIMIT: u64 = 8 * 1024 * 1024;

/// Rejects control characters in `--speech-model` / `EIDX_SPEECH_MODEL` so generated LaunchAgent
/// XML and systemd unit files stay valid.
pub fn validate_speech_model(model: &str) -> Result<(), &'static str> {
    if model.chars().any(char::is_control) {
        return Err("model name must not contain control characters");
    }
    Ok(())
}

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

/// Cross-platform local loopback HTTP speech-to-text Adapter (ADR 0032).
///
/// Speaks OpenAI-compatible `multipart/form-data` `/v1/audio/transcriptions` (bare origins default
/// to `/v1/audio/transcriptions`; non-root paths such as `/inference` are used verbatim).
pub struct HttpSpeechInterpreter {
    endpoint: Endpoint,
    model: Option<String>,
    version: String,
}

impl HttpSpeechInterpreter {
    pub fn new(url: &str, model: Option<&str>) -> Result<Self, InterpreterError> {
        let endpoint = Endpoint::new(url, "/v1/audio/transcriptions").map_err(|message| {
            InterpreterError::SpeechTranscription {
                path: String::new(),
                message: format!("--speech-url: {message}"),
            }
        })?;
        let model = match model {
            Some(raw) => {
                validate_speech_model(raw).map_err(|message| {
                    InterpreterError::SpeechTranscription {
                        path: String::new(),
                        message: format!("--speech-model: {message}"),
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

    /// Validates a synthetic 100 ms silent 16 kHz mono WAV transcription without opening any
    /// Catalog or touching the filesystem.
    pub fn probe(url: &str, model: Option<&str>) -> Result<(), InterpreterError> {
        let interp = Self::new(url, model)?;
        let wav = synthetic_silent_wav_1000ms();
        interp
            .transcribe_wav_bytes(Path::new("<probe>"), &wav, PROBE_TIMEOUT)
            .map(|_| ())
    }

    fn transcribe_wav_bytes(
        &self,
        audio_path: &Path,
        wav_bytes: &[u8],
        timeout: Duration,
    ) -> Result<Vec<TranscriptSpan>, InterpreterError> {
        let boundary = random_multipart_boundary()?;
        let body = build_transcription_multipart(&boundary, wav_bytes, self.model.as_deref());
        let raw_bytes = self
            .endpoint
            .post_multipart_bytes(&boundary, &body, HTTP_SPEECH_RESPONSE_LIMIT, timeout)
            .map_err(|err| InterpreterError::SpeechTranscription {
                path: audio_path.display().to_string(),
                message: format!("HTTP speech transcription: {err}"),
            })?;
        let raw_str =
            std::str::from_utf8(&raw_bytes).map_err(|_| InterpreterError::SpeechTranscription {
                path: audio_path.display().to_string(),
                message: "HTTP speech transcription returned non-UTF-8 response".to_string(),
            })?;
        parse_http_speech_json(audio_path, raw_str)
    }
}

impl SpeechInterpreter for HttpSpeechInterpreter {
    fn name(&self) -> &str {
        "http_speech"
    }

    fn version(&self) -> &str {
        &self.version
    }

    fn transcribe_audio(&self, audio_path: &Path) -> Result<Vec<TranscriptSpan>, InterpreterError> {
        let wav_bytes = read_bounded_wav_file(audio_path)?;
        self.transcribe_wav_bytes(audio_path, &wav_bytes, SPEECH_TIMEOUT)
    }
}

fn read_bounded_wav_file(path: &Path) -> Result<Vec<u8>, InterpreterError> {
    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NONBLOCK);
    }
    let file = opts
        .open(path)
        .map_err(|_| InterpreterError::SpeechTranscription {
            path: path.display().to_string(),
            message: "failed to open audio file for HTTP transcription".to_string(),
        })?;
    let meta = file
        .metadata()
        .map_err(|_| InterpreterError::SpeechTranscription {
            path: path.display().to_string(),
            message: "failed to inspect audio file for HTTP transcription".to_string(),
        })?;
    if !meta.is_file() {
        return Err(InterpreterError::SpeechTranscription {
            path: path.display().to_string(),
            message: "audio path is not a regular file".to_string(),
        });
    }
    if meta.len() == 0 {
        return Err(InterpreterError::SpeechTranscription {
            path: path.display().to_string(),
            message: "audio file is empty".to_string(),
        });
    }
    if meta.len() > MAX_SPEECH_AUDIO_BYTES as u64 {
        return Err(InterpreterError::SpeechTranscription {
            path: path.display().to_string(),
            message: format!(
                "audio file size {} bytes exceeds HTTP limit of {MAX_SPEECH_AUDIO_BYTES} bytes",
                meta.len()
            ),
        });
    }
    let mut bytes = Vec::with_capacity((meta.len() as usize).min(256 * 1024));
    file.take(MAX_SPEECH_AUDIO_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| InterpreterError::SpeechTranscription {
            path: path.display().to_string(),
            message: "failed to read audio file for HTTP transcription".to_string(),
        })?;
    if bytes.is_empty() {
        return Err(InterpreterError::SpeechTranscription {
            path: path.display().to_string(),
            message: "audio file is empty".to_string(),
        });
    }
    if bytes.len() > MAX_SPEECH_AUDIO_BYTES {
        return Err(InterpreterError::SpeechTranscription {
            path: path.display().to_string(),
            message: format!("audio file exceeds HTTP limit of {MAX_SPEECH_AUDIO_BYTES} bytes"),
        });
    }
    Ok(bytes)
}

fn random_multipart_boundary() -> Result<String, InterpreterError> {
    let mut raw = [0u8; 16];
    getrandom::fill(&mut raw).map_err(|_| InterpreterError::SpeechTranscription {
        path: String::new(),
        message: "failed to generate multipart boundary".to_string(),
    })?;
    let mut out = String::from("eidx-speech-");
    for b in raw {
        out.push_str(&format!("{b:02x}"));
    }
    Ok(out)
}

fn build_transcription_multipart(boundary: &str, wav_bytes: &[u8], model: Option<&str>) -> Vec<u8> {
    let mut body = Vec::with_capacity(wav_bytes.len() + 512);
    // Always use a fixed generic filename ("audio.wav") so host paths never leave the process.
    body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
    body.extend_from_slice(
        b"Content-Disposition: form-data; name=\"file\"; filename=\"audio.wav\"\r\n",
    );
    body.extend_from_slice(b"Content-Type: audio/wav\r\n\r\n");
    body.extend_from_slice(wav_bytes);
    body.extend_from_slice(b"\r\n");

    body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
    body.extend_from_slice(b"Content-Disposition: form-data; name=\"response_format\"\r\n\r\n");
    body.extend_from_slice(b"verbose_json\r\n");

    if let Some(model) = model {
        body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
        body.extend_from_slice(b"Content-Disposition: form-data; name=\"model\"\r\n\r\n");
        body.extend_from_slice(model.as_bytes());
        body.extend_from_slice(b"\r\n");
    }

    body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    body
}

/// Builds a valid 1,000 ms silent 16 kHz mono 16-bit PCM WAV in memory for `eidx doctor` probes.
/// Using 1,000 ms (32 KiB) satisfies `whisper.cpp` `whisper-server`'s 1-second minimum input rule
/// as well as VAD-enabled OpenAI-compatible servers.
fn synthetic_silent_wav_1000ms() -> Vec<u8> {
    const SAMPLE_RATE: u32 = 16_000;
    const NUM_CHANNELS: u16 = 1;
    const BITS_PER_SAMPLE: u16 = 16;
    const NUM_SAMPLES: u32 = 16_000; // 1,000 ms
    let data_bytes: u32 = NUM_SAMPLES * (BITS_PER_SAMPLE as u32 / 8) * (NUM_CHANNELS as u32);
    let byte_rate: u32 = SAMPLE_RATE * (NUM_CHANNELS as u32) * (BITS_PER_SAMPLE as u32 / 8);
    let block_align: u16 = NUM_CHANNELS * (BITS_PER_SAMPLE / 8);
    let riff_size: u32 = 36 + data_bytes;

    let mut wav = Vec::with_capacity(44 + data_bytes as usize);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&riff_size.to_le_bytes());
    wav.extend_from_slice(b"WAVE");
    wav.extend_from_slice(b"fmt ");
    wav.extend_from_slice(&16u32.to_le_bytes()); // PCM fmt chunk size
    wav.extend_from_slice(&1u16.to_le_bytes()); // PCM format
    wav.extend_from_slice(&NUM_CHANNELS.to_le_bytes());
    wav.extend_from_slice(&SAMPLE_RATE.to_le_bytes());
    wav.extend_from_slice(&byte_rate.to_le_bytes());
    wav.extend_from_slice(&block_align.to_le_bytes());
    wav.extend_from_slice(&BITS_PER_SAMPLE.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_bytes.to_le_bytes());
    wav.resize(44 + data_bytes as usize, 0u8);
    wav
}

#[derive(Debug, Deserialize)]
struct HttpSpeechSegment {
    #[serde(default)]
    start: Option<f64>,
    #[serde(default)]
    end: Option<f64>,
    #[serde(default)]
    start_ms: Option<i64>,
    #[serde(default)]
    end_ms: Option<i64>,
    text: String,
}

#[derive(Debug, Deserialize)]
struct HttpSpeechEnvelope {
    #[serde(default)]
    segments: Option<Vec<HttpSpeechSegment>>,
    #[serde(default)]
    spans: Option<Vec<TranscriptSpan>>,
    #[serde(default)]
    transcription: Option<Vec<WhisperEntry>>,
    #[serde(default)]
    text: Option<String>,
}

const MAX_SPEECH_MS: i64 = 86_400_000 * 365;

fn validate_ms_timestamp(audio_path: &Path, ms: i64) -> Result<i64, InterpreterError> {
    if !(0..=MAX_SPEECH_MS).contains(&ms) {
        return Err(InterpreterError::SpeechTranscription {
            path: audio_path.display().to_string(),
            message: "HTTP speech response contained invalid segment timestamp".to_string(),
        });
    }
    Ok(ms)
}

fn validate_span(
    audio_path: &Path,
    start_ms: i64,
    end_ms: i64,
    text: String,
) -> Result<TranscriptSpan, InterpreterError> {
    let start_ms = validate_ms_timestamp(audio_path, start_ms)?;
    let end_ms = validate_ms_timestamp(audio_path, end_ms)?;
    Ok(TranscriptSpan {
        start_ms,
        end_ms: end_ms.max(start_ms),
        text,
    })
}

fn seconds_to_ms(audio_path: &Path, secs: f64) -> Result<i64, InterpreterError> {
    if !secs.is_finite() || secs < 0.0 || secs > 86_400.0 * 365.0 {
        return Err(InterpreterError::SpeechTranscription {
            path: audio_path.display().to_string(),
            message: "HTTP speech response contained invalid segment timestamp".to_string(),
        });
    }
    Ok((secs * 1000.0).round() as i64)
}

/// Parses OpenAI `verbose_json`, millisecond `spans`/`segments`, `whisper.cpp` `transcription`,
/// bare span arrays, or simple `{"text": "..."}` JSON responses.
fn parse_http_speech_json(
    audio_path: &Path,
    raw: &str,
) -> Result<Vec<TranscriptSpan>, InterpreterError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(InterpreterError::SpeechTranscription {
            path: audio_path.display().to_string(),
            message: "HTTP speech transcription returned empty response".to_string(),
        });
    }
    if trimmed.starts_with('[') {
        let raw_spans = serde_json::from_str::<Vec<TranscriptSpan>>(trimmed).map_err(|_| {
            InterpreterError::SpeechTranscription {
                path: audio_path.display().to_string(),
                message: "invalid JSON array from HTTP speech server".to_string(),
            }
        })?;
        return raw_spans
            .into_iter()
            .map(|span| validate_span(audio_path, span.start_ms, span.end_ms, span.text))
            .collect();
    }

    let envelope: HttpSpeechEnvelope =
        serde_json::from_str(trimmed).map_err(|_| InterpreterError::SpeechTranscription {
            path: audio_path.display().to_string(),
            message: "invalid JSON object from HTTP speech server".to_string(),
        })?;

    let mut saw_structured = false;

    if let Some(segments) = envelope.segments {
        saw_structured = true;
        let mut out = Vec::with_capacity(segments.len());
        for seg in segments {
            let (start_ms, end_ms) = match (seg.start_ms, seg.end_ms, seg.start, seg.end) {
                (Some(s), Some(e), _, _) => (s, e),
                (_, _, Some(s), Some(e)) => {
                    (seconds_to_ms(audio_path, s)?, seconds_to_ms(audio_path, e)?)
                }
                _ => {
                    return Err(InterpreterError::SpeechTranscription {
                        path: audio_path.display().to_string(),
                        message: "HTTP speech segment missing start/end timestamps".to_string(),
                    });
                }
            };
            out.push(validate_span(audio_path, start_ms, end_ms, seg.text)?);
        }
        if out.iter().any(|s| !normalize_span_text(&s.text).is_empty()) {
            return Ok(out);
        }
    }

    if let Some(spans) = envelope.spans {
        saw_structured = true;
        let out: Vec<TranscriptSpan> = spans
            .into_iter()
            .map(|span| validate_span(audio_path, span.start_ms, span.end_ms, span.text))
            .collect::<Result<_, _>>()?;
        if out.iter().any(|s| !normalize_span_text(&s.text).is_empty()) {
            return Ok(out);
        }
    }

    if let Some(transcription) = envelope.transcription {
        saw_structured = true;
        let out: Vec<TranscriptSpan> = transcription
            .into_iter()
            .map(|entry| {
                validate_span(audio_path, entry.offsets.from, entry.offsets.to, entry.text)
            })
            .collect::<Result<_, _>>()?;
        if out.iter().any(|s| !normalize_span_text(&s.text).is_empty()) {
            return Ok(out);
        }
    }

    if let Some(text) = envelope.text {
        let cleaned = normalize_span_text(&text);
        if cleaned.is_empty() {
            return Ok(Vec::new());
        }
        return Ok(vec![TranscriptSpan {
            start_ms: 0,
            end_ms: 0,
            text: cleaned,
        }]);
    }

    if saw_structured {
        return Ok(Vec::new());
    }

    Err(InterpreterError::SpeechTranscription {
        path: audio_path.display().to_string(),
        message: "HTTP speech JSON missing 'segments', 'spans', 'transcription', or 'text'"
            .to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn http_speech_rejects_non_loopback_and_control_chars_and_sets_distinct_identity() {
        assert!(HttpSpeechInterpreter::new("http://192.0.2.1:8083", None).is_err());
        assert!(HttpSpeechInterpreter::new("http://user:pass@127.0.0.1:8083", None).is_err());
        assert!(HttpSpeechInterpreter::new("http://127.0.0.1:8083", Some("bad\nmodel")).is_err());

        let default_m = HttpSpeechInterpreter::new("http://127.0.0.1:8083", None).unwrap();
        assert_eq!(default_m.name(), "http_speech");
        assert_eq!(default_m.version(), "v1:default");

        let named =
            HttpSpeechInterpreter::new("http://127.0.0.1:8083/inference", Some("  whisper-1  "))
                .unwrap();
        assert_eq!(named.name(), "http_speech");
        assert_eq!(named.version(), "v1:whisper-1");
    }

    #[test]
    fn http_speech_parses_verbose_json_whisper_json_simple_text_and_rejects_invalid() {
        let p = Path::new("clip.wav");
        let verbose = parse_http_speech_json(
            p,
            r#"{"text":"Hello world","segments":[{"start":0.25,"end":2.5,"text":"Hello"},{"start":3.0,"end":4.125,"text":"world"}]}"#,
        )
        .unwrap();
        assert_eq!(
            verbose,
            vec![
                TranscriptSpan {
                    start_ms: 250,
                    end_ms: 2500,
                    text: "Hello".into()
                },
                TranscriptSpan {
                    start_ms: 3000,
                    end_ms: 4125,
                    text: "world".into()
                },
            ]
        );

        let simple = parse_http_speech_json(p, r#"{"text":"  Quarterly forecast  "}"#).unwrap();
        assert_eq!(
            simple,
            vec![TranscriptSpan {
                start_ms: 0,
                end_ms: 0,
                text: "Quarterly forecast".into()
            }]
        );

        let silent = parse_http_speech_json(p, r#"{"text":"[BLANK_AUDIO]"}"#).unwrap();
        assert!(silent.is_empty());

        // Empty segments/spans/transcription arrays fall back to non-empty `text`, while
        // empty arrays without text still succeed as silence.
        let empty_segments_with_text =
            parse_http_speech_json(p, r#"{"text":"Quarterly forecast","segments":[]}"#).unwrap();
        assert_eq!(
            empty_segments_with_text,
            vec![TranscriptSpan {
                start_ms: 0,
                end_ms: 0,
                text: "Quarterly forecast".into()
            }]
        );
        assert!(
            parse_http_speech_json(p, r#"{"segments":[]}"#)
                .unwrap()
                .is_empty()
        );
        assert!(
            parse_http_speech_json(p, r#"{"segments":[],"text":""}"#)
                .unwrap()
                .is_empty()
        );
        let empty_spans_with_text =
            parse_http_speech_json(p, r#"{"spans":[],"text":"Fallback span text"}"#).unwrap();
        assert_eq!(empty_spans_with_text.len(), 1);
        assert_eq!(empty_spans_with_text[0].text, "Fallback span text");

        let whisper = parse_http_speech_json(
            p,
            r#"{"transcription":[{"offsets":{"from":100,"to":900},"text":"Hi"}]}"#,
        )
        .unwrap();
        assert_eq!(whisper[0].start_ms, 100);
        assert_eq!(whisper[0].end_ms, 900);

        // Inverted millisecond timestamps normalize `end_ms` to at least `start_ms`.
        let inverted =
            parse_http_speech_json(p, r#"[{"start_ms":500,"end_ms":200,"text":"ok"}]"#).unwrap();
        assert_eq!(inverted[0].start_ms, 500);
        assert_eq!(inverted[0].end_ms, 500);

        // Negative or absurd millisecond/float timestamps are rejected across every shape.
        assert!(
            parse_http_speech_json(p, r#"{"segments":[{"start":-1.0,"end":1.0,"text":"x"}]}"#)
                .is_err()
        );
        assert!(
            parse_http_speech_json(
                p,
                r#"{"segments":[{"start_ms":-1,"end_ms":100,"text":"x"}]}"#
            )
            .is_err()
        );
        assert!(
            parse_http_speech_json(p, r#"{"spans":[{"start_ms":-5,"end_ms":100,"text":"x"}]}"#)
                .is_err()
        );
        assert!(
            parse_http_speech_json(p, r#"[{"start_ms":0,"end_ms":999999999999999,"text":"x"}]"#)
                .is_err()
        );
        assert!(
            parse_http_speech_json(
                p,
                r#"{"transcription":[{"offsets":{"from":-10,"to":100},"text":"x"}]}"#
            )
            .is_err()
        );
        assert!(parse_http_speech_json(p, r#"{"segments":[{"text":"missing times"}]}"#).is_err());
        assert!(parse_http_speech_json(p, r#"{"unrelated":true}"#).is_err());
        assert!(parse_http_speech_json(p, "").is_err());
    }

    #[test]
    fn synthetic_wav_and_multipart_body_are_well_formed() {
        let wav = synthetic_silent_wav_1000ms();
        assert_eq!(&wav[..4], b"RIFF");
        assert_eq!(&wav[8..12], b"WAVE");
        assert_eq!(wav.len(), 44 + 32_000);

        let body = build_transcription_multipart("test-bound", &wav, Some("whisper-1"));
        let body_str = String::from_utf8_lossy(&body);
        assert!(body_str.contains("filename=\"audio.wav\""));
        assert!(body_str.contains("name=\"response_format\"\r\n\r\nverbose_json"));
        assert!(body_str.contains("name=\"model\"\r\n\r\nwhisper-1"));
        assert!(body_str.ends_with("--test-bound--\r\n"));
    }
}
