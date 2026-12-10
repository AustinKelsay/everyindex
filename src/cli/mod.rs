//! `eidx` — the Owner/Agent command-line interface over the local Catalog.
//!
//! Thin clap front end split into focused submodules (`source`, `query`, `mcp`, `doctor`).
//! Everyindex never moves, renames, copies, or deletes files; all behavior lives
//! in the `everyindex` library.

mod doctor;
mod maintenance;
mod mcp;
mod query;
mod query_log;
mod source;

use clap::{Args, CommandFactory, Parser, Subcommand, ValueEnum};
use everyindex::catalog::{
    Catalog, DEFAULT_MAX_SNIPPET_CHARS, DEFAULT_PEEK_KEYFRAME_MAX_DIM, DEFAULT_PEEK_MAX_CHARS,
    DEFAULT_SEARCH_LIMIT,
};
use everyindex::connector::SourceKind;
use everyindex::interpreter::{
    CAPTION_MODEL_DOWNLOAD_MB, CaptionInterpreter, ClipstralSubprocessInterpreter,
    CommandSpeechInterpreter, DEFAULT_CAPTION_MODEL, DEFAULT_CLEF_MODEL, DEFAULT_CLIPSTRAL_MODEL,
    DEFAULT_DECISION_SCHEMA_VERSION, DEFAULT_OLLAMA_URL, DEFAULT_SEMANTIC_MODEL,
    DEFAULT_VIDEO_SEGMENT_WINDOW_MS, DEFAULT_WHISPER_BIN, InterpreterError, InterpreterSuite,
    OllamaCaptionInterpreter, OllamaTextEmbeddingInterpreter, SpeechInterpreter,
    TextEmbeddingInterpreter, VisualEmbeddingInterpreter, WhisperCliSpeechInterpreter,
    caption_model_installed, fetch_caption_model, ollama_installed_models,
};
use everyindex::launchd::DEFAULT_LAUNCHD_INTERVAL_SECS;
use std::path::{Path, PathBuf};

pub type CliResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

#[derive(Debug, Parser)]
#[command(
    name = "eidx",
    version,
    about = "Everyindex: local, private, read-only, agent-first multimodal index"
)]
pub struct Cli {
    /// Path to the local SQLite Catalog file
    #[arg(long, global = true, env = "EIDX_CATALOG")]
    pub catalog: Option<PathBuf>,

    /// Emit machine-readable JSON output
    #[arg(long, global = true)]
    pub json: bool,

    /// Enable the local Clipstral MLX visual embedding helper for images and video Segments
    #[arg(long, global = true, env = "EIDX_VISUAL")]
    pub visual: bool,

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

    /// Local Qwen3 reranking of the top text Matches, on by default once its 335 MB model is
    /// cached (`eidx sync` fetches it; `eidx fetch-rerank-model` does too). Search never
    /// downloads it, and without it, or off Apple Silicon, search stays un-reranked.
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

    /// Path to the disposable local reranking Python helper
    #[arg(long, global = true, env = "EIDX_RERANK_HELPER")]
    pub rerank_helper: Option<PathBuf>,

    /// Turn off semantic search (same as EIDX_SEMANTIC=0)
    #[arg(long, global = true)]
    pub no_semantic: bool,

    /// Opt in to video captions (ADR 0016): Sync has a local Ollama vision model describe each
    /// video's keyframe (an Apple Photos video's still) in words, so picture-only videos can be
    /// found by lexical, semantic and reranked search. Off by default. Only a still or video
    /// already on disk is read; nothing is downloaded from iCloud. Fetch the model first with
    /// `eidx fetch-caption-model`; Sync and search never download it. `eidx clear-captions`
    /// removes them. Same as EIDX_CAPTIONS=1.
    #[arg(
        long,
        global = true,
        env = "EIDX_CAPTIONS",
        num_args = 0..=1,
        require_equals = true,
        default_missing_value = "true",
        value_parser = clap::builder::BoolishValueParser::new()
    )]
    pub captions: Option<bool>,

    /// Ollama vision model used by --captions
    #[arg(
        long,
        global = true,
        env = "EIDX_CAPTION_MODEL",
        default_value = DEFAULT_CAPTION_MODEL
    )]
    pub caption_model: String,

    /// Ollama embedding model used by --semantic
    #[arg(
        long,
        global = true,
        env = "EIDX_SEMANTIC_MODEL",
        default_value = DEFAULT_SEMANTIC_MODEL
    )]
    pub semantic_model: String,

    /// Path or executable name for local `rclone` binary used by `--kind rclone` Sources
    #[arg(long, global = true, env = "EIDX_RCLONE_BIN")]
    pub rclone_bin: Option<PathBuf>,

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
    #[value(name = "rclone")]
    Rclone,
}

