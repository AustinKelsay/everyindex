//! `eidx` — the Owner/Agent command-line interface over the local Catalog.
//!
//! Thin clap front end split into focused submodules (`source`, `query`, `mcp`, `doctor`).
//! Everyindex never moves, renames, copies, or deletes files; all behavior lives
//! in the `everyindex` library.

mod config;
mod directory;
mod doctor;
mod executor;
mod maintenance;
mod mcp;
mod peer;
mod query;
mod query_log;
mod service;
mod setup;
mod source;

use clap::{Args, CommandFactory, Parser, Subcommand, ValueEnum};
use everyindex::catalog::{
    Catalog, DEFAULT_MAX_SNIPPET_CHARS, DEFAULT_PEEK_KEYFRAME_MAX_DIM, DEFAULT_PEEK_MAX_CHARS,
    DEFAULT_SEARCH_LIMIT,
};
use everyindex::connector::SourceKind;
use everyindex::interpreter::{
    ClipstralSubprocessInterpreter, CommandSpeechInterpreter, DEFAULT_CLEF_MODEL,
    DEFAULT_CLIPSTRAL_MODEL, DEFAULT_DECISION_SCHEMA_VERSION, DEFAULT_OLLAMA_URL,
    DEFAULT_SEMANTIC_MODEL, DEFAULT_VIDEO_SEGMENT_WINDOW_MS, DEFAULT_WHISPER_BIN,
    DecisionInterpreter, HttpDecisionInterpreter, HttpSpeechInterpreter,
    HttpVisualEmbeddingInterpreter, InterpreterError, InterpreterSuite, OllamaClefInterpreter,
    OllamaTextEmbeddingInterpreter, OpenAiTextEmbeddingInterpreter, SpeechInterpreter,
    TextEmbeddingInterpreter, VisualEmbeddingInterpreter, WhisperCliSpeechInterpreter,
};
use everyindex::launchd::DEFAULT_LAUNCHD_INTERVAL_SECS;
use everyindex::systemd::DEFAULT_SYSTEMD_INTERVAL_SECS;
use std::path::{Path, PathBuf};

pub type CliResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

#[derive(Debug, Parser)]
#[command(
    name = "eidx",
    version,
    about = "Everyindex: local, private, read-only, agent-first multimodal index"
)]
pub struct Cli {
    /// Path to the local configuration file (default: ~/.config/everyindex/config.toml)
    #[arg(long, global = true, env = "EIDX_CONFIG")]
    pub config: Option<PathBuf>,

    /// Ignore the local configuration file (also EIDX_NO_CONFIG=1)
    #[arg(
        long,
        global = true,
        env = "EIDX_NO_CONFIG",
        num_args = 0..=1,
        require_equals = true,
        default_missing_value = "true",
        value_parser = clap::builder::BoolishValueParser::new()
    )]
    pub no_config: Option<bool>,

    /// Path to the local SQLite Catalog file
    #[arg(long, global = true, env = "EIDX_CATALOG")]
    pub catalog: Option<PathBuf>,

    /// Include local Distill sessions for this provider. Use local only for a non-model reader.
    /// For MCP pass this flag explicitly. The environment applies to direct search and peek.
    #[arg(long, global = true, env = "EIDX_DISTILL_PROVIDER")]
    pub distill_provider: Option<String>,
    /// Actual model reading Distill sessions, when known
    #[arg(long, global = true, env = "EIDX_DISTILL_MODEL")]
    pub distill_model: Option<String>,
    /// Distill executable (consulted only when a provider is configured)
    #[arg(
        long,
        global = true,
        env = "EIDX_DISTILL_BIN",
        default_value = "distill"
    )]
    pub distill_bin: PathBuf,
    /// Exclude sessions, overriding EIDX_DISTILL_PROVIDER
    #[arg(long, global = true)]
    pub no_distill: bool,

    /// Emit machine-readable JSON output
    #[arg(long, global = true)]
    pub json: bool,

    /// Enable the local Clipstral MLX visual embedding helper for images and video Segments
    #[arg(long, global = true, env = "EIDX_VISUAL")]
    pub visual: bool,

    /// Turn off local visual embeddings (overrides --visual, EIDX_VISUAL, and config.toml visual settings)
    #[arg(long, global = true)]
    pub no_visual: bool,

    /// Local OpenAI-compatible multimodal visual embeddings URL (loopback only, default path
    /// /v1/embeddings). Overrides --clipstral-cmd and the Apple Silicon MLX helper. Requires a
    /// 1024-dimensional text+image model.
    #[arg(long, global = true, env = "EIDX_VISUAL_URL", hide_env_values = true)]
    pub visual_url: Option<String>,

    /// Optional model name sent to --visual-url
    #[arg(long, global = true, env = "EIDX_VISUAL_MODEL", hide_env_values = true)]
    pub visual_model: Option<String>,

    /// Custom command line launching a Clipstral NDJSON helper (implies --visual)
    #[arg(long, global = true, env = "EIDX_CLIPSTRAL_CMD")]
    pub clipstral_cmd: Option<String>,

    /// Path to the disposable Python Clipstral helper script (default: helpers/clipstral/clipstral_embed.py)
    #[arg(long, global = true, env = "EIDX_CLIPSTRAL_HELPER")]
    pub clipstral_helper: Option<PathBuf>,

    /// Clipstral MLX model ID or local path
    #[arg(
        long,
        global = true,
        env = "EIDX_CLIPSTRAL_MODEL",
        default_value = DEFAULT_CLIPSTRAL_MODEL
    )]
    pub clipstral_model: String,

    /// Clipstral MLX weight preset (e.g. 4bit, 6bit, 8bit, fp16)
    #[arg(long, global = true, env = "EIDX_CLIPSTRAL_PRESET")]
    pub clipstral_preset: Option<String>,

    /// Local OpenAI-compatible speech-to-text URL (loopback only, default path
    /// /v1/audio/transcriptions). Overrides --speech-cmd and --whisper-model.
    #[arg(long, global = true, env = "EIDX_SPEECH_URL", hide_env_values = true)]
    pub speech_url: Option<String>,

    /// Optional model name sent to --speech-url
    #[arg(long, global = true, env = "EIDX_SPEECH_MODEL", hide_env_values = true)]
    pub speech_model: Option<String>,

    /// Custom local command line launching a speech-to-text transcriber emitting JSON spans on stdout
    #[arg(long, global = true, env = "EIDX_SPEECH_CMD")]
    pub speech_cmd: Option<String>,

    /// Path to a local whisper.cpp GGML model file for on-host speech transcription via whisper-cli
    #[arg(long, global = true, env = "EIDX_WHISPER_MODEL")]
    pub whisper_model: Option<PathBuf>,

    /// Path or executable name for local whisper-cli
    #[arg(
        long,
        global = true,
        env = "EIDX_WHISPER_BIN",
        default_value = DEFAULT_WHISPER_BIN
    )]
    pub whisper_bin: PathBuf,

    /// Base URL for local Ollama server hosting Clef (/v1/systemone)
    #[arg(
        long,
        global = true,
        env = "EIDX_OLLAMA_URL",
        default_value = DEFAULT_OLLAMA_URL
    )]
    pub ollama_url: String,

    /// Clef Decision model name in Ollama (default: clef-flash 9B; e.g. clef 27B)
    #[arg(
        long,
        global = true,
        env = "EIDX_CLEF_MODEL",
        default_value = DEFAULT_CLEF_MODEL
    )]
    pub clef_model: String,

    /// Local OpenAI-compatible triage / Decision server URL (loopback only; root defaults to
    /// /v1/chat/completions; /v1/systemone uses System One JSON). Overrides Ollama Clef for
    /// `eidx triage` and MCP triage.
    #[arg(long, global = true, env = "EIDX_TRIAGE_URL", hide_env_values = true)]
    pub triage_url: Option<String>,

    /// Optional model name sent to --triage-url
    #[arg(long, global = true, env = "EIDX_TRIAGE_MODEL", hide_env_values = true)]
    pub triage_model: Option<String>,

    /// Local semantic (dense text) search, on by default: Sync embeds stored text with a local
    /// Ollama model (`ollama pull qwen3-embedding:0.6b`) and `search` fuses dense matches in.
    /// Without that model, Sync skips the step and search stays lexical + visual.
    /// Turn it off with --no-semantic, --semantic=false, or EIDX_SEMANTIC=0.
    #[arg(
        long,
        global = true,
        env = "EIDX_SEMANTIC",
        num_args = 0..=1,
        require_equals = true,
        default_missing_value = "true",
        value_parser = clap::builder::BoolishValueParser::new()
    )]
    pub semantic: Option<bool>,

    /// Rerank top Matches with --rerank-url, EIDX_RERANK_CMD, or the cached Apple Silicon
    /// MLX model, in that order. Search never downloads a model.
    /// Turn it off with --no-rerank, --rerank=false, or EIDX_RERANK=0.
    #[arg(
        long,
        global = true,
        env = "EIDX_RERANK",
        num_args = 0..=1,
        require_equals = true,
        default_missing_value = "true",
        value_parser = clap::builder::BoolishValueParser::new()
    )]
    pub rerank: Option<bool>,

    /// Turn off local reranking (same as EIDX_RERANK=0)
    #[arg(long, global = true)]
    pub no_rerank: bool,

    /// Opt in to a local log of your searches and peeks (ADR 0015): one JSON line per event in
    /// `query_log.jsonl` beside the Catalog, mode 0600, query text and result ids only, never
    /// snippets, contents, or paths. Nothing leaves this machine. Off by default; set
    /// EIDX_QUERY_LOG=1 to turn it on, and `eidx query-log clear` deletes it.
    #[arg(
        long,
        global = true,
        env = "EIDX_QUERY_LOG",
        num_args = 0..=1,
        require_equals = true,
        default_missing_value = "true",
        value_parser = clap::builder::BoolishValueParser::new()
    )]
    pub query_log: Option<bool>,

    /// Local HTTP text reranker (loopback only). Root URLs use /v1/rerank with documents.
    /// Use /rerank for TEI with texts. Skips all MLX reranker downloads.
    #[arg(long, global = true, env = "EIDX_RERANK_URL", hide_env_values = true)]
    pub rerank_url: Option<String>,

    /// Optional model name sent to --rerank-url
    #[arg(long, global = true, env = "EIDX_RERANK_MODEL", hide_env_values = true)]
    pub rerank_model: Option<String>,

    /// Path to the disposable local reranking Python helper
    #[arg(long, global = true, env = "EIDX_RERANK_HELPER")]
    pub rerank_helper: Option<PathBuf>,

    /// Turn off semantic search (same as EIDX_SEMANTIC=0)
    #[arg(long, global = true)]
    pub no_semantic: bool,

    /// Local OpenAI-compatible embeddings URL (loopback only, default path /v1/embeddings).
    /// Overrides Ollama for semantic search. Requires a 1024-dimensional model.
    #[arg(long, global = true, env = "EIDX_SEMANTIC_URL", hide_env_values = true)]
    pub semantic_url: Option<String>,

    /// Embedding model used by --semantic with Ollama or --semantic-url
    #[arg(
        long,
        global = true,
        env = "EIDX_SEMANTIC_MODEL",
        hide_env_values = true,
        default_value = DEFAULT_SEMANTIC_MODEL
    )]
    pub semantic_model: String,

    /// Path or executable name for local `rclone` binary used by `--kind rclone` Sources
    #[arg(long, global = true, env = "EIDX_RCLONE_BIN")]
    pub rclone_bin: Option<PathBuf>,

    /// Path or executable name for local `tesseract` binary (default OCR on non-macOS; opt-in on macOS)
    #[arg(long, global = true, env = "EIDX_TESSERACT_BIN")]
    pub tesseract_bin: Option<PathBuf>,

    /// Tesseract OCR language tag (e.g. `eng`, `eng+deu`, `chi_sim`; default `eng`)
    #[arg(long, global = true, env = "EIDX_TESSERACT_LANG")]
    pub tesseract_lang: Option<String>,

    #[arg(skip)]
    pub config_status: Option<everyindex::config::ConfigLoadStatus>,

    #[arg(skip)]
    pub config_explicit_path: Option<PathBuf>,

    #[arg(skip)]
    pub config_target_path: Option<PathBuf>,

    #[arg(skip)]
    pub config_explicit_disabled: bool,

    #[arg(skip)]
    pub config_no_config_cli: bool,

    #[arg(skip)]
    pub visual_disabled_by_config: bool,

    #[arg(skip)]
    pub query_log_from_env: bool,

    #[arg(skip)]
    pub query_log_from_config: bool,

    #[arg(skip)]
    pub semantic_from_config: Option<bool>,

    #[arg(skip)]
    pub rerank_from_config: Option<bool>,

    #[command(subcommand)]
    pub command: Commands,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum CliSourceKind {
    #[value(name = "local", alias = "local-folder", alias = "local_folder")]
    Local,
    #[value(name = "icloud-drive", alias = "icloud_drive", alias = "icloud")]
    IcloudDrive,
    #[value(name = "apple-photos", alias = "apple_photos", alias = "photos")]
    ApplePhotos,
    #[value(
        name = "apple-messages",
        alias = "apple_messages",
        alias = "messages",
        alias = "imessage"
    )]
    AppleMessages,
    #[value(name = "chat", hide = true)]
    Chat,
    #[value(name = "whatsapp", hide = true)]
    WhatsApp,
    #[value(name = "telegram", hide = true)]
    Telegram,
    #[value(name = "slack", hide = true)]
    Slack,
    #[value(name = "signal", hide = true)]
    Signal,
    #[value(name = "apple-mail", alias = "apple_mail", alias = "mail")]
    AppleMail,
    #[value(name = "thunderbird", hide = true)]
    Thunderbird,
    #[value(name = "mbox", hide = true)]
    Mbox,
    #[value(name = "maildir", hide = true)]
    Maildir,
    #[value(
        name = "contacts",
        alias = "apple-contacts",
        alias = "apple_contacts",
        alias = "vcard"
    )]
    Contacts,
    #[value(
        name = "calendar",
        alias = "apple-calendar",
        alias = "apple_calendar",
        alias = "ics"
    )]
    Calendar,
    #[value(
        name = "reminders",
        alias = "apple-reminders",
        alias = "apple_reminders",
        alias = "vtodo"
    )]
    Reminders,
    #[value(name = "apple-notes", alias = "apple_notes", alias = "notes")]
    AppleNotes,
    #[value(name = "kindle", hide = true)]
    Kindle,
    #[value(
        name = "apple-books",
        alias = "apple_books",
        alias = "books",
        hide = true
    )]
    AppleBooks,
    #[value(name = "highlights", hide = true)]
    Highlights,
    #[value(
        name = "apple-voice-memos",
        alias = "apple_voice_memos",
        alias = "voice-memos",
        alias = "voice_memos",
        alias = "voicememos"
    )]
    AppleVoiceMemos,
    #[value(name = "browser")]
    Browser,
    #[value(name = "bookmarks", hide = true)]
    Bookmarks,
    #[value(name = "raindrop", hide = true)]
    Raindrop,
    #[value(name = "pocket", hide = true)]
    Pocket,
    #[value(name = "instapaper", hide = true)]
    Instapaper,
    #[value(name = "safari", hide = true)]
    Safari,
    #[value(name = "ardia", hide = true)]
    Ardia,
    #[value(name = "arc", hide = true)]
    Arc,
    #[value(name = "dia", hide = true)]
    Dia,
    #[value(
        name = "chrome",
        alias = "google-chrome",
        alias = "google_chrome",
        hide = true
    )]
    Chrome,
    #[value(name = "brave", hide = true)]
    Brave,
    #[value(
        name = "edge",
        alias = "microsoft-edge",
        alias = "microsoft_edge",
        hide = true
    )]
    Edge,
    #[value(name = "vivaldi", hide = true)]
    Vivaldi,
    #[value(name = "chromium", hide = true)]
    Chromium,
    #[value(name = "firefox", hide = true)]
    Firefox,
    #[value(name = "zen", hide = true)]
    Zen,
    #[value(name = "rclone")]
    Rclone,
    Executor,
}

