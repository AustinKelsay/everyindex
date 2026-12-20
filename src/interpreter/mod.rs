//! Interpreters extract structured Interpretations from Items and Segments locally.

pub mod clipstral;
pub mod decision;
pub mod document;
mod local_http;
pub use local_http::{local_model_url, probe_ollama_models};
pub(crate) mod markdown;
pub mod ocr;
pub mod pdf;
pub mod rerank;
pub mod semantic;
pub use rerank::{
    DEFAULT_RERANK_MODEL, DEFAULT_VISUAL_RERANK_MODEL, HttpRerankInterpreter, RERANK_FETCH_TIMEOUT,
    RERANK_MODEL_DOWNLOAD_MB, RERANK_MODEL_REVISION, RerankInterpreter,
    RerankSubprocessInterpreter, VISUAL_RERANK_MODEL_DOWNLOAD_MB, VISUAL_RERANK_MODEL_REVISION,
    fetch_rerank_model, fetch_rerank_model_with_timeout, fetch_visual_rerank_model,
    helper_platform_supported, rerank_model_cached, visual_rerank_model_cached,
};
pub mod speech;
pub mod text;
pub mod video;
pub mod visual;
#[cfg(unix)]
pub mod warm_helper;

pub use crate::subprocess::{BinaryProbeOutcome, probe_binary_with_timeout};
pub use clipstral::{
    ClipstralSubprocessInterpreter, DEFAULT_CLIPSTRAL_MODEL, DEFAULT_CLIPSTRAL_PRESET,
};
pub use decision::{
    DEFAULT_CLEF_MODEL, DEFAULT_DECISION_SCHEMA_VERSION, DEFAULT_OLLAMA_URL, DecisionImage,
    DecisionInput, DecisionInterpreter, DecisionQuestion, DecisionQuestionKind, DecisionResult,
    HttpDecisionInterpreter, MAX_DECISION_IMAGE_BYTES, OllamaClefInterpreter,
    validate_decision_results, validate_triage_model,
};
pub use document::{DocumentFormat, DocumentInterpreter};
pub use ocr::{
    AppleVisionOcrInterpreter, DEFAULT_TESSERACT_BIN, DEFAULT_TESSERACT_LANG,
    TesseractOcrInterpreter, validate_tesseract_lang,
};
pub use pdf::{MAX_PDF_OCR_PAGES, PdfPageRenderer, PdftoppmRenderer, PdftotextInterpreter};
pub use semantic::{
    CHUNK_CHARS, CHUNK_OVERLAP_CHARS, DEFAULT_SEMANTIC_MODEL, HEAD_TEXT_CHARS, MAX_CHUNKS_PER_ITEM,
    OllamaTextEmbeddingInterpreter, OpenAiTextEmbeddingInterpreter, TEXT_CHUNKING_VERSION,
    TEXT_EMBEDDING_DIM, TextEmbeddingInterpreter, chunk_text_for_embedding, head_entry_text,
    normalize_text_embedding,
};
pub use speech::{
    AlignedSegmentTranscript, CommandSpeechInterpreter, DEFAULT_WHISPER_BIN, ExtractedAudio,
    HttpSpeechInterpreter, MAX_SPEECH_AUDIO_BYTES, SpeechInterpreter, TranscriptSpan,
    WhisperCliSpeechInterpreter, align_transcript_to_segments, extract_audio_wav,
    probe_has_audio_stream, validate_speech_model,
};
pub use text::PlainTextInterpreter;
pub use video::{
    DEFAULT_DECISION_IMAGE_MAX_DIM, DEFAULT_KEYFRAME_MAX_DIM, DEFAULT_VIDEO_SEGMENT_WINDOW_MS,
    ExifMetadata, ExtractedKeyframe, MAX_KEYFRAME_MAX_DIM, MAX_SEGMENT_SAMPLE_FRAMES,
    MAX_VIDEO_SEGMENT_WINDOW_MS, MediaProbe, SampledFrames, VideoSegmentSpec,
    clamp_segment_window_ms, days_from_civil, days_in_month, encode_base64, extract_keyframe_jpeg,
    is_leap_year, parse_exif_metadata, parse_iso6709_coords, parse_iso8601_to_unix_ns,
    plan_segments, probe_has_video_stream, probe_image_dimensions, probe_image_exif, probe_media,
    render_bounded_image_jpeg, sample_segment_frames, slice_video_segments,
};
pub use visual::{
    CLIPSTRAL_EMBEDDING_DIM, HttpVisualEmbeddingInterpreter, MAX_VIDEO_BATCH_IMAGE_BYTES,
    MAX_VISUAL_IMAGE_BYTES, VisualEmbeddingInterpreter, embedding_to_le_bytes,
    l2_normalize_embedding, validate_visual_model,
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
    DocumentText,
    Markdown,
    PdfText,
    Ocr,
    Transcript,
    LocatorSummary,
}

