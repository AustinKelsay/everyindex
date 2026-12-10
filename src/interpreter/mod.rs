//! Interpreters extract structured Interpretations from Items and Segments locally.

pub mod caption;
pub mod clipstral;
pub mod decision;
pub mod ocr;
pub mod pdf;
pub mod rerank;
pub mod semantic;
pub use rerank::{
    DEFAULT_RERANK_MODEL, RERANK_FETCH_TIMEOUT, RERANK_MODEL_DOWNLOAD_MB, RERANK_MODEL_REVISION,
    RerankInterpreter, RerankSubprocessInterpreter, fetch_rerank_model,
    fetch_rerank_model_with_timeout, helper_platform_supported, rerank_model_cached,
};
pub mod speech;
pub mod text;
pub mod video;
pub mod visual;

pub use caption::{
    CAPTION_IMAGE_MAX_DIM, CAPTION_MODEL_DOWNLOAD_MB, CAPTION_PIPELINE_VERSION, CAPTION_PROMPT,
    CaptionInterpreter, DEFAULT_CAPTION_MODEL, OllamaCaptionInterpreter, caption_model_installed,
    fetch_caption_model, ollama_installed_models,
};
pub use clipstral::{
    ClipstralSubprocessInterpreter, DEFAULT_CLIPSTRAL_MODEL, DEFAULT_CLIPSTRAL_PRESET,
};
pub use decision::{
    DEFAULT_CLEF_MODEL, DEFAULT_DECISION_SCHEMA_VERSION, DEFAULT_OLLAMA_URL, DecisionImage,
    DecisionInput, DecisionInterpreter, DecisionQuestion, DecisionQuestionKind, DecisionResult,
    OllamaClefInterpreter, validate_decision_results,
};
pub use ocr::AppleVisionOcrInterpreter;
pub use pdf::PdftotextInterpreter;
pub use semantic::{
    CAPTION_CHUNK_BASE, CHUNK_CHARS, CHUNK_OVERLAP_CHARS, DEFAULT_SEMANTIC_MODEL, HEAD_TEXT_CHARS,
    MAX_CHUNKS_PER_ITEM, OllamaTextEmbeddingInterpreter, TEXT_CHUNKING_VERSION, TEXT_EMBEDDING_DIM,
    TextEmbeddingInterpreter, chunk_text_for_embedding, head_entry_text, normalize_text_embedding,
};
pub use speech::{
    AlignedSegmentTranscript, CommandSpeechInterpreter, DEFAULT_WHISPER_BIN, ExtractedAudio,
    SpeechInterpreter, TranscriptSpan, WhisperCliSpeechInterpreter, align_transcript_to_segments,
    extract_audio_wav, probe_has_audio_stream,
};
pub use text::PlainTextInterpreter;
pub use video::{
    DEFAULT_DECISION_IMAGE_MAX_DIM, DEFAULT_KEYFRAME_MAX_DIM, DEFAULT_VIDEO_SEGMENT_WINDOW_MS,
    ExtractedKeyframe, MAX_KEYFRAME_MAX_DIM, MAX_SEGMENT_SAMPLE_FRAMES,
    MAX_VIDEO_SEGMENT_WINDOW_MS, MediaProbe, SampledFrames, VideoSegmentSpec,
    clamp_segment_window_ms, encode_base64, extract_keyframe_jpeg, plan_segments,
    probe_duration_ms, probe_has_video_stream, probe_image_dimensions, probe_media,
    render_bounded_image_jpeg, sample_segment_frames, slice_video_segments,
};
pub use visual::{
    CLIPSTRAL_EMBEDDING_DIM, VisualEmbeddingInterpreter, embedding_to_le_bytes,
    l2_normalize_embedding,
};

use crate::connector::ItemMediaKind;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::path::Path;
use std::sync::Arc;
use thiserror::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InterpretationKind {
    Text,
    PdfText,
    Ocr,
    Transcript,
    LocatorSummary,
    /// A local vision model's description of a video keyframe (`--captions`, ADR 0016).
    Caption,
}