impl CliSourceKind {
    pub(crate) fn browser_family(self) -> Option<everyindex::connector::BrowserFamily> {
        use everyindex::connector::BrowserFamily;
        match self {
            Self::Safari => Some(BrowserFamily::Safari),
            Self::Ardia => Some(BrowserFamily::Ardia),
            Self::Arc => Some(BrowserFamily::Arc),
            Self::Dia => Some(BrowserFamily::Dia),
            Self::Chrome => Some(BrowserFamily::Chrome),
            Self::Brave => Some(BrowserFamily::Brave),
            Self::Edge => Some(BrowserFamily::Edge),
            Self::Vivaldi => Some(BrowserFamily::Vivaldi),
            Self::Chromium => Some(BrowserFamily::Chromium),
            Self::Firefox => Some(BrowserFamily::Firefox),
            Self::Zen => Some(BrowserFamily::Zen),
            _ => None,
        }
    }
}

impl From<CliSourceKind> for SourceKind {
    fn from(value: CliSourceKind) -> Self {
        match value {
            CliSourceKind::Local => SourceKind::LocalFolder,
            CliSourceKind::IcloudDrive => SourceKind::IcloudDrive,
            CliSourceKind::ApplePhotos => SourceKind::ApplePhotos,
            CliSourceKind::AppleMessages
            | CliSourceKind::Chat
            | CliSourceKind::WhatsApp
            | CliSourceKind::Telegram
            | CliSourceKind::Slack
            | CliSourceKind::Signal => SourceKind::AppleMessages,
            CliSourceKind::Calendar => SourceKind::Calendar,
            CliSourceKind::Reminders => SourceKind::Reminders,
            CliSourceKind::Contacts => SourceKind::Contacts,
            CliSourceKind::AppleMail
            | CliSourceKind::Thunderbird
            | CliSourceKind::Mbox
            | CliSourceKind::Maildir => SourceKind::AppleMail,
            CliSourceKind::AppleNotes
            | CliSourceKind::Kindle
            | CliSourceKind::AppleBooks
            | CliSourceKind::Highlights => SourceKind::AppleNotes,
            CliSourceKind::AppleVoiceMemos => SourceKind::AppleVoiceMemos,
            CliSourceKind::Browser
            | CliSourceKind::Bookmarks
            | CliSourceKind::Raindrop
            | CliSourceKind::Pocket
            | CliSourceKind::Instapaper
            | CliSourceKind::Safari
            | CliSourceKind::Ardia
            | CliSourceKind::Arc
            | CliSourceKind::Dia
            | CliSourceKind::Chrome
            | CliSourceKind::Brave
            | CliSourceKind::Edge
            | CliSourceKind::Vivaldi
            | CliSourceKind::Chromium
            | CliSourceKind::Firefox
            | CliSourceKind::Zen => SourceKind::Browser,
            CliSourceKind::Rclone => SourceKind::Rclone,
            CliSourceKind::Executor => SourceKind::Executor,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum CliDecisionKind {
    Noul,
    Choice,
    Score,
}

#[derive(Debug, Subcommand)]
pub enum Commands {
    /// Inspect or update the local owner-only configuration file (~/.config/everyindex/config.toml)
    Config {
        #[command(subcommand)]
        command: ConfigCommands,
    },
    /// Inspect or stop local MLX helpers without opening the Catalog
    Helper {
        #[command(subcommand)]
        command: HelperCommands,
    },
    /// Choose Sources and optional services, then review changes before applying
    Setup {
        /// Report local readiness and unchecked choices without prompts or changes
        #[arg(long)]
        dry_run: bool,
    },
    /// Manage read-only Tailnet search and Peek
    Peer {
        #[command(subcommand)]
        command: peer::PeerCommands,
    },
    /// Inspect Executor apps and their read-only data
    Executor {
        #[command(subcommand)]
        command: ExecutorCommands,
    },
    /// Read-only observed-facts exports for Directory
    Directory {
        #[command(subcommand)]
        command: directory::DirectoryCommands,
    },
    /// Manage registered Sources
    Source {
        #[command(subcommand)]
        command: SourceCommands,
    },
    /// Sync registered Sources incrementally into the local Catalog
    Sync {
        /// Sync only the named Source
        #[arg(long)]
        source: Option<String>,
        /// Video Segment window duration in seconds (default 15, max 60 matching Clipstral)
        #[arg(long)]
        segment_window_secs: Option<u64>,
        /// Skip scanning Sources: only run the --semantic text-embedding backfill from stored Interpretations
        #[arg(long)]
        no_scan: bool,
    },
    /// Keep the Catalog fresh: sync changed Sources within seconds via filesystem events (FSEvents), with a periodic full pass as fallback
    Watch {
        /// Watch only the named Source
        #[arg(long)]
        source: Option<String>,
        /// Seconds between full fallback passes (default: 300 with events, 60 with --poll; 0 disables the fallback with events)
        #[arg(long)]
        interval_secs: Option<u64>,
        /// Ignore filesystem events and sync every --interval-secs instead
        #[arg(long)]
        poll: bool,
        /// Quiet period in milliseconds after the last change before syncing a Source
        #[arg(long, default_value_t = 2000)]
        debounce_ms: u64,
        /// Video Segment window duration in seconds (default 15, max 60 matching Clipstral)
        #[arg(long)]
        segment_window_secs: Option<u64>,
        /// Optional maximum number of sync ticks to run before exiting (useful for scripts/tests)
        #[arg(long)]
        max_runs: Option<usize>,
    },
    /// Generate and manage a macOS LaunchAgent for automatic background Catalog sync
    Launchd {
        #[command(subcommand)]
        command: LaunchdCommands,
    },
    /// Generate and manage a Linux systemd --user timer for automatic background Catalog sync
    Systemd {
        #[command(subcommand)]
        command: SystemdCommands,
    },
    /// Search the Catalog and return compact Matches (lexical, hybrid RRF visual, reference image, or Decision filters)
    Search(SearchArgs),
    /// Inspect a single Match locator (or locator#start_ms-end_ms) with bounded excerpts, keyframe, or Decisions
    Peek(PeekArgs),
    /// Evaluate a typed Clef Decision question over Catalog Matches or a list of text messages
    Triage(TriageArgs),
    /// Run the standard MCP stdio server or print MCP client setup with the Privacy boundary notice
    Mcp {
        #[command(subcommand)]
        command: McpCommands,
    },
    /// Inspect local dependencies, model helper resolution, permissions, and Catalog health
    Doctor,
    /// Manage the opt-in local query log (ADR 0015)
    QueryLog {
        #[command(subcommand)]
        command: QueryLogCommands,
    },
    /// Mark which Match of your last logged search was the right one (`eidx mark 3`), or that none was (`eidx mark none`); needs the query log (ADR 0015)
    Mark(MarkArgs),
    /// Download the unified Apple Silicon MLX reranker (1.8 GB). Skipped with --rerank-url.
    FetchRerankModel {
        /// Legacy flag retained for compatibility with the unified model
        #[arg(long)]
        deep: bool,
    },
    /// Show Catalog totals and a per-Source breakdown (read-only; never creates a Catalog)
    Status,
    /// Reclaim Catalog space: optimize FTS5, VACUUM, and truncate the WAL (Source files are never touched)
    Compact,
    /// Print a shell completion script to stdout (e.g. `eidx completions zsh > ~/.zfunc/_eidx`)
    Completions {
        /// Target shell
        #[arg(value_enum)]
        shell: clap_complete::Shell,
    },
}

// Keep the existing aliases and shell completions for registered Sources. Distill
// is also a filter here but must never be registered as a folder through Sync.
fn search_kind_parser()
-> impl clap::builder::TypedValueParser<Value = everyindex::distill::SearchKind> {
    use clap::builder::{PossibleValue, PossibleValuesParser, TypedValueParser};
    let kinds = CliSourceKind::value_variants()
        .iter()
        .filter_map(ValueEnum::to_possible_value)
        .chain([PossibleValue::new("distill")]);
    PossibleValuesParser::new(kinds).try_map(|name: String| name.parse())
}

#[derive(Debug, Args)]
pub struct SearchArgs {
    /// Search only this Catalog (also EIDX_LOCAL_ONLY=1)
    #[arg(long, conflicts_with = "peer")]
    pub local_only: bool,
    /// Search only this registered peer
    #[arg(long)]
    pub peer: Option<String>,
    /// Natural-language search query text
    #[arg(required_unless_present_any = ["image", "decision", "source_kind", "from", "with", "kind", "has_audio", "format", "min_width", "min_height", "after", "before", "place"])]
    pub query: Option<String>,
    /// Reference image path for visual similarity search across Images and video Segments
    #[arg(long, conflicts_with = "query")]
    pub image: Option<PathBuf>,
    /// Restrict matches to a named Source
    #[arg(long)]
    pub source: Option<String>,
    /// Sender or Calendar organizer name or handle. Apple Messages returns the whole UTC chat day
    /// if they sent a message that day. Use "me" for outgoing messages.
    #[arg(long, value_name = "PERSON")]
    pub from: Option<String>,
    /// Sender, To/Cc recipient, chat member, Calendar organizer or attendee.
    /// With no query, list matching Items newest first.
    #[arg(long, value_name = "PERSON")]
    pub with: Option<String>,
    /// Search any of these Source kinds (e.g. mail, messages, calendar, reminders, notes, voicememos).
    /// Repeatable. With no query, lists matching Items newest first.
    /// Use distill for session-only text search with a configured reader.
    #[arg(long, value_parser = search_kind_parser(), ignore_case = true, value_delimiter = ',')]
    pub source_kind: Vec<everyindex::distill::SearchKind>,
    /// Filter matches by stored Decision (`key=outcome` or `key`); repeatable
    #[arg(long = "decision", value_name = "KEY[=OUTCOME]")]
    pub decision: Vec<String>,
    /// Minimum calibrated confidence threshold for `--decision` filters (0.0..=1.0)
    #[arg(long)]
    pub min_confidence: Option<f64>,
    /// Minimum numeric score threshold for `--decision` filters on score questions
    #[arg(long)]
    pub min_score: Option<f64>,
    /// Maximum number of Matches to return
    #[arg(long, default_value_t = DEFAULT_SEARCH_LIMIT)]
    pub limit: usize,
    /// Maximum snippet length in characters
    #[arg(long, default_value_t = DEFAULT_MAX_SNIPPET_CHARS)]
    pub max_snippet_chars: usize,
    /// Optional minimum cosine similarity floor for visual matches (default 0.18 for text queries, 0.0001 for --image)
    #[arg(long, allow_hyphen_values = true)]
    pub min_visual_similarity: Option<f32>,
    /// Include the reference image itself in `--image` similarity search results
    #[arg(long, default_value_t = false)]
    pub include_self: bool,
    /// Keep only Items of this media kind; repeatable. With no query, lists matching Items
    #[arg(long, value_enum)]
    pub kind: Vec<CliMediaKind>,
    /// Keep only files with (`--has-audio`) or without (`--has-audio=false`) an audio stream.
    /// Items whose sound is unknown (iCloud-only videos) match neither
    #[arg(
        long,
        value_name = "BOOL",
        num_args = 0..=1,
        require_equals = true,
        default_missing_value = "true",
        value_parser = clap::builder::BoolishValueParser::new()
    )]
    pub has_audio: Option<bool>,
    /// Keep only these file formats, as extensions (`jpeg`, `png`, `mov`, ...); repeatable or comma-separated
    #[arg(long, value_delimiter = ',')]
    pub format: Vec<String>,
    /// Minimum pixel width
    #[arg(long)]
    pub min_width: Option<u32>,
    /// Minimum pixel height
    #[arg(long)]
    pub min_height: Option<u32>,
    /// Keep only Items captured/modified at or after this date (e.g. `2025-03-01`, `March 2025`, `2025`, `last month`, `yesterday`)
    #[arg(long, value_name = "DATE")]
    pub after: Option<String>,
    /// Keep only Items captured/modified strictly before this date (e.g. `2025-04-01`, `April 2025`, `2026`)
    #[arg(long, value_name = "DATE")]
    pub before: Option<String>,
    /// Keep only Items whose offline-resolved place matches this location (e.g. `Austin`, `Tokyo`)
    #[arg(long, value_name = "PLACE")]
    pub place: Option<String>,
}

/// Item media kinds for `search --kind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum CliMediaKind {
    Image,
    Video,
    Audio,
    Pdf,
    Text,
}