impl From<CliSourceKind> for SourceKind {
    fn from(value: CliSourceKind) -> Self {
        match value {
            CliSourceKind::Local => SourceKind::LocalFolder,
            CliSourceKind::IcloudDrive => SourceKind::IcloudDrive,
            CliSourceKind::ApplePhotos => SourceKind::ApplePhotos,
            CliSourceKind::Rclone => SourceKind::Rclone,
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
        /// Skip scanning Sources: only run the --captions backfill (from the Items already in the Catalog) and the --semantic text-embedding backfill (from stored Interpretations)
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
    /// Download the local reranker model (335 MB) into the Hugging Face cache; search never does
    FetchRerankModel,
    /// Download the local caption (vision) model into Ollama for `--captions`; Sync and search never do
    FetchCaptionModel,
    /// Remove every video caption from the Catalog (Source files are never touched)
    ClearCaptions,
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

#[derive(Debug, Args)]
pub struct SearchArgs {
    /// Natural-language search query text
    #[arg(required_unless_present_any = ["image", "decision", "kind", "has_audio", "format", "min_width", "min_height"])]
    pub query: Option<String>,
    /// Reference image path for visual similarity search across Images and video Segments
    #[arg(long, conflicts_with = "query")]
    pub image: Option<PathBuf>,
    /// Restrict matches to a named Source
    #[arg(long)]
    pub source: Option<String>,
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
pub struct MarkArgs {
    /// The number of the right Match in the most recent logged search (as numbered by `eidx search` when the query log is on), or `none` when nothing in it was right
    #[arg(value_name = "N|none", allow_negative_numbers = true)]
    pub target: String,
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
    Setup,
}

#[derive(Debug, Subcommand)]
pub enum SourceCommands {
    /// Register a local folder, Apple iCloud Drive, Apple Photos library, or rclone remote as a Source (indexed in place, never copied)
    Add {
        /// Root path or rclone remote spec (optional for `--kind icloud-drive` / `--kind apple-photos` to use macOS defaults)
        root: Option<String>,
        /// Optional friendly name for this Source
        #[arg(long)]
        name: Option<String>,
        /// Source connector kind (default: local)
        #[arg(long, value_enum, default_value_t = CliSourceKind::Local)]
        kind: CliSourceKind,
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

pub(crate) fn build_reranker(cli: &Cli) -> Box<dyn everyindex::interpreter::RerankInterpreter> {
    Box::new(
        everyindex::interpreter::RerankSubprocessInterpreter::for_uv_helper(
            cli.rerank_helper_path(),
        ),
    )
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
pub(crate) fn run_fetch_rerank_model(cli: &Cli) -> CliResult {
    use everyindex::interpreter::{
        RERANK_MODEL_DOWNLOAD_MB, fetch_rerank_model, helper_platform_supported,
        rerank_model_cached,
    };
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
        println!("Reranker model already cached.");
        return Ok(());
    }
    eprintln!(
        "Downloading the reranker model ({RERANK_MODEL_DOWNLOAD_MB} MB; completes a partial download)..."
    );
    fetch_rerank_model(&helper)?;
    println!("Reranker model downloaded.");
    Ok(())
}

/// `eidx fetch-caption-model`: the explicit download of the caption model into local Ollama.
pub(crate) fn run_fetch_caption_model(cli: &Cli) -> CliResult {
    let Some(models) = ollama_installed_models(&cli.ollama_url) else {
        return Err(format!(
            "Ollama is not reachable at {}; start it with `ollama serve`",
            cli.ollama_url
        )
        .into());
    };
    if caption_model_installed(&models, &cli.caption_model) {
        println!(
            "Caption model '{}' is already in Ollama.",
            cli.caption_model
        );
        return Ok(());
    }
    eprintln!(
        "Downloading the caption model '{}' into Ollama (about {CAPTION_MODEL_DOWNLOAD_MB} MB for the default)...",
        cli.caption_model
    );
    fetch_caption_model(&cli.ollama_url, &cli.caption_model)?;
    println!("Caption model '{}' downloaded.", cli.caption_model);
    Ok(())
}

/// `eidx clear-captions`: removes every caption; the next semantic Sync embeds without them.
pub(crate) fn run_clear_captions(catalog: &mut Catalog) -> CliResult {
    let removed = catalog.clear_captions()?;
    println!("Removed {removed} caption(s). Source files were not modified.");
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

    /// Captions are off unless --captions or EIDX_CAPTIONS=1.
    pub(crate) fn captions_enabled(&self) -> bool {
        self.captions.unwrap_or(false)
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

pub(crate) fn build_text_interpreter(cli: &Cli) -> Option<Box<dyn TextEmbeddingInterpreter>> {
    cli.semantic_enabled().then(|| {
        Box::new(OllamaTextEmbeddingInterpreter::new(
            &cli.ollama_url,
            &cli.semantic_model,
        )) as Box<dyn TextEmbeddingInterpreter>
    })
}

/// The caption Interpreter, only when the Owner opted in (`--captions` / `EIDX_CAPTIONS=1`).
pub(crate) fn build_caption_interpreter(cli: &Cli) -> Option<Box<dyn CaptionInterpreter>> {
    cli.captions_enabled().then(|| {
        Box::new(OllamaCaptionInterpreter::new(
            &cli.ollama_url,
            &cli.caption_model,
        )) as Box<dyn CaptionInterpreter>
    })
}

pub(crate) fn build_speech_interpreter(cli: &Cli) -> CliResult<Option<Box<dyn SpeechInterpreter>>> {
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
    if let Some(text) = build_text_interpreter(cli) {
        if cli.semantic_requested() {
            interpreters = interpreters.with_text_embedding(text);
        } else {
            // On by default: probe once so a Mac without Ollama or the model gets one note
            // per Sync instead of a per-Source error.
            match text.embed_query("everyindex") {
                Err(InterpreterError::TextEmbeddingUnavailable { message }) => eprintln!(
                    "note: semantic search skipped for this sync: {message}. Pass --no-semantic (or set EIDX_SEMANTIC=0) to turn it off."
                ),
                _ => interpreters = interpreters.with_text_embedding(text),
            }
        }
    }
    if let Some(caption) = build_caption_interpreter(cli) {
        // Opt-in, but probe once so a missing model gives one note instead of an error per Item.
        match ollama_installed_models(&cli.ollama_url) {
            Some(models) if caption_model_installed(&models, &cli.caption_model) => {
                interpreters = interpreters.with_caption(caption);
            }
            Some(_) => eprintln!(
                "note: captions skipped for this sync: model '{0}' is not in Ollama. Run `eidx fetch-caption-model` (about {CAPTION_MODEL_DOWNLOAD_MB} MB for the default).",
                cli.caption_model
            ),
            None => eprintln!(
                "note: captions skipped for this sync: Ollama is not reachable at {}. Start it with `ollama serve`.",
                cli.ollama_url
            ),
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

pub fn run(cli: Cli) -> CliResult {
    // Commands that do not require or create a Catalog SQLite file.
    match &cli.command {
        Commands::Doctor => return doctor::run_doctor(&cli),
        Commands::QueryLog {
            command: QueryLogCommands::Clear,
        } => return query_log::run_clear(&cli),
        Commands::Mark(args) => return query_log::run_mark(&cli, args),
        Commands::FetchRerankModel => return run_fetch_rerank_model(&cli),
        Commands::FetchCaptionModel => return run_fetch_caption_model(&cli),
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
        Commands::Triage(args) => {
            if let Some(msg_source) = args.messages.as_deref() {
                return query::run_triage_messages(&cli, args, msg_source);
            }
        }
        _ => {}
    }

    let catalog_path = cli.catalog_path();
    let mut catalog = Catalog::open(&catalog_path)?;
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
        Commands::ClearCaptions => run_clear_captions(&mut catalog),
        Commands::Search(args) => query::run_search(&cli, &mut catalog, args),
        Commands::Peek(args) => query::run_peek(&cli, &catalog, args),
        Commands::Triage(args) => query::run_triage_catalog(&cli, &mut catalog, args),
        Commands::Mcp { command } => mcp::run_mcp_with_catalog(&cli, catalog, command),
        Commands::Doctor
        | Commands::QueryLog { .. }
        | Commands::Mark(_)
        | Commands::FetchRerankModel
        | Commands::FetchCaptionModel
        | Commands::Status
        | Commands::Compact
        | Commands::Completions { .. } => {
            unreachable!("handled prior to opening Catalog")
        }
    }
}