impl InterpretationKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            InterpretationKind::Text => "text",
            InterpretationKind::PdfText => "pdf_text",
            InterpretationKind::Ocr => "ocr",
            InterpretationKind::Transcript => "transcript",
            InterpretationKind::LocatorSummary => "locator_summary",
            InterpretationKind::Caption => "caption",
        }
    }
}

impl fmt::Display for InterpretationKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Interpretation {
    pub interpreter_name: String,
    pub interpreter_version: String,
    pub kind: InterpretationKind,
    pub content: String,
}

#[derive(Debug, Error)]
pub enum InterpreterError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("pdf extraction failed for '{path}': {message}")]
    PdfExtraction { path: String, message: String },
    #[error("ocr failed for '{path}': {message}")]
    OcrFailed { path: String, message: String },
    #[error("video processing failed for '{path}': {message}")]
    VideoProcessing { path: String, message: String },
    #[error("visual embedding failed: {message}")]
    VisualEmbedding { message: String },
    #[error("caption failed: {message}")]
    Caption { message: String },
    /// The caption backend is unreachable or the model is missing; callers stop the pass.
    #[error("caption backend unavailable: {message}")]
    CaptionUnavailable { message: String },
    #[error("local reranking failed: {message}")]
    Rerank { message: String },
    #[error("text embedding failed: {message}")]
    TextEmbedding { message: String },
    /// The embedding backend is unreachable or the model is missing; callers stop the pass.
    #[error("text embedding backend unavailable: {message}")]
    TextEmbeddingUnavailable { message: String },
    #[error("speech transcription failed for '{path}': {message}")]
    SpeechTranscription { path: String, message: String },
    #[error("decision evaluation failed: {message}")]
    DecisionEvaluation { message: String },
    #[error("decision validation failed for '{question_key}': {message}")]
    DecisionValidation {
        question_key: String,
        message: String,
    },
}

pub trait OcrInterpreter: Send + Sync {
    fn name(&self) -> &str;
    fn version(&self) -> &str;
    fn extract_text(&self, path: &Path) -> Result<String, InterpreterError>;
}

pub trait PdfInterpreter: Send + Sync {
    fn name(&self) -> &str;
    fn version(&self) -> &str;
    fn extract_text(&self, path: &Path) -> Result<String, InterpreterError>;
}

pub struct InterpreterSuite {
    text: PlainTextInterpreter,
    ocr: Box<dyn OcrInterpreter>,
    pdf: Box<dyn PdfInterpreter>,
    visual: Option<Box<dyn VisualEmbeddingInterpreter>>,
    speech: Option<Box<dyn SpeechInterpreter>>,
    text_embedding: Option<Arc<dyn TextEmbeddingInterpreter>>,
    caption: Option<Box<dyn CaptionInterpreter>>,
    video_segment_window_ms: i64,
}

impl InterpreterSuite {
    pub fn native() -> Self {
        Self::new(
            Box::new(AppleVisionOcrInterpreter::new()),
            Box::new(PdftotextInterpreter::new()),
        )
    }

    pub fn new(ocr: Box<dyn OcrInterpreter>, pdf: Box<dyn PdfInterpreter>) -> Self {
        Self {
            text: PlainTextInterpreter::new(),
            ocr,
            pdf,
            visual: None,
            speech: None,
            text_embedding: None,
            caption: None,
            video_segment_window_ms: DEFAULT_VIDEO_SEGMENT_WINDOW_MS,
        }
    }

    pub fn ocr(&self) -> &dyn OcrInterpreter {
        self.ocr.as_ref()
    }

    pub fn pdf(&self) -> &dyn PdfInterpreter {
        self.pdf.as_ref()
    }

    pub fn with_visual(mut self, visual: Box<dyn VisualEmbeddingInterpreter>) -> Self {
        self.visual = Some(visual);
        self
    }

    pub fn visual(&self) -> Option<&dyn VisualEmbeddingInterpreter> {
        self.visual.as_deref()
    }