impl From<CliMediaKind> for everyindex::connector::ItemMediaKind {
    fn from(kind: CliMediaKind) -> Self {
        use everyindex::connector::ItemMediaKind;
        match kind {
            CliMediaKind::Image => ItemMediaKind::Image,
            CliMediaKind::Video => ItemMediaKind::Video,
            CliMediaKind::Audio => ItemMediaKind::Audio,
            CliMediaKind::Pdf => ItemMediaKind::Pdf,
            CliMediaKind::Text => ItemMediaKind::Text,
        }
    }
}

#[derive(Debug, Args)]
pub struct PeekArgs {
    /// Item locator or Segment timestamp locator (path or path#start_ms-end_ms)
    pub locator: String,
    /// Explicit Segment ID to inspect on a video Item
    #[arg(long)]
    pub segment: Option<i64>,
    /// Extract a bounded representative JPEG keyframe for a video Segment or Image
    #[arg(long)]
    pub keyframe: bool,
    /// Return a bounded, paginated speech transcript window for an audio or video Match
    #[arg(long)]
    pub transcript: bool,
    /// Include stored versioned Decisions for this Item or Segment
    #[arg(long)]
    pub decisions: bool,
    /// Maximum width/height in pixels for extracted keyframes
    #[arg(long, default_value_t = DEFAULT_PEEK_KEYFRAME_MAX_DIM)]
    pub keyframe_max_dim: u32,
    /// Maximum excerpt characters to return per Interpretation
    #[arg(long, default_value_t = DEFAULT_PEEK_MAX_CHARS)]
    pub max_chars: usize,
    /// Character offset into each Interpretation
    #[arg(long, default_value_t = 0)]
    pub offset: usize,
}