impl InterpretationKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            InterpretationKind::Text => "text",
            InterpretationKind::DocumentText => "document_text",
            InterpretationKind::Markdown => "markdown",
            InterpretationKind::PdfText => "pdf_text",
            InterpretationKind::Ocr => "ocr",
            InterpretationKind::Transcript => "transcript",
            InterpretationKind::LocatorSummary => "locator_summary",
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
    #[error("document extraction failed for '{path}': {message}")]
    DocumentExtraction { path: String, message: String },
    #[error("ocr failed for '{path}': {message}")]
    OcrFailed { path: String, message: String },
    #[error("video processing failed for '{path}': {message}")]
    VideoProcessing { path: String, message: String },
    #[error("visual embedding failed: {message}")]
    VisualEmbedding { message: String },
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
    /// An unavailable platform adapter must not block other stages or record a completed run.
    fn available(&self) -> bool {
        true
    }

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
    document: DocumentInterpreter,
    ocr: Box<dyn OcrInterpreter>,
    pdf: Box<dyn PdfInterpreter>,
    pdf_renderer: Option<Box<dyn PdfPageRenderer>>,
    visual: Option<Box<dyn VisualEmbeddingInterpreter>>,
    speech: Option<Box<dyn SpeechInterpreter>>,
    text_embedding: Option<Arc<dyn TextEmbeddingInterpreter>>,
    video_segment_window_ms: i64,
}

impl InterpreterSuite {
    pub fn native() -> Self {
        #[cfg(target_os = "macos")]
        let ocr: Box<dyn OcrInterpreter> = Box::new(AppleVisionOcrInterpreter::new());
        #[cfg(not(target_os = "macos"))]
        let ocr: Box<dyn OcrInterpreter> = Box::new(TesseractOcrInterpreter::from_env());

        Self::new(ocr, Box::new(PdftotextInterpreter::new()))
            .with_pdf_page_renderer(Box::new(PdftoppmRenderer::new()))
    }

    pub fn new(ocr: Box<dyn OcrInterpreter>, pdf: Box<dyn PdfInterpreter>) -> Self {
        Self {
            text: PlainTextInterpreter::new(),
            document: DocumentInterpreter::new(),
            ocr,
            pdf,
            pdf_renderer: None,
            visual: None,
            speech: None,
            text_embedding: None,
            video_segment_window_ms: DEFAULT_VIDEO_SEGMENT_WINDOW_MS,
        }
    }

    pub fn document(&self) -> &DocumentInterpreter {
        &self.document
    }

    pub fn ocr(&self) -> &dyn OcrInterpreter {
        self.ocr.as_ref()
    }

    pub fn pdf(&self) -> &dyn PdfInterpreter {
        self.pdf.as_ref()
    }

    pub fn with_ocr(mut self, ocr: Box<dyn OcrInterpreter>) -> Self {
        self.ocr = ocr;
        self
    }

    pub fn with_pdf_page_renderer(mut self, renderer: Box<dyn PdfPageRenderer>) -> Self {
        self.pdf_renderer = Some(renderer);
        self
    }

    pub fn pdf_renderer(&self) -> Option<&dyn PdfPageRenderer> {
        self.pdf_renderer.as_deref()
    }

    /// True iff both OCR and a PDF page renderer are available for scanned-PDF OCR fallback.
    pub fn pdf_ocr_available(&self) -> bool {
        self.ocr.available() && self.pdf_renderer.as_ref().is_some_and(|r| r.available())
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
        self.interpret_with_document_format(path, media_kind, None)
    }

    pub fn interpret_with_document_format(
        &self,
        path: &Path,
        media_kind: ItemMediaKind,
        document_format: Option<DocumentFormat>,
    ) -> Result<Option<Interpretation>, InterpreterError> {
        match media_kind {
            ItemMediaKind::Text => {
                if let Some(format) = document::resolve_format_for_text_item(path, document_format)
                {
                    let content = self.document.extract_text(path, format)?;
                    Ok(Some(Interpretation {
                        interpreter_name: self.document.name().to_string(),
                        interpreter_version: self.document.version().to_string(),
                        kind: InterpretationKind::DocumentText,
                        content,
                    }))
                } else {
                    let content = self.text.extract_text(path)?;
                    Ok(Some(Interpretation {
                        interpreter_name: self.text.name().to_string(),
                        interpreter_version: self.text.version().to_string(),
                        kind: InterpretationKind::Text,
                        content,
                    }))
                }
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
            ItemMediaKind::Image if !self.ocr.available() => Ok(None),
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