    pub fn with_speech(mut self, speech: Box<dyn SpeechInterpreter>) -> Self {
        self.speech = Some(speech);
        self
    }

    pub fn speech(&self) -> Option<&dyn SpeechInterpreter> {
        self.speech.as_deref()
    }

    /// Enables the opt-in `caption` stage (`--captions`, ADR 0016).
    pub fn with_caption(mut self, caption: Box<dyn CaptionInterpreter>) -> Self {
        self.caption = Some(caption);
        self
    }

    pub fn caption(&self) -> Option<&dyn CaptionInterpreter> {
        self.caption.as_deref()
    }

    /// Enables the opt-in `text_embedding` stage (`--semantic`).
    pub fn with_text_embedding(mut self, text: Box<dyn TextEmbeddingInterpreter>) -> Self {
        self.text_embedding = Some(Arc::from(text));
        self
    }

    pub fn text_embedding(&self) -> Option<&dyn TextEmbeddingInterpreter> {
        self.text_embedding.as_deref()
    }

    /// A shared handle to the `text_embedding` Interpreter, for wiring the same embedder
    /// into query-time search (`Catalog::with_text_interpreter`).
    pub fn shared_text_embedding(&self) -> Option<Arc<dyn TextEmbeddingInterpreter>> {
        self.text_embedding.clone()
    }

    pub fn with_video_segment_window_ms(mut self, window_ms: i64) -> Self {
        self.video_segment_window_ms = clamp_segment_window_ms(window_ms);
        self
    }

    pub fn video_segment_window_ms(&self) -> i64 {
        self.video_segment_window_ms
    }

    pub fn slice_video(&self, path: &Path) -> Result<Vec<VideoSegmentSpec>, InterpreterError> {
        slice_video_segments(path, self.video_segment_window_ms)
    }

    pub fn interpret(
        &self,
        path: &Path,
        media_kind: ItemMediaKind,
    ) -> Result<Option<Interpretation>, InterpreterError> {
        match media_kind {
            ItemMediaKind::Text => {
                let content = self.text.extract_text(path)?;
                Ok(Some(Interpretation {
                    interpreter_name: self.text.name().to_string(),
                    interpreter_version: self.text.version().to_string(),
                    kind: InterpretationKind::Text,
                    content,
                }))
            }
            ItemMediaKind::Pdf => {
                let content = self.pdf.extract_text(path)?;
                Ok(Some(Interpretation {
                    interpreter_name: self.pdf.name().to_string(),
                    interpreter_version: self.pdf.version().to_string(),
                    kind: InterpretationKind::PdfText,
                    content,
                }))
            }
            ItemMediaKind::Image => {
                let content = self.ocr.extract_text(path)?;
                Ok(Some(Interpretation {
                    interpreter_name: self.ocr.name().to_string(),
                    interpreter_version: self.ocr.version().to_string(),
                    kind: InterpretationKind::Ocr,
                    content,
                }))
            }
            ItemMediaKind::Video | ItemMediaKind::Audio => Ok(None),
        }
    }
}

/// Splits a shell-like command line string supporting single quotes, double quotes, and backslash escapes.
pub(crate) fn split_command_line(input: &str) -> std::result::Result<Vec<String>, String> {
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut chars = input.chars().peekable();

    while let Some(ch) = chars.next() {
        match ch {
            '\'' if !in_double => in_single = !in_single,
            '"' if !in_single => in_double = !in_double,
            '\\' if !in_single => {
                if let Some(next) = chars.next() {
                    current.push(next);
                }
            }
            c if c.is_whitespace() && !in_single && !in_double => {
                if !current.is_empty() {
                    parts.push(std::mem::take(&mut current));
                }
            }
            c => current.push(c),
        }
    }

    if in_single || in_double {
        return Err(format!("unterminated quote in command: {input}"));
    }
    if !current.is_empty() {
        parts.push(current);
    }
    Ok(parts)
}