#[derive(Debug, Args)]
pub struct TriageArgs {
    /// Search query selecting Catalog Matches to triage
    #[arg(long)]
    pub query: Option<String>,
    /// Restrict Catalog triage to a named Source
    #[arg(long)]
    pub source: Option<String>,
    /// Explicit Item or Segment locator(s) to triage; repeatable
    #[arg(long = "locator")]
    pub locators: Vec<String>,
    /// Triage all active Items in the Catalog (or `--source`)
    #[arg(long)]
    pub all: bool,
    /// Path to JSONL or plain-line text messages to triage (`-` for stdin)
    #[arg(long, conflicts_with_all = ["query", "locators", "all"])]
    pub messages: Option<String>,
    /// Question key (e.g. `clutter`, `bucket`, `urgency`)
    #[arg(long)]
    pub question: String,
    /// Instructions describing the typed Decision question
    #[arg(long)]
    pub instructions: String,
    /// Question kind: noul (yes/no), choice, or score
    #[arg(long, value_enum, default_value_t = CliDecisionKind::Noul)]
    pub kind: CliDecisionKind,
    /// Allowed option for `--kind choice` (repeat at least twice)
    #[arg(long = "option")]
    pub options: Vec<String>,
    /// Minimum numeric bound for `--kind score`
    #[arg(long, default_value_t = 0.0)]
    pub min: f64,
    /// Maximum numeric bound for `--kind score`
    #[arg(long, default_value_t = 10.0)]
    pub max: f64,
    /// Schema version tag stored alongside persisted Decisions
    #[arg(long, default_value = DEFAULT_DECISION_SCHEMA_VERSION)]
    pub schema_version: String,
    /// Filter triage output to candidates matching this Decision outcome (e.g. `yes`)
    #[arg(long)]
    pub expect: Option<String>,
    /// Minimum calibrated confidence threshold for selected candidates (0.0..=1.0)
    #[arg(long)]
    pub min_confidence: Option<f64>,
    /// Minimum numeric score threshold for selected candidates
    #[arg(long)]
    pub min_score: Option<f64>,
    /// Maximum number of top-ranked candidates to return
    #[arg(long)]
    pub top: Option<usize>,
    /// Maximum number of Catalog candidates to evaluate
    #[arg(long, default_value_t = 50)]
    pub limit: usize,
    /// Do not persist evaluated Decisions into the SQLite Catalog
    #[arg(long)]
    pub no_persist: bool,
}

#[derive(Debug, Args)]
pub struct LaunchdSyncArgs {
    /// Sync only the named Source
    #[arg(long)]
    pub source: Option<String>,
    /// Fallback periodic sync interval in seconds (default: 300; note launchd also applies ThrottleInterval=30s)
    #[arg(long, default_value_t = DEFAULT_LAUNCHD_INTERVAL_SECS)]
    pub interval_secs: u64,
    /// Video Segment window duration in seconds
    #[arg(long)]
    pub segment_window_secs: Option<u64>,
    /// LaunchAgent label (default: com.everyindex.sync)
    #[arg(long)]
    pub label: Option<String>,
    /// Omit WatchPaths and rely solely on StartInterval
    #[arg(long, default_value_t = false)]
    pub no_watch_paths: bool,
}

#[derive(Debug, Subcommand)]
pub enum LaunchdCommands {
    /// Print the generated macOS LaunchAgent XML plist to stdout without installing it
    Print {
        #[command(flatten)]
        sync: LaunchdSyncArgs,
    },
    /// Write the macOS LaunchAgent plist and bootstrap it with launchctl (unless --no-load)
    Install {
        #[command(flatten)]
        sync: LaunchdSyncArgs,
        /// Override destination plist path (default: ~/Library/LaunchAgents/<label>.plist)
        #[arg(long)]
        plist_path: Option<PathBuf>,
        /// Write the plist file without calling launchctl bootstrap
        #[arg(long, default_value_t = false)]
        no_load: bool,
    },
    /// Check whether the LaunchAgent plist is installed and loaded in launchctl
    Status {
        /// LaunchAgent label (default: com.everyindex.sync)
        #[arg(long)]
        label: Option<String>,
        /// Override plist path (default: ~/Library/LaunchAgents/<label>.plist)
        #[arg(long)]
        plist_path: Option<PathBuf>,
    },
    /// Unload the LaunchAgent from launchctl (unless --no-load) and remove its plist file
    Uninstall {
        /// LaunchAgent label (default: com.everyindex.sync)
        #[arg(long)]
        label: Option<String>,
        /// Override plist path (default: ~/Library/LaunchAgents/<label>.plist)
        #[arg(long)]
        plist_path: Option<PathBuf>,
        /// Remove the plist file without calling launchctl bootout
        #[arg(long, default_value_t = false)]
        no_load: bool,
    },
}

#[derive(Debug, Args)]
pub struct SystemdSyncArgs {
    /// Sync only the named Source
    #[arg(long)]
    pub source: Option<String>,
    /// Periodic sync interval in seconds after the previous run finishes (default: 300)
    #[arg(long, default_value_t = DEFAULT_SYSTEMD_INTERVAL_SECS)]
    pub interval_secs: u64,
    /// Video Segment window duration in seconds
    #[arg(long)]
    pub segment_window_secs: Option<u64>,
    /// Systemd unit prefix without .service/.timer (default: everyindex-sync)
    #[arg(long)]
    pub unit_prefix: Option<String>,
}

#[derive(Debug, Subcommand)]
pub enum SystemdCommands {
    /// Print the generated systemd --user .service and .timer units without installing them
    Print {
        #[command(flatten)]
        sync: SystemdSyncArgs,
    },
    /// Write the systemd --user .service and .timer units and enable the timer (unless --no-load)
    Install {
        #[command(flatten)]
        sync: SystemdSyncArgs,
        /// Override destination unit directory (default: ~/.config/systemd/user)
        #[arg(long)]
        unit_dir: Option<PathBuf>,
        /// Write the unit files without calling systemctl --user
        #[arg(long, default_value_t = false)]
        no_load: bool,
    },
    /// Check whether the systemd --user Sync timer is installed, enabled, and active
    Status {
        /// Systemd unit prefix without .service/.timer (default: everyindex-sync)
        #[arg(long)]
        unit_prefix: Option<String>,
        /// Override unit directory (default: ~/.config/systemd/user)
        #[arg(long)]
        unit_dir: Option<PathBuf>,
    },
    /// Disable the systemd --user timer (unless --no-unload) and remove both unit files
    Uninstall {
        /// Systemd unit prefix without .service/.timer (default: everyindex-sync)
        #[arg(long)]
        unit_prefix: Option<String>,
        /// Override unit directory (default: ~/.config/systemd/user)
        #[arg(long)]
        unit_dir: Option<PathBuf>,
        /// Remove the unit files without calling systemctl --user
        #[arg(long, alias = "no-load", default_value_t = false)]
        no_unload: bool,
    },
}

#[derive(Debug, Args)]
pub struct MarkArgs {
    /// The number of the right Match in the most recent logged search (as numbered by `eidx search` when the query log is on), or `none` when nothing in it was right
    #[arg(value_name = "N|none", allow_negative_numbers = true)]
    pub target: String,
}

#[derive(Debug, Subcommand)]
pub enum ConfigCommands {
    /// Print the resolved local configuration file path
    Path,
    /// List all supported configuration keys and value types
    Keys,
    /// Print all configured settings (canonical TOML, or JSON with --json)
    Show,
    /// Print a single configured setting value
    Get {
        /// Configuration key (e.g. semantic_url, rerank_url, visual_url, catalog)
        key: String,
    },
    /// Validate and save a configuration setting (atomic mode 0600 write)
    Set {
        /// Configuration key (run `eidx config keys` to list supported keys)
        key: String,
        /// Value to store (loopback URL, path, model name, or true/false)
        #[arg(allow_hyphen_values = true)]
        value: String,
    },
    /// Remove a configured setting
    Unset {
        /// Configuration key to remove
        key: String,
    },
}

#[derive(Debug, Subcommand)]
pub enum HelperCommands {
    /// List running warm helpers without starting any
    Status,
    /// Shut down all warm helpers in the current helper directory
    Stop,
}

#[cfg(unix)]
fn run_helper(command: &HelperCommands, json: bool) -> CliResult {
    use everyindex::interpreter::warm_helper;
    match command {
        HelperCommands::Status => {
            let rows = warm_helper::status()?;
            if json {
                println!("{}", serde_json::to_string(&rows)?);
            } else if rows.is_empty() {
                println!("No warm helpers running.");
            } else {
                for row in rows {
                    println!(
                        "{}  pid={}  model={}  idle_timeout={}s  ready={}  {}",
                        row.kind,
                        row.pid.map_or_else(|| "?".into(), |n| n.to_string()),
                        row.model.as_deref().unwrap_or("?"),
                        row.idle_timeout
                            .map_or_else(|| "?".into(), |n| n.to_string()),
                        row.ready,
                        row.socket.display()
                    );
                }
            }
        }
        HelperCommands::Stop => {
            let count = warm_helper::stop()?;
            if json {
                println!("{}", serde_json::json!({"stopped":count}));
            } else {
                println!("Stopped {count} warm helper(s).");
            }
        }
    }
    Ok(())
}

#[cfg(not(unix))]
fn run_helper(_: &HelperCommands, _: bool) -> CliResult {
    Err("Warm helpers require Unix sockets".into())
}

#[derive(Debug, Subcommand)]
pub enum QueryLogCommands {
    /// Delete the query log beside the Catalog (the Catalog and Source files are never touched)
    Clear,
}

#[derive(Debug, Subcommand)]
pub enum McpCommands {
    /// Serve the read-only Catalog tools (search, peek, triage) over standard MCP JSON-RPC 2.0 stdio transport
    Serve,
    /// Print the explicit Privacy boundary warning and copy-paste MCP Agent JSON configuration
    #[command(visible_alias = "config")]
    Setup,
}

#[derive(Debug, Subcommand)]
pub enum ExecutorCommands {
    /// Suggest fields, then register and sync one selection on approval
    Setup(executor::Setup),
    /// List installed apps, confirmed query tools for APP, or local database tables
    Discover {
        app: Option<String>,
        /// Request table and column names using Executor's app management permissions
        #[arg(long, requires = "app")]
        tables: bool,
    },
}

#[derive(Debug, Subcommand)]
pub enum SourceCommands {
    /// Register a folder, vCard export, macOS app, iCloud Drive, rclone or Executor as a read-only Source
    Add {
        /// For Executor, use board, drive-recent/you@example.com or map/NAME. Otherwise pass a path or rclone remote. Omit for macOS apps and iCloud Drive defaults.
        /// Contacts uses live macOS Contacts when omitted, or a .vcf file or directory when given.
        /// Reminders uses live macOS Reminders when omitted, or VTODOs from an .ics file or directory.
        /// Calendar uses live macOS Calendar when omitted, or an .ics file or directory when given.
        #[arg(required_if_eq("kind", "vcard"))]
        root: Option<String>,
        /// Optional friendly name for this Source
        #[arg(long)]
        name: Option<String>,
        /// Source connector kind (default: local)
        #[arg(long, value_enum, default_value_t = CliSourceKind::Local)]
        kind: CliSourceKind,
        /// Repeatable gitignore-style glob pattern to exclude during Sync (local, icloud-drive, rclone)
        #[arg(long = "exclude", value_name = "GLOB")]
        exclude: Vec<String>,
    },
    /// Inspect or update per-Source --exclude glob patterns (never touches files on disk)
    Exclude {
        /// Registered Source name
        name: String,
        /// Add one or more gitignore-style exclude patterns
        #[arg(long = "add", value_name = "GLOB", conflicts_with = "clear")]
        add: Vec<String>,
        /// Remove one or more stored exclude patterns
        #[arg(long = "remove", value_name = "GLOB", conflicts_with = "clear")]
        remove: Vec<String>,
        /// Clear all stored exclude patterns for this Source
        #[arg(long, default_value_t = false)]
        clear: bool,
    },
    /// Protect local paths across all folder and iCloud Sources, or list explicit protections
    Protect {
        /// Inspect overlaps without changing the Catalog (repeatable)
        #[arg(long, value_name = "PATH", conflicts_with_all = ["add", "remove"])]
        check: Vec<PathBuf>,
        /// Register a path and forget existing folder entries below it (repeatable)
        #[arg(long, value_name = "PATH", conflicts_with = "remove")]
        add: Vec<PathBuf>,
        /// Remove an explicit protection. Files can return on the next Sync (repeatable)
        #[arg(long, value_name = "PATH")]
        remove: Vec<PathBuf>,
    },
    /// List registered Sources
    List,
    /// Remove a registered Source and its Catalog entries (never touches Source files on disk)
    Remove {
        /// Registered Source name to remove
        name: String,
    },
}

impl Cli {
    /// Resolve the current reader, leaving the archive disconnected by default.
    pub(crate) fn distill(&self) -> Option<everyindex::distill::SessionSource> {
        let provider = self.distill_provider.as_deref()?.trim();
        if self.no_distill || provider.is_empty() {
            return None;
        }
        Some(everyindex::distill::SessionSource {
            executable: self.distill_bin.clone(),
            provider: provider.to_string(),
            model: self.distill_model.clone(),
        })
    }

    /// The Catalog path from `--catalog` / `EIDX_CATALOG`, or the default location.
    pub(crate) fn catalog_path(&self) -> PathBuf {
        self.catalog.clone().unwrap_or_else(default_catalog_path)
    }
}

pub(crate) fn default_catalog_path() -> PathBuf {
    if let Ok(home) = std::env::var("HOME")
        && !home.is_empty()
    {
        return PathBuf::from(home)
            .join(".local")
            .join("share")
            .join("everyindex")
            .join("catalog.sqlite");
    }
    PathBuf::from("catalog.sqlite")
}

pub(crate) fn resolve_default_helper_script() -> PathBuf {
    resolve_helper_script("clipstral", "clipstral_embed.py")
}

pub(crate) fn resolve_rerank_helper_script() -> PathBuf {
    resolve_helper_script("rerank", "rerank.py")
}

pub(crate) fn build_reranker(
    cli: &Cli,
) -> CliResult<Box<dyn everyindex::interpreter::RerankInterpreter>> {
    if let Some(url) = cli.rerank_url() {
        return Ok(Box::new(
            everyindex::interpreter::HttpRerankInterpreter::new(url, cli.rerank_model())?,
        ));
    }
    if let Ok(cmd) = std::env::var("EIDX_RERANK_CMD")
        && !cmd.trim().is_empty()
    {
        return Ok(Box::new(
            everyindex::interpreter::RerankSubprocessInterpreter::from_command_line(&cmd)?,
        ));
    }
    Ok(Box::new(
        everyindex::interpreter::RerankSubprocessInterpreter::for_uv_helper(
            cli.rerank_helper_path(),
        ),
    ))
}

/// Fetches the reranker weights when reranking is on, this machine can run the helper, and
/// the weights are missing. Runs from `eidx sync` (so a LaunchAgent does the download, never
/// a search). Failures are one note, not an error: search simply stays un-reranked.
pub(crate) fn prefetch_rerank_model(cli: &Cli) {
    use everyindex::interpreter::{
        RERANK_FETCH_TIMEOUT, RERANK_MODEL_DOWNLOAD_MB, fetch_rerank_model_with_timeout,
        helper_platform_supported, rerank_model_cached,
    };
    let helper = cli.rerank_helper_path();
    if !cli.rerank_enabled()
        || cli.rerank_url().is_some()
        || std::env::var_os("EIDX_RERANK_CMD").is_some_and(|v| !v.is_empty())
        || !helper_platform_supported(std::env::consts::OS, std::env::consts::ARCH)
        || !helper.is_file()
        || rerank_model_cached()
    {
        return;
    }
    eprintln!(
        "note: downloading the local reranker model ({RERANK_MODEL_DOWNLOAD_MB} MB, one time) so search can rerank. Pass --no-rerank (or set EIDX_RERANK=0) to skip it."
    );
    match fetch_rerank_model_with_timeout(&helper, RERANK_FETCH_TIMEOUT) {
        Ok(()) => eprintln!("note: reranker model downloaded"),
        Err(err) => eprintln!(
            "note: reranker model not downloaded: {err}. Search stays un-reranked; `eidx fetch-rerank-model` retries."
        ),
    }
}

/// `eidx fetch-rerank-model`: the explicit, foreground version of the Sync prefetch.
/// Downloads the single unified multimodal reranker (`Qwen3-VL-Reranker-2B-mlx-4bit`, `1.8 GB`)
/// used for text, joint screenshot/video, and photo reranking.
pub(crate) fn run_fetch_rerank_model(cli: &Cli, deep: bool) -> CliResult {
    use everyindex::interpreter::{
        RERANK_MODEL_DOWNLOAD_MB, fetch_rerank_model, helper_platform_supported,
        rerank_model_cached,
    };
    if cli.rerank_url().is_some() {
        println!("Using a local HTTP reranker. No MLX model download needed.");
        return Ok(());
    }
    if !helper_platform_supported(std::env::consts::OS, std::env::consts::ARCH) {
        return Err("local reranking needs macOS on Apple Silicon".into());
    }
    let helper = cli.rerank_helper_path();
    if !helper.is_file() {
        return Err(format!(
            "reranker helper not found at {}; pass --rerank-helper <PATH>",
            helper.display()
        )
        .into());
    }
    if rerank_model_cached() {
        println!("Unified multimodal reranker model already cached.");
    } else {
        eprintln!(
            "Downloading the unified multimodal reranker model ({RERANK_MODEL_DOWNLOAD_MB} MB; completes a partial download)..."
        );
        fetch_rerank_model(&helper)?;
        println!("Unified multimodal reranker model downloaded.");
    }
    if deep {
        println!(
            "Note: --deep is no longer needed; the unified 2B-VL multimodal reranker handles text, screenshots, photos, and video in one model."
        );
    }
    Ok(())
}

fn resolve_helper_script(kind: &str, script: &str) -> PathBuf {
    let relative = PathBuf::from("helpers").join(kind).join(script);
    if relative.is_file() {
        return relative;
    }
    if let Ok(exe) = std::env::current_exe() {
        let mut bases = vec![exe.clone()];
        if let Ok(canonical) = std::fs::canonicalize(&exe)
            && canonical != exe
        {
            bases.push(canonical);
        }
        for base in bases {
            for ancestor in base.ancestors().skip(1).take(4) {
                // Repo checkouts (`helpers/...`) and installed prefixes such as the release
                // tarball, `install.sh`, or Homebrew (`<prefix>/share/everyindex/helpers/...`).
                for rel in [
                    format!("helpers/{kind}/{script}"),
                    format!("share/everyindex/helpers/{kind}/{script}"),
                ] {
                    let candidate = ancestor.join(rel);
                    if candidate.is_file() {
                        return candidate;
                    }
                }
            }
        }
    }
    if let Ok(home) = std::env::var("HOME")
        && !home.is_empty()
    {
        let installed = PathBuf::from(home)
            .join(".local")
            .join("share")
            .join("everyindex")
            .join("helpers")
            .join(kind)
            .join(script);
        if installed.is_file() {
            return installed;
        }
    }
    relative
}

pub(crate) fn build_visual_interpreter(
    cli: &Cli,
) -> CliResult<Option<Box<dyn VisualEmbeddingInterpreter>>> {
    if cli.no_visual {
        return Ok(None);
    }
    if let Some(url) = cli.visual_url() {
        return Ok(Some(Box::new(HttpVisualEmbeddingInterpreter::new(
            url,
            cli.visual_model(),
        )?)));
    }
    if let Some(ref cmd) = cli.clipstral_cmd {
        let mut interp =
            ClipstralSubprocessInterpreter::from_command_line(cmd, &cli.clipstral_model)?;
        if let Some(ref preset) = cli.clipstral_preset {
            interp = interp.with_preset(preset);
        }
        return Ok(Some(Box::new(interp)));
    }
    if cli.visual || cli.clipstral_helper.is_some() {
        let script = cli
            .clipstral_helper
            .clone()
            .unwrap_or_else(resolve_default_helper_script);
        let mut interp =
            ClipstralSubprocessInterpreter::for_uv_helper(&script, &cli.clipstral_model);
        if let Some(ref preset) = cli.clipstral_preset {
            interp = interp.with_preset(preset);
        }
        return Ok(Some(Box::new(interp)));
    }
    Ok(None)
}

impl Cli {
    /// The query log is off unless --query-log or EIDX_QUERY_LOG=1.
    pub(crate) fn query_log_enabled(&self) -> bool {
        self.query_log.unwrap_or(false)
    }

    /// The query log when the Owner opted in (`--query-log` / `EIDX_QUERY_LOG=1`), else `None`.
    pub(crate) fn query_log(&self) -> Option<everyindex::query_log::QueryLog> {
        self.query_log_enabled().then(|| {
            everyindex::query_log::QueryLog::beside_catalog(
                &self.catalog_path(),
                self.semantic_enabled(),
                self.rerank_enabled(),
            )
        })
    }

    pub(crate) fn speech_url(&self) -> Option<&str> {
        self.speech_url.as_deref().filter(|s| !s.is_empty())
    }

    pub(crate) fn speech_model(&self) -> Option<&str> {
        self.speech_model
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }

    pub(crate) fn triage_url(&self) -> Option<&str> {
        self.triage_url.as_deref().filter(|s| !s.is_empty())
    }

    pub(crate) fn triage_model(&self) -> Option<&str> {
        self.triage_model
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }

    pub(crate) fn visual_url(&self) -> Option<&str> {
        if self.no_visual {
            return None;
        }
        self.visual_url.as_deref().filter(|s| !s.is_empty())
    }

    pub(crate) fn visual_model(&self) -> Option<&str> {
        self.visual_model
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }

    pub(crate) fn rerank_url(&self) -> Option<&str> {
        self.rerank_url.as_deref().filter(|s| !s.is_empty())
    }

    pub(crate) fn rerank_model(&self) -> Option<&str> {
        self.rerank_model
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }

    pub(crate) fn semantic_url(&self) -> Option<&str> {
        self.semantic_url.as_deref().filter(|s| !s.is_empty())
    }

    pub(crate) fn semantic_model(&self) -> &str {
        let trimmed = self.semantic_model.trim();
        if trimmed.is_empty() {
            DEFAULT_SEMANTIC_MODEL
        } else {
            trimmed
        }
    }

    /// Forward explicit `--config` or CLI `--no-config` into generated background/MCP commands.
    pub(crate) fn append_config_args(&self, args: &mut Vec<String>) {
        if self.config_no_config_cli {
            args.push("--no-config".into());
        } else if let Some(ref path) = self.config_explicit_path {
            args.extend([
                "--config".into(),
                absolutize_path(path).to_string_lossy().into_owned(),
            ]);
        }
    }

    /// Keep generated MCP and background Sync commands in the same embedding space.
    fn append_model_args(&self, args: &mut Vec<String>) {
        fn push_flag(args: &mut Vec<String>, flag: &str, value: &str) {
            if value.starts_with('-') {
                args.push(format!("{flag}={value}"));
            } else {
                args.push(flag.to_string());
                args.push(value.to_string());
            }
        }
        if self.no_visual && !self.visual_disabled_by_config {
            args.push("--no-visual".into());
        } else if let Some(url) = self.visual_url() {
            args.extend(["--visual-url".into(), url.to_string()]);
            if let Some(model) = self.visual_model() {
                push_flag(args, "--visual-model", model);
            }
        }
        if !self.rerank_enabled() {
            args.push("--no-rerank".into());
        } else if self.rerank_from_config == Some(false) {
            args.push("--rerank".into());
        }
        // An MCP request can opt back into reranking even when it defaults to off.
        if let Some(url) = self.rerank_url() {
            args.extend(["--rerank-url".into(), url.to_string()]);
            if let Some(model) = self.rerank_model() {
                push_flag(args, "--rerank-model", model);
            }
        }
        if !self.semantic_enabled() {
            args.push("--no-semantic".into());
        } else {
            if self.semantic_from_config == Some(false) {
                args.push("--semantic".into());
            }
            if let Some(url) = self.semantic_url() {
                args.extend(["--semantic-url".into(), url.to_string()]);
            }
            let model = self.semantic_model();
            if model != DEFAULT_SEMANTIC_MODEL {
                push_flag(args, "--semantic-model", model);
            }
        }
        if self.ollama_url != DEFAULT_OLLAMA_URL {
            args.extend(["--ollama-url".into(), self.ollama_url.clone()]);
        }
    }

    /// Reranking is on unless --no-rerank, --rerank=false, or EIDX_RERANK=0.
    pub(crate) fn rerank_enabled(&self) -> bool {
        !self.no_rerank && self.rerank.unwrap_or(true)
    }

    /// The reranker helper script: `--rerank-helper` or the resolved default.
    pub(crate) fn rerank_helper_path(&self) -> PathBuf {
        self.rerank_helper
            .clone()
            .unwrap_or_else(resolve_rerank_helper_script)
    }

    /// Semantic search is on unless --no-semantic, --semantic=false, or EIDX_SEMANTIC=0.
    pub(crate) fn semantic_enabled(&self) -> bool {
        !self.no_semantic && self.semantic.unwrap_or(true)
    }

    /// The user asked for semantic search (--semantic or EIDX_SEMANTIC=1) rather than getting
    /// the default, so an unavailable model is an error instead of a skipped step.
    pub(crate) fn semantic_requested(&self) -> bool {
        !self.no_semantic && self.semantic == Some(true)
    }
}

pub(crate) fn build_decision_interpreter(cli: &Cli) -> CliResult<Box<dyn DecisionInterpreter>> {
    if let Some(url) = cli.triage_url() {
        return Ok(Box::new(HttpDecisionInterpreter::new(
            url,
            cli.triage_model.as_deref(),
        )?));
    }
    Ok(Box::new(OllamaClefInterpreter::new(
        &cli.ollama_url,
        &cli.clef_model,
    )))
}

pub(crate) fn build_text_interpreter(
    cli: &Cli,
) -> CliResult<Option<Box<dyn TextEmbeddingInterpreter>>> {
    if !cli.semantic_enabled() {
        return Ok(None);
    }
    if let Some(url) = cli.semantic_url() {
        return Ok(Some(Box::new(OpenAiTextEmbeddingInterpreter::new(
            url,
            cli.semantic_model(),
        )?)));
    }
    Ok(Some(Box::new(OllamaTextEmbeddingInterpreter::new(
        &cli.ollama_url,
        cli.semantic_model(),
    ))))
}

pub(crate) fn build_speech_interpreter(cli: &Cli) -> CliResult<Option<Box<dyn SpeechInterpreter>>> {
    if let Some(url) = cli.speech_url() {
        return Ok(Some(Box::new(HttpSpeechInterpreter::new(
            url,
            cli.speech_model(),
        )?)));
    }
    if let Some(ref cmd) = cli.speech_cmd {
        let interp = CommandSpeechInterpreter::from_command_line(cmd)?;
        return Ok(Some(Box::new(interp)));
    }
    if let Some(ref model_path) = cli.whisper_model {
        let interp = WhisperCliSpeechInterpreter::new(model_path).with_binary(&cli.whisper_bin);
        return Ok(Some(Box::new(interp)));
    }
    Ok(None)
}

pub(crate) fn build_sync_interpreters(
    cli: &Cli,
    segment_window_secs: Option<u64>,
) -> CliResult<InterpreterSuite> {
    let mut interpreters = InterpreterSuite::native();
    let explicit_tess_bin = cli
        .tesseract_bin
        .as_ref()
        .filter(|p| !p.as_os_str().is_empty());
    let explicit_tess_lang = cli.tesseract_lang.as_deref().filter(|s| !s.is_empty());
    if !cfg!(target_os = "macos") || explicit_tess_bin.is_some() {
        let mut tess = everyindex::interpreter::TesseractOcrInterpreter::new();
        if let Some(bin) = explicit_tess_bin {
            tess = tess.with_binary(bin);
        }
        if let Some(lang) = explicit_tess_lang {
            everyindex::interpreter::validate_tesseract_lang(lang)?;
            tess = tess.with_lang(lang);
        }
        interpreters = interpreters.with_ocr(Box::new(tess));
    } else if explicit_tess_lang.is_some() {
        eprintln!(
            "note: --tesseract-lang is ignored on macOS without --tesseract-bin (using Apple Vision OCR)."
        );
    }
    if let Some(secs) = segment_window_secs {
        let window_ms = (secs as i64).saturating_mul(1000);
        interpreters = interpreters.with_video_segment_window_ms(window_ms);
    } else {
        interpreters = interpreters.with_video_segment_window_ms(DEFAULT_VIDEO_SEGMENT_WINDOW_MS);
    }
    if let Some(visual) = build_visual_interpreter(cli)? {
        interpreters = interpreters.with_visual(visual);
    }
    if let Some(speech) = build_speech_interpreter(cli)? {
        interpreters = interpreters.with_speech(speech);
    }
    if let Some(text) = build_text_interpreter(cli)? {
        if cli.semantic_requested() {
            interpreters = interpreters.with_text_embedding(text);
        } else {
            // On by default: probe once so an unavailable backend produces one note
            // per Sync instead of a per-Source error.
            match text.embed_query("everyindex") {
                Err(InterpreterError::TextEmbeddingUnavailable { message }) => eprintln!(
                    "note: semantic search skipped for this sync: {message}. Pass --no-semantic (or set EIDX_SEMANTIC=0) to turn it off."
                ),
                _ => interpreters = interpreters.with_text_embedding(text),
            }
        }
    }
    Ok(interpreters)
}

pub(crate) fn absolutize_path(path: &Path) -> PathBuf {
    if let Ok(canonical) = std::fs::canonicalize(path) {
        return canonical;
    }
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| {
                let abs_cwd = std::fs::canonicalize(&cwd).unwrap_or(cwd);
                abs_cwd.join(path)
            })
            .unwrap_or_else(|_| path.to_path_buf())
    };
    let mut normalized = PathBuf::new();
    for comp in joined.components() {
        match comp {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                normalized.pop();
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    normalized
}

/// Apply defaults from `config.toml` for any option not explicitly set on the CLI or via env vars.
pub fn apply_config_defaults(cli: &mut Cli, matches: &clap::ArgMatches) -> CliResult {
    use clap::parser::ValueSource;
    use everyindex::config::{
        ConfigFile, ConfigKey, ConfigLoadStatus, default_config_path, expand_tilde,
    };

    let source_of = |id: &str| matches.value_source(id);
    let is_explicit = |id: &str| {
        matches!(
            source_of(id),
            Some(ValueSource::CommandLine | ValueSource::EnvVariable)
        )
    };
    let is_cli = |id: &str| source_of(id) == Some(ValueSource::CommandLine);

    // A shell reader applies only to direct search and Peek. Never authorize an
    // MCP server or emit a client configuration based on that ambient identity.
    if !matches!(cli.command, Commands::Search(_) | Commands::Peek(_)) {
        if !is_cli("distill_provider") {
            cli.distill_provider = None;
        }
        if !is_cli("distill_model") {
            cli.distill_model = None;
        }
    }

    let config_from_cli = is_cli("config");
    let no_config_enabled = cli.no_config.unwrap_or(false);
    let no_config_from_cli = is_cli("no_config") && no_config_enabled;
    if config_from_cli && no_config_from_cli {
        return Err("--config and --no-config cannot be used together".into());
    }

    let raw_explicit = cli
        .config
        .as_deref()
        .filter(|p| !p.as_os_str().is_empty())
        .map(|p| {
            p.to_str()
                .map(expand_tilde)
                .unwrap_or_else(|| p.to_path_buf())
        });
    if config_from_cli && raw_explicit.is_none() {
        return Err("--config path must not be empty".into());
    }

    // Precedence: CLI --config > CLI --no-config > EIDX_NO_CONFIG=1 > EIDX_CONFIG > default path.
    let (effective_disabled, effective_explicit_path) = if config_from_cli {
        (false, raw_explicit.clone())
    } else if no_config_from_cli || no_config_enabled {
        (true, None)
    } else {
        (false, raw_explicit.clone())
    };

    cli.config_explicit_disabled = effective_disabled;
    cli.config_no_config_cli = no_config_from_cli && !config_from_cli;
    cli.config_explicit_path = effective_explicit_path.clone();
    cli.config_target_path = raw_explicit;
    cli.query_log_from_env =
        source_of("query_log") == Some(ValueSource::EnvVariable) && cli.query_log_enabled();

    if matches!(
        cli.command,
        Commands::Config { .. } | Commands::Completions { .. }
    ) {
        return Ok(());
    }

    if effective_disabled {
        cli.config_status = Some(ConfigLoadStatus::Disabled);
        return Ok(());
    }

    let loaded = if let Some(ref explicit) = effective_explicit_path {
        ConfigFile::load_required(explicit).map(Some)
    } else if let Some(default_path) = default_config_path() {
        ConfigFile::load_optional(&default_path)
    } else {
        Ok(None)
    };

    let cfg = match loaded {
        Ok(Some(cfg)) => {
            cli.config_status = Some(ConfigLoadStatus::Loaded { count: cfg.len() });
            cfg
        }
        Ok(None) => {
            cli.config_status = Some(ConfigLoadStatus::NotPresent);
            return Ok(());
        }
        Err(err) => {
            if matches!(cli.command, Commands::Doctor) {
                cli.config_status = Some(ConfigLoadStatus::Invalid {
                    summary: err.redacted_summary(),
                });
                return Ok(());
            }
            return Err(err.into());
        }
    };

    cli.semantic_from_config = cfg.get_bool(ConfigKey::Semantic);
    cli.rerank_from_config = cfg.get_bool(ConfigKey::Rerank);

    if !is_explicit("catalog")
        && let Some(path) = cfg.get_path(ConfigKey::Catalog)
    {
        cli.catalog = Some(path);
    }

    let explicit_visual_url = cli.visual_url.as_deref().is_some_and(|s| !s.is_empty());
    let explicit_visual_override = (is_explicit("visual") && cli.visual)
        || explicit_visual_url
        || is_explicit("clipstral_cmd")
        || is_explicit("clipstral_helper");
    let visual_explicit_off =
        cli.no_visual || (is_explicit("visual") && !cli.visual && !explicit_visual_override);
    let visual_config_off = !visual_explicit_off
        && !explicit_visual_override
        && cfg.get_bool(ConfigKey::Visual) == Some(false);
    if visual_explicit_off {
        cli.no_visual = true;
    } else if visual_config_off {
        cli.no_visual = true;
        cli.visual_disabled_by_config = true;
    } else if !is_explicit("visual")
        && let Some(v) = cfg.get_bool(ConfigKey::Visual)
    {
        cli.visual = v;
    }

    if !cli.no_semantic
        && !is_explicit("semantic")
        && let Some(v) = cfg.get_bool(ConfigKey::Semantic)
    {
        cli.semantic = Some(v);
    }
    if !cli.no_rerank
        && !is_explicit("rerank")
        && let Some(v) = cfg.get_bool(ConfigKey::Rerank)
    {
        cli.rerank = Some(v);
    }
    if !is_explicit("query_log")
        && let Some(v) = cfg.get_bool(ConfigKey::QueryLog)
    {
        cli.query_log = Some(v);
        cli.query_log_from_config = v;
    }

    if !is_explicit("ollama_url")
        && let Some(s) = cfg.get_str(ConfigKey::OllamaUrl)
    {
        cli.ollama_url = s.to_string();
    }
    if !is_explicit("clef_model")
        && let Some(s) = cfg.get_str(ConfigKey::ClefModel)
    {
        cli.clef_model = s.to_string();
    }
    if !is_explicit("semantic_url")
        && let Some(s) = cfg.get_str(ConfigKey::SemanticUrl)
    {
        cli.semantic_url = Some(s.to_string());
    }
    if !is_explicit("semantic_model")
        && let Some(s) = cfg.get_str(ConfigKey::SemanticModel)
    {
        cli.semantic_model = s.to_string();
    }
    if !is_explicit("rerank_url")
        && let Some(s) = cfg.get_str(ConfigKey::RerankUrl)
    {
        cli.rerank_url = Some(s.to_string());
    }
    if !is_explicit("rerank_model")
        && let Some(s) = cfg.get_str(ConfigKey::RerankModel)
    {
        cli.rerank_model = Some(s.to_string());
    }
    if !visual_explicit_off && !visual_config_off {
        if !is_explicit("visual_url")
            && let Some(s) = cfg.get_str(ConfigKey::VisualUrl)
        {
            cli.visual_url = Some(s.to_string());
        }
        if !is_explicit("visual_model")
            && let Some(s) = cfg.get_str(ConfigKey::VisualModel)
        {
            cli.visual_model = Some(s.to_string());
        }
    }
    if !is_explicit("speech_url")
        && let Some(s) = cfg.get_str(ConfigKey::SpeechUrl)
    {
        cli.speech_url = Some(s.to_string());
    }
    if !is_explicit("speech_model")
        && let Some(s) = cfg.get_str(ConfigKey::SpeechModel)
    {
        cli.speech_model = Some(s.to_string());
    }
    if !is_explicit("triage_url")
        && let Some(s) = cfg.get_str(ConfigKey::TriageUrl)
    {
        cli.triage_url = Some(s.to_string());
    }
    if !is_explicit("triage_model")
        && let Some(s) = cfg.get_str(ConfigKey::TriageModel)
    {
        cli.triage_model = Some(s.to_string());
    }
    if !is_explicit("whisper_model")
        && let Some(p) = cfg.get_path(ConfigKey::WhisperModel)
    {
        cli.whisper_model = Some(p);
    }
    if !is_explicit("whisper_bin")
        && let Some(p) = cfg.get_path(ConfigKey::WhisperBin)
    {
        cli.whisper_bin = p;
    }
    if !is_explicit("tesseract_bin")
        && let Some(p) = cfg.get_path(ConfigKey::TesseractBin)
    {
        cli.tesseract_bin = Some(p);
    }
    if !is_explicit("tesseract_lang")
        && let Some(s) = cfg.get_str(ConfigKey::TesseractLang)
    {
        cli.tesseract_lang = Some(s.to_string());
    }
    if !is_explicit("rclone_bin")
        && let Some(p) = cfg.get_path(ConfigKey::RcloneBin)
    {
        cli.rclone_bin = Some(p);
    }
    if !is_explicit("clipstral_model")
        && let Some(p) = cfg.get_path(ConfigKey::ClipstralModel)
    {
        cli.clipstral_model = p.to_string_lossy().into_owned();
    }
    if !is_explicit("clipstral_preset")
        && let Some(s) = cfg.get_str(ConfigKey::ClipstralPreset)
    {
        cli.clipstral_preset = Some(s.to_string());
    }
    if !visual_explicit_off
        && !visual_config_off
        && !is_explicit("clipstral_helper")
        && let Some(p) = cfg.get_path(ConfigKey::ClipstralHelper)
    {
        cli.clipstral_helper = Some(p);
    }
    if !is_explicit("rerank_helper")
        && let Some(p) = cfg.get_path(ConfigKey::RerankHelper)
    {
        cli.rerank_helper = Some(p);
    }

    Ok(())
}

pub fn run(cli: Cli) -> CliResult {
    if let Commands::Config { ref command } = cli.command {
        return config::run(&cli, command);
    }
    // Validate before writing configuration or opening a Catalog. Doctor reports bad
    // settings in its redacted checks instead of failing before it can produce a report.
    if !matches!(cli.command, Commands::Doctor) {
        for (flag, url) in [
            ("--triage-url", cli.triage_url()),
            ("--speech-url", cli.speech_url()),
            (
                "--visual-url",
                cli.visual_url.as_deref().filter(|s| !s.is_empty()),
            ),
            ("--semantic-url", cli.semantic_url()),
            ("--rerank-url", cli.rerank_url()),
        ] {
            if let Some(url) = url {
                everyindex::interpreter::local_model_url(url)
                    .map_err(|err| format!("{flag}: {err}"))?;
            }
        }
        if let Some(ref model) = cli.triage_model {
            everyindex::interpreter::validate_triage_model(model)
                .map_err(|err| format!("--triage-model: {err}"))?;
        }
        if let Some(ref model) = cli.speech_model {
            everyindex::interpreter::validate_speech_model(model)
                .map_err(|err| format!("--speech-model: {err}"))?;
        }
        if let Some(ref model) = cli.visual_model {
            everyindex::interpreter::validate_visual_model(model)
                .map_err(|err| format!("--visual-model: {err}"))?;
        }
    }
    // Commands that do not require or create a Catalog SQLite file.
    match &cli.command {
        Commands::Executor {
            command: ExecutorCommands::Setup(args),
        } => return executor::run(&cli, args),
        Commands::Executor {
            command: ExecutorCommands::Discover { app, tables },
        } => {
            let data = everyindex::connector::discover_executor(app.as_deref(), *tables)?;
            println!("{}", serde_json::to_string_pretty(&data)?);
            return Ok(());
        }
        Commands::Directory { command } => return directory::run(&cli, command),
        Commands::Helper { command } => return run_helper(command, cli.json),
        Commands::Peer { command } => return peer::run(&cli, command),
        Commands::Setup { dry_run } => return setup::run(&cli, *dry_run),
        Commands::Doctor => return doctor::run_doctor(&cli),
        Commands::QueryLog {
            command: QueryLogCommands::Clear,
        } => return query_log::run_clear(&cli),
        Commands::Mark(args) => return query_log::run_mark(&cli, args),
        Commands::FetchRerankModel { deep } => return run_fetch_rerank_model(&cli, *deep),
        Commands::Status => return maintenance::run_status(&cli),
        Commands::Compact => return maintenance::run_compact(&cli),
        Commands::Completions { shell } => {
            // Rendered to memory first: clap_complete panics on a write error, and a reader
            // that stops early (`| head`) is normal, not a failure.
            let mut script = Vec::new();
            clap_complete::generate(*shell, &mut Cli::command(), "eidx", &mut script);
            return match std::io::Write::write_all(&mut std::io::stdout(), &script) {
                Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => Ok(()),
                other => Ok(other?),
            };
        }
        Commands::Mcp {
            command: McpCommands::Setup,
        } => return mcp::run_mcp_setup(&cli),
        Commands::Launchd {
            command: LaunchdCommands::Status { label, plist_path },
        } => return source::run_launchd_status(&cli, label.as_deref(), plist_path.as_deref()),
        Commands::Launchd {
            command:
                LaunchdCommands::Uninstall {
                    label,
                    plist_path,
                    no_load,
                },
        } => {
            return source::run_launchd_uninstall(
                &cli,
                label.as_deref(),
                plist_path.as_deref(),
                *no_load,
            );
        }
        Commands::Systemd { command } => return source::run_systemd(&cli, command),
        Commands::Triage(args) => {
            if let Some(msg_source) = args.messages.as_deref() {
                return query::run_triage_messages(&cli, args, msg_source);
            }
        }
        _ => {}
    }

    let catalog_path = cli.catalog_path();
    let mut catalog = if matches!(&cli.command,
        Commands::Source { command: SourceCommands::Protect { add, remove, .. } }
        if add.is_empty() && remove.is_empty())
    {
        Catalog::open_readonly(&catalog_path)?
    } else {
        Catalog::open(&catalog_path)?
    };
    if let Some(ref rclone_bin) = cli.rclone_bin {
        catalog.set_rclone_bin(Some(rclone_bin.clone()));
    }

    match &cli.command {
        Commands::Source { command } => source::run_source(&cli, &mut catalog, command),
        Commands::Sync {
            source,
            segment_window_secs,
            no_scan,
        } => source::run_sync(
            &cli,
            &mut catalog,
            source.as_deref(),
            *segment_window_secs,
            *no_scan,
        ),
        Commands::Watch {
            source,
            interval_secs,
            poll,
            debounce_ms,
            segment_window_secs,
            max_runs,
        } => source::run_watch(
            &cli,
            &mut catalog,
            &catalog_path,
            source::WatchOptions {
                source: source.as_deref(),
                interval_secs: *interval_secs,
                poll: *poll,
                debounce_ms: *debounce_ms,
                segment_window_secs: *segment_window_secs,
                max_runs: *max_runs,
            },
        ),
        Commands::Launchd { command } => {
            source::run_launchd_with_catalog(&cli, &catalog, &catalog_path, command)
        }
        Commands::Search(args) => query::run_search(&cli, &mut catalog, args),
        Commands::Peek(args) => query::run_peek(&cli, &catalog, args),
        Commands::Triage(args) => query::run_triage_catalog(&cli, &mut catalog, args),
        Commands::Mcp { command } => mcp::run_mcp_with_catalog(&cli, catalog, command),
        Commands::Config { .. }
        | Commands::Setup { .. }
        | Commands::Executor { .. }
        | Commands::Directory { .. }
        | Commands::Helper { .. }
        | Commands::Doctor
        | Commands::Peer { .. }
        | Commands::Systemd { .. }
        | Commands::QueryLog { .. }
        | Commands::Mark(_)
        | Commands::FetchRerankModel { .. }
        | Commands::Status
        | Commands::Compact
        | Commands::Completions { .. } => {
            unreachable!("handled prior to opening Catalog")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_source_kinds_round_trip_cli_aliases_and_wire_names() {
        for variant in CliSourceKind::value_variants() {
            let expected = SourceKind::from(*variant);
            let value = variant.to_possible_value().unwrap();
            for name in value.get_name_and_aliases() {
                assert_eq!(CliSourceKind::from_str(name, true).unwrap(), *variant);
                let kind: SourceKind = serde_json::from_value(serde_json::json!(name)).unwrap();
                assert_eq!(kind, expected);
                assert_eq!(serde_json::to_value(kind).unwrap(), expected.as_str());
            }
            let wire_cli = CliSourceKind::from_str(expected.as_str(), true).unwrap();
            assert_eq!(SourceKind::from(wire_cli), expected);
            let wire_kind: SourceKind =
                serde_json::from_value(serde_json::json!(expected.as_str())).unwrap();
            assert_eq!(wire_kind, expected);
        }
    }

    #[test]
    fn apply_config_defaults_covers_all_26_keys_and_visual_overrides() {
        use clap::{CommandFactory, FromArgMatches};
        use everyindex::config::ConfigKey;

        let dir = tempfile::tempdir().unwrap();
        let cfg_path = dir.path().join("all.toml");
        std::fs::write(
            &cfg_path,
            concat!(
                "catalog = \"/tmp/cfg-cat.sqlite\"\n",
                "visual = true\n",
                "semantic = false\n",
                "rerank = false\n",
                "query_log = true\n",
                "ollama_url = \"http://127.0.0.1:11435\"\n",
                "clef_model = \"clef-custom\"\n",
                "semantic_url = \"http://127.0.0.1:8080\"\n",
                "semantic_model = \"embed-custom\"\n",
                "rerank_url = \"http://127.0.0.1:8081\"\n",
                "rerank_model = \"rerank-custom\"\n",
                "visual_url = \"http://127.0.0.1:8082\"\n",
                "visual_model = \"visual-custom\"\n",
                "speech_url = \"http://127.0.0.1:8083\"\n",
                "speech_model = \"speech-custom\"\n",
                "triage_url = \"http://127.0.0.1:8084\"\n",
                "triage_model = \"triage-custom\"\n",
                "whisper_model = \"/tmp/w.bin\"\n",
                "whisper_bin = \"/tmp/whisper-cli\"\n",
                "tesseract_bin = \"/tmp/tesseract\"\n",
                "tesseract_lang = \"eng+deu\"\n",
                "rclone_bin = \"/tmp/rclone\"\n",
                "clipstral_model = \"custom-clipstral\"\n",
                "clipstral_preset = \"4bit\"\n",
                "clipstral_helper = \"/tmp/clip.py\"\n",
                "rerank_helper = \"/tmp/rerank.py\"\n",
            ),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&cfg_path, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        assert_eq!(ConfigKey::ALL.len(), 26);

        let matches = Cli::command()
            .try_get_matches_from(["eidx", "--config", cfg_path.to_str().unwrap(), "status"])
            .unwrap();
        let mut cli = Cli::from_arg_matches(&matches).unwrap();
        apply_config_defaults(&mut cli, &matches).unwrap();

        assert_eq!(cli.catalog, Some(PathBuf::from("/tmp/cfg-cat.sqlite")));
        assert!(cli.visual && !cli.no_visual);
        assert!(!cli.semantic_enabled());
        assert!(!cli.rerank_enabled());
        assert!(cli.query_log_enabled() && cli.query_log_from_config);
        assert_eq!(cli.ollama_url, "http://127.0.0.1:11435");
        assert_eq!(cli.clef_model, "clef-custom");
        assert_eq!(cli.semantic_url(), Some("http://127.0.0.1:8080"));
        assert_eq!(cli.semantic_model(), "embed-custom");
        assert_eq!(cli.rerank_url(), Some("http://127.0.0.1:8081"));
        assert_eq!(cli.rerank_model(), Some("rerank-custom"));
        assert_eq!(cli.visual_url(), Some("http://127.0.0.1:8082"));
        assert_eq!(cli.visual_model(), Some("visual-custom"));
        assert_eq!(cli.speech_url(), Some("http://127.0.0.1:8083"));
        assert_eq!(cli.speech_model(), Some("speech-custom"));
        assert_eq!(cli.triage_url(), Some("http://127.0.0.1:8084"));
        assert_eq!(cli.triage_model(), Some("triage-custom"));
        assert_eq!(cli.whisper_model, Some(PathBuf::from("/tmp/w.bin")));
        assert_eq!(cli.whisper_bin, PathBuf::from("/tmp/whisper-cli"));
        assert_eq!(cli.tesseract_bin, Some(PathBuf::from("/tmp/tesseract")));
        assert_eq!(cli.tesseract_lang.as_deref(), Some("eng+deu"));
        assert_eq!(cli.rclone_bin, Some(PathBuf::from("/tmp/rclone")));
        assert_eq!(cli.clipstral_model, "custom-clipstral");
        assert_eq!(cli.clipstral_preset.as_deref(), Some("4bit"));
        assert_eq!(cli.clipstral_helper, Some(PathBuf::from("/tmp/clip.py")));
        assert_eq!(cli.rerank_helper, Some(PathBuf::from("/tmp/rerank.py")));

        // `visual = false` in config must NOT override explicit CLI `--clipstral-cmd`.
        let vis_off_cfg = dir.path().join("vis-off.toml");
        std::fs::write(
            &vis_off_cfg,
            "visual = false\nvisual_url = \"http://127.0.0.1:8082\"\nclipstral_helper = \"/tmp/clip.py\"\n",
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&vis_off_cfg, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        let m_cmd = Cli::command()
            .try_get_matches_from([
                "eidx",
                "--config",
                vis_off_cfg.to_str().unwrap(),
                "--clipstral-cmd",
                "my-helper",
                "status",
            ])
            .unwrap();
        let mut cli_cmd = Cli::from_arg_matches(&m_cmd).unwrap();
        apply_config_defaults(&mut cli_cmd, &m_cmd).unwrap();
        assert!(!cli_cmd.no_visual);
        assert_eq!(cli_cmd.clipstral_cmd.as_deref(), Some("my-helper"));

        // Without CLI override, `visual = false` disables visual_url and clipstral_helper cleanly.
        let m_off = Cli::command()
            .try_get_matches_from(["eidx", "--config", vis_off_cfg.to_str().unwrap(), "status"])
            .unwrap();
        let mut cli_off = Cli::from_arg_matches(&m_off).unwrap();
        apply_config_defaults(&mut cli_off, &m_off).unwrap();
        assert!(cli_off.no_visual && cli_off.visual_disabled_by_config);
        assert_eq!(cli_off.visual_url(), None);
        assert_eq!(cli_off.clipstral_helper, None);
    }
}
