//! `oe` — the Owner/Agent command-line interface over the local Catalog.
//!
//! Thin clap front end that wires the library modules together: register and sync
//! **Sources**, run background sync (`watch`, `launchd`), `search` for **Matches**,
//! `peek` at one, run **Decision** `triage`, propose/execute/undo **Action plans**
//! under the **Approval policy**, and serve or configure the MCP Agent interface.
//! All behavior lives in the `organize_everything` library; this file only parses
//! arguments, builds Interpreters from flags/env, and renders text or JSON output.

use clap::{ArgAction, Args, Parser, Subcommand, ValueEnum};
use organize_everything::action::{
    ActionPlan, ActionPlanInput, ApprovalPolicy, ProposedAction, execute_plan, get_action_plan,
    list_action_journal, list_action_plans, propose_action_plan, undo_action, undo_last_plan,
    undo_plan,
};
use organize_everything::catalog::{
    Catalog, DEFAULT_MAX_SNIPPET_CHARS, DEFAULT_PEEK_KEYFRAME_MAX_DIM, DEFAULT_PEEK_MAX_CHARS,
    DEFAULT_SEARCH_LIMIT, DecisionFilter, PeekRequest, SearchQuery, TriageOptions, TriageTextInput,
    triage_texts,
};
use organize_everything::connector::{ApplePhotosConnector, IcloudDriveConnector, SourceKind};
use organize_everything::interpreter::{
    ClipstralSubprocessInterpreter, CommandSpeechInterpreter, DEFAULT_CLEF_MODEL,
    DEFAULT_CLIPSTRAL_MODEL, DEFAULT_DECISION_SCHEMA_VERSION, DEFAULT_OLLAMA_URL,
    DEFAULT_VIDEO_SEGMENT_WINDOW_MS, DEFAULT_WHISPER_BIN, DecisionQuestion, InterpreterSuite,
    OllamaClefInterpreter, SpeechInterpreter, VisualEmbeddingInterpreter,
    WhisperCliSpeechInterpreter,
};
use organize_everything::launchd::{
    DEFAULT_LAUNCHD_INTERVAL_SECS, DEFAULT_LAUNCHD_LABEL, DEFAULT_LAUNCHD_THROTTLE_SECS,
    LaunchdConfig, default_launchd_path_env, default_log_paths_for_catalog, default_plist_path,
    launchd_load, launchd_status, launchd_unload, remove_launchd_plist, render_launchd_plist,
    write_launchd_plist,
};
use organize_everything::mcp::{
    McpServer, build_mcp_client_config_with_options, privacy_boundary_notice,
};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

#[derive(Debug, Parser)]
#[command(
    name = "oe",
    about = "Local, private, agent-first Catalog and Action interface"
)]
struct Cli {
    /// Path to the local SQLite Catalog file
    #[arg(long, global = true, env = "OE_CATALOG")]
    catalog: Option<PathBuf>,

    /// Emit machine-readable JSON output
    #[arg(long, global = true)]
    json: bool,

    /// Enable the local Clipstral MLX visual embedding helper for images and video Segments
    #[arg(long, global = true, env = "OE_VISUAL")]
    visual: bool,

    /// Custom command line launching a Clipstral NDJSON helper (implies --visual)
    #[arg(long, global = true, env = "OE_CLIPSTRAL_CMD")]
    clipstral_cmd: Option<String>,

    /// Path to the disposable Python Clipstral helper script (default: helpers/clipstral/clipstral_embed.py)
    #[arg(long, global = true, env = "OE_CLIPSTRAL_HELPER")]
    clipstral_helper: Option<PathBuf>,

    /// Clipstral MLX model ID or local path
    #[arg(
        long,
        global = true,
        env = "OE_CLIPSTRAL_MODEL",
        default_value = DEFAULT_CLIPSTRAL_MODEL
    )]
    clipstral_model: String,

    /// Clipstral MLX weight preset (e.g. 4bit, 6bit, 8bit, fp16)
    #[arg(long, global = true, env = "OE_CLIPSTRAL_PRESET")]
    clipstral_preset: Option<String>,

    /// Custom local command line launching a speech-to-text transcriber emitting JSON spans on stdout
    #[arg(long, global = true, env = "OE_SPEECH_CMD")]
    speech_cmd: Option<String>,

    /// Path to a local whisper.cpp GGML model file for on-host speech transcription via whisper-cli
    #[arg(long, global = true, env = "OE_WHISPER_MODEL")]
    whisper_model: Option<PathBuf>,

    /// Path or executable name for local whisper-cli
    #[arg(
        long,
        global = true,
        env = "OE_WHISPER_BIN",
        default_value = DEFAULT_WHISPER_BIN
    )]
    whisper_bin: PathBuf,

    /// Base URL for local Ollama server hosting Clef (/v1/systemone)
    #[arg(
        long,
        global = true,
        env = "OE_OLLAMA_URL",
        default_value = DEFAULT_OLLAMA_URL
    )]
    ollama_url: String,

    /// Clef Decision model name in Ollama (default: clef-flash 9B; e.g. clef 27B)
    #[arg(
        long,
        global = true,
        env = "OE_CLEF_MODEL",
        default_value = DEFAULT_CLEF_MODEL
    )]
    clef_model: String,

    /// Path or executable name for local `rclone` binary used by `--kind rclone` Sources
    #[arg(long, global = true, env = "OE_RCLONE_BIN")]
    rclone_bin: Option<PathBuf>,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum CliSourceKind {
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
enum CliDecisionKind {
    Noul,
    Choice,
    Score,
}

#[derive(Debug, Subcommand)]
enum Commands {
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
    },
    /// Continuously sync registered Sources incrementally in the background on a fixed interval
    Watch {
        /// Watch only the named Source
        #[arg(long)]
        source: Option<String>,
        /// Delay in seconds between incremental sync passes (default: 60)
        #[arg(long, default_value_t = 60)]
        interval_secs: u64,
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
    Search {
        /// Natural-language search query text
        #[arg(required_unless_present_any = ["image", "decision"])]
        query: Option<String>,
        /// Reference image path for visual similarity search across Images and video Segments
        #[arg(long, conflicts_with = "query")]
        image: Option<PathBuf>,
        /// Restrict matches to a named Source
        #[arg(long)]
        source: Option<String>,
        /// Filter matches by stored Decision (`key=outcome` or `key`); repeatable
        #[arg(long = "decision", value_name = "KEY[=OUTCOME]")]
        decision: Vec<String>,
        /// Minimum calibrated confidence threshold for `--decision` filters (0.0..=1.0)
        #[arg(long)]
        min_confidence: Option<f64>,
        /// Minimum numeric score threshold for `--decision` filters on score questions
        #[arg(long)]
        min_score: Option<f64>,
        /// Maximum number of Matches to return
        #[arg(long, default_value_t = DEFAULT_SEARCH_LIMIT)]
        limit: usize,
        /// Maximum snippet length in characters
        #[arg(long, default_value_t = DEFAULT_MAX_SNIPPET_CHARS)]
        max_snippet_chars: usize,
        /// Optional minimum cosine similarity floor for visual matches (default 0.18 for text queries, 0.0 for --image)
        #[arg(long, allow_hyphen_values = true)]
        min_visual_similarity: Option<f32>,
        /// Include the reference image itself in `--image` similarity search results
        #[arg(long, default_value_t = false)]
        include_self: bool,
    },
    /// Inspect a single Match locator (or locator#start_ms-end_ms) with bounded excerpts, keyframe, or Decisions
    Peek {
        /// Item locator or Segment timestamp locator (path or path#start_ms-end_ms)
        locator: String,
        /// Explicit Segment ID to inspect on a video Item
        #[arg(long)]
        segment: Option<i64>,
        /// Extract a bounded representative JPEG keyframe for a video Segment or Image
        #[arg(long)]
        keyframe: bool,
        /// Return a bounded, paginated speech transcript window for an audio or video Match
        #[arg(long)]
        transcript: bool,
        /// Include stored versioned Decisions for this Item or Segment
        #[arg(long)]
        decisions: bool,
        /// Maximum width/height in pixels for extracted keyframes
        #[arg(long, default_value_t = DEFAULT_PEEK_KEYFRAME_MAX_DIM)]
        keyframe_max_dim: u32,
        /// Maximum excerpt characters to return per Interpretation
        #[arg(long, default_value_t = DEFAULT_PEEK_MAX_CHARS)]
        max_chars: usize,
        /// Character offset into each Interpretation
        #[arg(long, default_value_t = 0)]
        offset: usize,
    },
    /// Evaluate a typed Clef Decision question over Catalog Matches or a list of text messages
    Triage {
        /// Search query selecting Catalog Matches to triage
        #[arg(long)]
        query: Option<String>,
        /// Restrict Catalog triage to a named Source
        #[arg(long)]
        source: Option<String>,
        /// Explicit Item or Segment locator(s) to triage; repeatable
        #[arg(long = "locator")]
        locators: Vec<String>,
        /// Triage all active Items in the Catalog (or `--source`)
        #[arg(long)]
        all: bool,
        /// Path to JSONL or plain-line text messages to triage (`-` for stdin)
        #[arg(long, conflicts_with_all = ["query", "locators", "all"])]
        messages: Option<String>,
        /// Question key (e.g. `clutter`, `bucket`, `urgency`)
        #[arg(long)]
        question: String,
        /// Instructions describing the typed Decision question
        #[arg(long)]
        instructions: String,
        /// Question kind: noul (yes/no), choice, or score
        #[arg(long, value_enum, default_value_t = CliDecisionKind::Noul)]
        kind: CliDecisionKind,
        /// Allowed option for `--kind choice` (repeat at least twice)
        #[arg(long = "option")]
        options: Vec<String>,
        /// Minimum numeric bound for `--kind score`
        #[arg(long, default_value_t = 0.0)]
        min: f64,
        /// Maximum numeric bound for `--kind score`
        #[arg(long, default_value_t = 10.0)]
        max: f64,
        /// Schema version tag stored alongside persisted Decisions
        #[arg(long, default_value = DEFAULT_DECISION_SCHEMA_VERSION)]
        schema_version: String,
        /// Filter triage output to candidates matching this Decision outcome (e.g. `yes`)
        #[arg(long)]
        expect: Option<String>,
        /// Minimum calibrated confidence threshold for selected candidates (0.0..=1.0)
        #[arg(long)]
        min_confidence: Option<f64>,
        /// Minimum numeric score threshold for selected candidates
        #[arg(long)]
        min_score: Option<f64>,
        /// Maximum number of top-ranked candidates to return
        #[arg(long)]
        top: Option<usize>,
        /// Maximum number of Catalog candidates to evaluate
        #[arg(long, default_value_t = 50)]
        limit: usize,
        /// Do not persist evaluated Decisions into the SQLite Catalog
        #[arg(long)]
        no_persist: bool,
    },
    /// Stage, inspect, and execute reversible Action plans (move, rename, archive, export, tag — never delete)
    Plan {
        #[command(subcommand)]
        command: PlanCommands,
    },
    /// Reverse the most recently executed Action plan (or a specific plan / Action journal entry)
    Undo {
        /// Specific Action plan ID to undo
        #[arg(long, conflicts_with = "action")]
        plan: Option<String>,
        /// Specific Action journal entry ID to undo
        #[arg(long, conflicts_with = "plan")]
        action: Option<i64>,
    },
    /// Run the standard MCP stdio server or print MCP client setup with the Privacy boundary notice
    Mcp {
        #[command(subcommand)]
        command: McpCommands,
    },
}

#[derive(Debug, Args)]
struct LaunchdSyncArgs {
    /// Sync only the named Source
    #[arg(long)]
    source: Option<String>,
    /// Fallback periodic sync interval in seconds (default: 300; note launchd also applies ThrottleInterval=30s)
    #[arg(long, default_value_t = DEFAULT_LAUNCHD_INTERVAL_SECS)]
    interval_secs: u64,
    /// Video Segment window duration in seconds
    #[arg(long)]
    segment_window_secs: Option<u64>,
    /// LaunchAgent label (default: com.organize-everything.sync)
    #[arg(long)]
    label: Option<String>,
    /// Omit WatchPaths and rely solely on StartInterval
    #[arg(long, default_value_t = false)]
    no_watch_paths: bool,
}

#[derive(Debug, Subcommand)]
enum LaunchdCommands {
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
        /// LaunchAgent label (default: com.organize-everything.sync)
        #[arg(long)]
        label: Option<String>,
        /// Override plist path (default: ~/Library/LaunchAgents/<label>.plist)
        #[arg(long)]
        plist_path: Option<PathBuf>,
    },
    /// Unload the LaunchAgent from launchctl (unless --no-load) and remove its plist file
    Uninstall {
        /// LaunchAgent label (default: com.organize-everything.sync)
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

#[derive(Debug, Subcommand)]
enum McpCommands {
    /// Serve the Catalog and Action interface over standard MCP JSON-RPC 2.0 stdio transport
    Serve {
        /// Optional path to an ApprovalPolicy JSON or TOML file (defaults to confirm-all)
        #[arg(long)]
        policy: Option<PathBuf>,
        /// Reject `approved_by_owner: true` from MCP Agents so only Actions matched by the Approval policy execute
        #[arg(long, env = "OE_MCP_POLICY_ONLY_EXECUTION", default_value_t = false)]
        policy_only_execution: bool,
    },
    /// Print the explicit Privacy boundary warning and copy-paste MCP Agent JSON configuration
    Setup {
        /// Optional path to an ApprovalPolicy JSON or TOML file to include in the generated args
        #[arg(long)]
        policy: Option<PathBuf>,
        /// Include `--policy-only-execution` in the generated MCP Agent configuration
        #[arg(long, env = "OE_MCP_POLICY_ONLY_EXECUTION", default_value_t = false)]
        policy_only_execution: bool,
    },
}

#[derive(Debug, Subcommand)]
enum PlanCommands {
    /// Stage a previewable Action plan in SQLite without touching disk
    Propose {
        /// Load proposed Actions from a JSON file
        #[arg(long)]
        plan_file: Option<PathBuf>,
        /// Propose moving an Item (`--move <SRC> <DST>`); repeatable
        #[arg(
            long = "move",
            num_args = 2,
            value_names = ["SRC", "DST"],
            action = ArgAction::Append
        )]
        moves: Vec<String>,
        /// Propose renaming an Item in place (`--rename <SRC> <NEW_NAME>`); repeatable
        #[arg(
            long = "rename",
            num_args = 2,
            value_names = ["SRC", "NEW_NAME"],
            action = ArgAction::Append
        )]
        renames: Vec<String>,
        /// Propose archiving an Item into `--dest <DIR>`; repeatable
        #[arg(long = "archive", value_name = "SRC")]
        archives: Vec<String>,
        /// Propose safely exporting/copying an Item (e.g. from Apple Photos) to a local file (`--export <SRC> <DST>`); repeatable
        #[arg(
            long = "export",
            num_args = 2,
            value_names = ["SRC", "DST"],
            action = ArgAction::Append
        )]
        exports: Vec<String>,
        /// Propose attaching a reversible tag to an Item in the Catalog (`--tag <LOCATOR> <TAG>`); repeatable
        #[arg(
            long = "tag",
            num_args = 2,
            value_names = ["LOCATOR", "TAG"],
            action = ArgAction::Append
        )]
        tags: Vec<String>,
        /// Destination directory for `--archive` Actions
        #[arg(long = "dest", value_name = "DIR")]
        dest: Option<String>,
        /// Path to an ApprovalPolicy JSON or TOML file (defaults to confirm-all)
        #[arg(long)]
        policy: Option<PathBuf>,
        /// Optional human-readable note stored with the Action plan
        #[arg(long)]
        note: Option<String>,
    },
    /// List staged, executed, and undone Action plans
    List,
    /// Show the full preview and approval status of a staged or executed Action plan
    Show {
        /// Action plan ID
        plan_id: String,
    },
    /// Execute a staged Action plan (requires `--yes` unless auto-approved by Approval policy)
    Execute {
        /// Action plan ID
        plan_id: String,
        /// Explicit Owner confirmation to execute actions not covered by auto-approve rules
        #[arg(long)]
        yes: bool,
    },
    /// Inspect the append-only Action journal
    Journal {
        /// Restrict journal output to a specific Action plan ID
        #[arg(long)]
        plan: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
enum SourceCommands {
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
}

fn default_catalog_path() -> PathBuf {
    if let Ok(home) = std::env::var("HOME")
        && !home.is_empty()
    {
        return PathBuf::from(home)
            .join(".local")
            .join("share")
            .join("organize-everything")
            .join("catalog.sqlite");
    }
    PathBuf::from("catalog.sqlite")
}

fn resolve_default_helper_script() -> PathBuf {
    let relative = PathBuf::from("helpers/clipstral/clipstral_embed.py");
    if relative.is_file() {
        return relative;
    }
    if let Ok(exe) = std::env::current_exe() {
        for ancestor in exe.ancestors().skip(1).take(4) {
            let candidate = ancestor.join("helpers/clipstral/clipstral_embed.py");
            if candidate.is_file() {
                return candidate;
            }
        }
    }
    relative
}

fn build_visual_interpreter(
    cli: &Cli,
) -> Result<Option<Box<dyn VisualEmbeddingInterpreter>>, Box<dyn std::error::Error>> {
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

fn build_sync_interpreters(
    cli: &Cli,
    segment_window_secs: Option<u64>,
) -> Result<InterpreterSuite, Box<dyn std::error::Error>> {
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
    Ok(interpreters)
}

fn absolutize_path(path: &Path) -> PathBuf {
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

fn resolve_launchd_label(label: Option<&str>) -> String {
    label
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_LAUNCHD_LABEL)
        .to_string()
}

fn resolve_plist_path(plist_path: Option<&Path>, label: &str) -> PathBuf {
    plist_path
        .map(Path::to_path_buf)
        .unwrap_or_else(|| default_plist_path(label))
}

fn ensure_registered_source(
    catalog: &Catalog,
    source: Option<&str>,
) -> Result<Vec<organize_everything::connector::Source>, Box<dyn std::error::Error>> {
    let sources = catalog.list_sources()?;
    if let Some(target_source) = source
        && !sources.iter().any(|s| s.name == target_source)
    {
        return Err(format!("source '{target_source}' is not registered in this Catalog").into());
    }
    Ok(sources)
}

fn build_launchd_config_from_cli(
    cli: &Cli,
    catalog: &Catalog,
    catalog_path: &Path,
    args: &LaunchdSyncArgs,
) -> Result<LaunchdConfig, Box<dyn std::error::Error>> {
    let source = args.source.as_deref();
    let segment_window_secs = args.segment_window_secs;
    let label = resolve_launchd_label(args.label.as_deref());
    let no_watch_paths = args.no_watch_paths;

    let sources = ensure_registered_source(catalog, source)?;

    let watch_paths: Vec<String> = if no_watch_paths {
        Vec::new()
    } else {
        sources
            .iter()
            .filter(|s| source.is_none_or(|name| s.name == name))
            .filter(|s| matches!(s.kind, SourceKind::LocalFolder | SourceKind::IcloudDrive))
            .map(|s| s.root_locator.clone())
            .collect()
    };

    let start_interval_secs = if args.interval_secs == 0 {
        if watch_paths.is_empty() {
            return Err(
                "LaunchAgent requires either WatchPaths or a positive --interval-secs".into(),
            );
        }
        0
    } else {
        args.interval_secs
    };

    let resolved_catalog = absolutize_path(catalog_path);
    let exe_path = std::env::current_exe()
        .map(|p| absolutize_path(&p).to_string_lossy().into_owned())
        .unwrap_or_else(|_| "oe".to_string());

    let mut program_arguments = vec![
        exe_path,
        "--catalog".to_string(),
        resolved_catalog.to_string_lossy().into_owned(),
    ];

    if cli.visual {
        program_arguments.push("--visual".to_string());
    }
    if let Some(ref cmd) = cli.clipstral_cmd {
        program_arguments.push("--clipstral-cmd".to_string());
        program_arguments.push(cmd.clone());
    } else if let Some(ref helper) = cli.clipstral_helper {
        program_arguments.push("--clipstral-helper".to_string());
        program_arguments.push(absolutize_path(helper).to_string_lossy().into_owned());
    } else if cli.visual {
        let resolved_helper = resolve_default_helper_script();
        if resolved_helper.is_file() {
            program_arguments.push("--clipstral-helper".to_string());
            program_arguments.push(
                absolutize_path(&resolved_helper)
                    .to_string_lossy()
                    .into_owned(),
            );
        }
    }
    if cli.clipstral_model != DEFAULT_CLIPSTRAL_MODEL {
        program_arguments.push("--clipstral-model".to_string());
        program_arguments.push(cli.clipstral_model.clone());
    }
    if let Some(ref preset) = cli.clipstral_preset {
        program_arguments.push("--clipstral-preset".to_string());
        program_arguments.push(preset.clone());
    }
    if let Some(ref speech_cmd) = cli.speech_cmd {
        program_arguments.push("--speech-cmd".to_string());
        program_arguments.push(speech_cmd.clone());
    }
    if let Some(ref whisper_model) = cli.whisper_model {
        program_arguments.push("--whisper-model".to_string());
        program_arguments.push(
            absolutize_path(whisper_model)
                .to_string_lossy()
                .into_owned(),
        );
    }
    if cli.whisper_bin != Path::new(DEFAULT_WHISPER_BIN) {
        program_arguments.push("--whisper-bin".to_string());
        let resolved_bin = if cli.whisper_bin.components().count() > 1 {
            absolutize_path(&cli.whisper_bin)
        } else {
            cli.whisper_bin.clone()
        };
        program_arguments.push(resolved_bin.to_string_lossy().into_owned());
    }
    if let Some(ref rclone_bin) = cli.rclone_bin {
        program_arguments.push("--rclone-bin".to_string());
        let resolved_bin = if rclone_bin.components().count() > 1 {
            absolutize_path(rclone_bin)
        } else {
            rclone_bin.clone()
        };
        program_arguments.push(resolved_bin.to_string_lossy().into_owned());
    }

    program_arguments.push("sync".to_string());
    if let Some(src) = source {
        program_arguments.push("--source".to_string());
        program_arguments.push(src.to_string());
    }
    if let Some(secs) = segment_window_secs {
        program_arguments.push("--segment-window-secs".to_string());
        program_arguments.push(secs.to_string());
    }

    let working_directory = std::env::current_dir().ok().map(|p| absolutize_path(&p));
    let (stdout_log_path, stderr_log_path) =
        default_log_paths_for_catalog(&resolved_catalog, &label);
    Ok(LaunchdConfig {
        label,
        program_arguments,
        watch_paths,
        start_interval_secs,
        throttle_interval_secs: DEFAULT_LAUNCHD_THROTTLE_SECS,
        working_directory,
        stdout_log_path,
        stderr_log_path,
        env_path: Some(default_launchd_path_env()),
    })
}

fn build_speech_interpreter(
    cli: &Cli,
) -> Result<Option<Box<dyn SpeechInterpreter>>, Box<dyn std::error::Error>> {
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

fn parse_decision_filter_arg(
    raw: &str,
    min_confidence: Option<f64>,
    min_score: Option<f64>,
) -> Result<DecisionFilter, Box<dyn std::error::Error>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("--decision value must not be empty".into());
    }
    let mut filter = if let Some((key, outcome)) = trimmed.split_once('=') {
        let key = key.trim();
        let outcome = outcome.trim();
        if key.is_empty() || outcome.is_empty() {
            return Err(format!("invalid --decision '{raw}'; expected KEY or KEY=OUTCOME").into());
        }
        DecisionFilter::new(key).with_outcome(outcome)
    } else {
        DecisionFilter::new(trimmed)
    };
    if let Some(mc) = min_confidence {
        filter = filter.with_min_confidence(mc);
    }
    if let Some(ms) = min_score {
        filter = filter.with_min_score(ms);
    }
    Ok(filter)
}

fn load_triage_messages(source: &str) -> Result<Vec<TriageTextInput>, Box<dyn std::error::Error>> {
    let raw = if source == "-" {
        let mut buf = String::new();
        std::io::stdin().read_to_string(&mut buf)?;
        buf
    } else {
        std::fs::read_to_string(source)?
    };

    let mut messages = Vec::new();
    for (idx, line) in raw.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.starts_with('{') {
            let val: serde_json::Value = serde_json::from_str(trimmed)?;
            let id = val
                .get("id")
                .and_then(serde_json::Value::as_str)
                .map(str::to_string)
                .unwrap_or_else(|| format!("line-{}", idx + 1));
            let text = val
                .get("text")
                .or_else(|| val.get("content"))
                .or_else(|| val.get("body"))
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| {
                    format!(
                        "JSONL message on line {} missing string 'text' field",
                        idx + 1
                    )
                })?
                .to_string();
            messages.push(TriageTextInput::new(id, text));
        } else {
            messages.push(TriageTextInput::new(
                format!("line-{}", idx + 1),
                trimmed.to_string(),
            ));
        }
    }
    Ok(messages)
}

fn run(cli: Cli) -> Result<(), Box<dyn std::error::Error>> {
    // Handle `oe mcp setup` without requiring or creating a Catalog SQLite file.
    if let Commands::Mcp {
        command:
            McpCommands::Setup {
                ref policy,
                policy_only_execution,
            },
    } = cli.command
    {
        let command = std::env::current_exe()
            .ok()
            .and_then(|p| p.to_str().map(str::to_string))
            .unwrap_or_else(|| "oe".to_string());
        let snippet = build_mcp_client_config_with_options(
            &command,
            cli.catalog.as_deref(),
            policy.as_deref(),
            policy_only_execution,
        );
        if cli.json {
            let payload = serde_json::json!({
                "privacy_boundary_notice": privacy_boundary_notice(),
                "mcpServers": snippet["mcpServers"]
            });
            println!("{}", serde_json::to_string_pretty(&payload)?);
        } else {
            println!("=== PRIVACY BOUNDARY WARNING (ADR 0006) ===");
            println!("{}", privacy_boundary_notice());
            println!();
            println!("Add this snippet to your MCP client configuration:");
            println!("{}", serde_json::to_string_pretty(&snippet)?);
        }
        return Ok(());
    }

    // Handle `oe launchd status` and `oe launchd uninstall` without requiring a Catalog file.
    if let Commands::Launchd {
        command:
            LaunchdCommands::Status {
                ref label,
                ref plist_path,
            },
    } = cli.command
    {
        let resolved_label = resolve_launchd_label(label.as_deref());
        let resolved_plist = resolve_plist_path(plist_path.as_deref(), &resolved_label);
        let status = launchd_status(&resolved_plist, &resolved_label);
        if cli.json {
            println!("{}", serde_json::to_string_pretty(&status)?);
        } else {
            println!("LaunchAgent '{}':", status.label);
            println!(
                "  plist:  {} (installed={})",
                status.plist_path, status.plist_installed
            );
            println!("  loaded: {}", status.loaded);
            if let Some(ref detail) = status.launchctl_detail {
                println!("  detail: {detail}");
            }
        }
        return Ok(());
    }
    if let Commands::Launchd {
        command:
            LaunchdCommands::Uninstall {
                ref label,
                ref plist_path,
                no_load,
            },
    } = cli.command
    {
        let resolved_label = resolve_launchd_label(label.as_deref());
        let resolved_plist = resolve_plist_path(plist_path.as_deref(), &resolved_label);
        let unloaded = if no_load {
            false
        } else {
            launchd_unload(&resolved_label)?
        };
        let removed = remove_launchd_plist(&resolved_plist)?;
        if cli.json {
            println!(
                "{}",
                serde_json::to_string_pretty(&serde_json::json!({
                    "label": resolved_label,
                    "plist_path": resolved_plist.display().to_string(),
                    "unloaded": unloaded,
                    "removed": removed,
                }))?
            );
        } else {
            println!(
                "Uninstalled LaunchAgent '{}' (unloaded={}, removed={}, plist={})",
                resolved_label,
                unloaded,
                removed,
                resolved_plist.display()
            );
        }
        return Ok(());
    }

    // Handle message-list triage without requiring a Catalog SQLite file.
    if let Commands::Triage {
        messages: Some(ref msg_source),
        ref question,
        ref instructions,
        kind,
        ref options,
        min,
        max,
        ref schema_version,
        ref expect,
        min_confidence,
        min_score,
        top,
        ..
    } = cli.command
    {
        let q = build_cli_decision_question(
            question,
            instructions,
            kind,
            options,
            min,
            max,
            schema_version,
        )?;
        let msgs = load_triage_messages(msg_source)?;
        let interpreter = OllamaClefInterpreter::new(&cli.ollama_url, &cli.clef_model);
        let mut opts = TriageOptions::default().with_persist(false);
        if let Some(exp) = expect {
            opts = opts.with_expected_outcome(exp);
        }
        if let Some(mc) = min_confidence {
            opts = opts.with_min_confidence(mc);
        }
        if let Some(ms) = min_score {
            opts = opts.with_min_score(ms);
        }
        if let Some(k) = top {
            opts = opts.with_top_k(k);
        }

        let report = triage_texts(&msgs, std::slice::from_ref(&q), &interpreter, &opts)?;
        if cli.json {
            println!("{}", serde_json::to_string_pretty(&report)?);
        } else {
            println!(
                "Triaged {} messages -> {} selected:",
                report.evaluated,
                report.selected.len()
            );
            for item in &report.selected {
                let summary = item
                    .decisions
                    .iter()
                    .map(|d| format!("{}={} ({:.2})", d.question_key, d.outcome, d.confidence))
                    .collect::<Vec<_>>()
                    .join(", ");
                println!(
                    "[{:.4}] {} ({}) — {}",
                    item.priority_score, item.id, summary, item.text
                );
            }
        }
        return Ok(());
    }

    let catalog_path = cli.catalog.clone().unwrap_or_else(default_catalog_path);
    let mut catalog = Catalog::open(&catalog_path)?;
    if let Some(ref rclone_bin) = cli.rclone_bin {
        catalog.set_rclone_bin(Some(rclone_bin.clone()));
    }

    match &cli.command {
        Commands::Source { command } => match command {
            SourceCommands::Add { root, name, kind } => {
                let source_kind: SourceKind = (*kind).into();
                let resolved_root = match root {
                    Some(r) if !r.trim().is_empty() => r.clone(),
                    _ => match source_kind {
                        SourceKind::IcloudDrive => IcloudDriveConnector::default_root()
                            .ok_or("could not resolve default macOS iCloud Drive root; pass <ROOT> explicitly")?
                            .to_string_lossy()
                            .into_owned(),
                        SourceKind::ApplePhotos => ApplePhotosConnector::default_root()
                            .ok_or("could not resolve default macOS Photos library; pass <ROOT> explicitly")?
                            .to_string_lossy()
                            .into_owned(),
                        SourceKind::LocalFolder => {
                            return Err("local source requires a folder <ROOT> path".into());
                        }
                        SourceKind::Rclone => {
                            return Err("rclone source requires a remote <ROOT> (e.g. `gdrive:Documents`)".into());
                        }
                    },
                };
                let source =
                    catalog.register_source(source_kind, &resolved_root, name.as_deref())?;
                if cli.json {
                    println!("{}", serde_json::to_string_pretty(&source)?);
                } else {
                    println!(
                        "Registered source '{}' ({}) -> {}",
                        source.name, source.kind, source.root_locator
                    );
                    println!(
                        "Privacy boundary: Catalog and Interpreters run locally on this Mac; \
                         indexed data stays on-host unless you connect a non-private cloud Agent."
                    );
                }
            }
            SourceCommands::List => {
                let sources = catalog.list_sources()?;
                if cli.json {
                    println!("{}", serde_json::to_string_pretty(&sources)?);
                } else if sources.is_empty() {
                    println!("No sources registered.");
                } else {
                    for s in sources {
                        println!("{} [{}] {}", s.name, s.kind, s.root_locator);
                    }
                }
            }
        },
        Commands::Sync {
            source,
            segment_window_secs,
        } => {
            let interpreters = build_sync_interpreters(&cli, *segment_window_secs)?;
            let reports = match source {
                Some(name) => vec![catalog.sync_source(name, &interpreters)?],
                None => catalog.sync_all_sources(&interpreters)?,
            };
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&reports)?);
            } else {
                for r in reports {
                    println!(
                        "Synced '{}': indexed={}, updated={}, skipped={}, stale={}, errors={}",
                        r.source_name,
                        r.indexed,
                        r.updated,
                        r.skipped,
                        r.marked_stale,
                        r.errors.len()
                    );
                    for err in &r.errors {
                        eprintln!("  error [{}]: {}", err.locator, err.message);
                    }
                }
            }
        }
        Commands::Watch {
            source,
            interval_secs,
            segment_window_secs,
            max_runs,
        } => {
            ensure_registered_source(&catalog, source.as_deref())?;
            if *max_runs == Some(0) {
                return Ok(());
            }
            let interpreters = build_sync_interpreters(&cli, *segment_window_secs)?;
            let mut tick: usize = 0;
            loop {
                tick += 1;
                let reports = match source {
                    Some(name) => vec![catalog.sync_source(name, &interpreters)?],
                    None => catalog.sync_all_sources(&interpreters)?,
                };
                if cli.json {
                    println!(
                        "{}",
                        serde_json::to_string(&serde_json::json!({
                            "tick": tick,
                            "reports": reports,
                        }))?
                    );
                } else {
                    for r in &reports {
                        println!(
                            "[watch #{tick}] '{}': indexed={}, updated={}, skipped={}, stale={}, errors={}",
                            r.source_name,
                            r.indexed,
                            r.updated,
                            r.skipped,
                            r.marked_stale,
                            r.errors.len()
                        );
                        for err in &r.errors {
                            eprintln!("  error [{}]: {}", err.locator, err.message);
                        }
                    }
                }
                if max_runs.is_some_and(|limit| tick >= limit) {
                    break;
                }
                if *interval_secs > 0 {
                    std::thread::sleep(Duration::from_secs(*interval_secs));
                }
            }
        }
        Commands::Launchd { command } => match command {
            LaunchdCommands::Status { .. } | LaunchdCommands::Uninstall { .. } => {
                unreachable!("handled prior to opening Catalog")
            }
            LaunchdCommands::Print { sync } => {
                let cfg = build_launchd_config_from_cli(&cli, &catalog, &catalog_path, sync)?;
                let xml = render_launchd_plist(&cfg);
                if cli.json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&serde_json::json!({
                            "label": cfg.label,
                            "program_arguments": cfg.program_arguments,
                            "watch_paths": cfg.watch_paths,
                            "start_interval_secs": cfg.start_interval_secs,
                            "plist_xml": xml,
                        }))?
                    );
                } else {
                    print!("{xml}");
                }
            }
            LaunchdCommands::Install {
                sync,
                plist_path,
                no_load,
            } => {
                let cfg = build_launchd_config_from_cli(&cli, &catalog, &catalog_path, sync)?;
                let target_plist = resolve_plist_path(plist_path.as_deref(), &cfg.label);
                write_launchd_plist(&target_plist, &cfg)?;
                let loaded = if *no_load {
                    false
                } else {
                    launchd_load(&target_plist, &cfg.label)?;
                    true
                };
                if cli.json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&serde_json::json!({
                            "label": cfg.label,
                            "plist_path": target_plist.display().to_string(),
                            "loaded": loaded,
                            "watch_paths": cfg.watch_paths,
                            "start_interval_secs": cfg.start_interval_secs,
                            "stdout_log_path": cfg.stdout_log_path.display().to_string(),
                            "stderr_log_path": cfg.stderr_log_path.display().to_string(),
                        }))?
                    );
                } else {
                    println!(
                        "Installed LaunchAgent '{}' -> {} (loaded={})",
                        cfg.label,
                        target_plist.display(),
                        loaded
                    );
                    println!(
                        "Logs: {} | {}",
                        cfg.stdout_log_path.display(),
                        cfg.stderr_log_path.display()
                    );
                }
            }
        },
        Commands::Search {
            query,
            image,
            source,
            decision,
            min_confidence,
            min_score,
            limit,
            max_snippet_chars,
            min_visual_similarity,
            include_self,
        } => {
            if let Some(visual) = build_visual_interpreter(&cli)? {
                catalog.set_visual_interpreter(Some(visual));
            }
            let mut decision_filters = Vec::with_capacity(decision.len());
            for raw in decision {
                decision_filters.push(parse_decision_filter_arg(raw, *min_confidence, *min_score)?);
            }

            let mut q = match (query, image) {
                (Some(text), None) => SearchQuery::new(text),
                (None, Some(img_path)) => {
                    SearchQuery::from_image(img_path).with_exclude_self(!*include_self)
                }
                (None, None) if !decision_filters.is_empty() => {
                    SearchQuery::from_decisions(decision_filters.clone())
                }
                _ => {
                    return Err(
                        "provide a search <QUERY>, --image <PATH>, or --decision <KEY[=OUTCOME]>"
                            .into(),
                    );
                }
            }
            .with_limit(*limit)
            .with_max_snippet_chars(*max_snippet_chars);

            if let Some(floor) = min_visual_similarity {
                if !floor.is_finite() || !(-1.0..=1.0).contains(floor) {
                    return Err(format!(
                        "--min-visual-similarity must be finite in -1.0..=1.0, got {floor}"
                    )
                    .into());
                }
                q = q.with_min_visual_similarity(*floor);
            }

            if query.is_some() || image.is_some() {
                for filter in decision_filters {
                    q = q.with_decision_filter(filter);
                }
            }

            if let Some(src) = source {
                q = q.with_source(src);
            }

            let matches = catalog.search(&q)?;
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&matches)?);
            } else if matches.is_empty() {
                println!("No matches.");
            } else {
                for m in matches {
                    let ts_suffix = match (m.start_ms, m.end_ms) {
                        (Some(s), Some(e)) => format!(" [{s}ms..{e}ms]"),
                        _ => String::new(),
                    };
                    println!(
                        "[{:.4}] ({}:{}) {}{} — {}",
                        m.score,
                        m.source_name,
                        m.interpretation_kind,
                        m.locator,
                        ts_suffix,
                        m.snippet
                    );
                }
            }
        }
        Commands::Peek {
            locator,
            segment,
            keyframe,
            transcript,
            decisions,
            keyframe_max_dim,
            max_chars,
            offset,
        } => {
            let mut req = PeekRequest::new(locator)
                .with_max_chars(*max_chars)
                .with_offset(*offset)
                .with_keyframe_max_dim(*keyframe_max_dim);
            if let Some(seg_id) = segment {
                req = req.with_segment_id(*seg_id);
            }
            if *keyframe {
                req = req.with_keyframe();
            }
            if *transcript {
                req = req.with_transcript();
            }
            if *decisions {
                req = req.with_decisions();
            }

            let result = catalog.peek(&req)?;
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&result)?);
            } else {
                println!(
                    "{} [source={}, kind={}, status={}, bytes={}]",
                    result.locator,
                    result.source_name,
                    result.media_kind,
                    result.status,
                    result.size_bytes
                );
                if !result.tags.is_empty() {
                    println!("tags: {}", result.tags.join(", "));
                }
                if let Some(seg) = &result.segment {
                    println!(
                        "segment: id={} index={} range={}ms..{}ms locator={}",
                        seg.id, seg.segment_index, seg.start_ms, seg.end_ms, seg.timestamp_locator
                    );
                }
                if let Some(kf) = &result.keyframe {
                    println!(
                        "keyframe: {}x{} {} @ {}ms ({} bytes; pass --json for base64 payload)",
                        kf.width, kf.height, kf.mime_type, kf.timestamp_ms, kf.byte_len
                    );
                }
                if let Some(tr) = &result.transcript {
                    let range_suffix = match (tr.start_ms, tr.end_ms) {
                        (Some(s), Some(e)) => format!(" range={s}ms..{e}ms"),
                        _ => String::new(),
                    };
                    println!(
                        "--- transcript ({}@{}) [offset={}, total_chars={}, truncated={}{}] ---",
                        tr.interpreter_name,
                        tr.interpreter_version,
                        tr.offset,
                        tr.total_chars,
                        tr.truncated,
                        range_suffix
                    );
                    println!("{}", tr.text);
                }
                for dec in &result.decisions {
                    println!(
                        "decision: {}@v{} ({}, {}) = {} [confidence={:.4}]",
                        dec.question_key,
                        dec.schema_version,
                        dec.model_id,
                        dec.decision_type,
                        dec.outcome,
                        dec.confidence
                    );
                }
                for ex in result.excerpts {
                    if result.transcript.is_some() && ex.kind == "transcript" {
                        continue;
                    }
                    println!(
                        "--- {} ({}@{}) [offset={}, total_chars={}, truncated={}] ---",
                        ex.kind,
                        ex.interpreter_name,
                        ex.interpreter_version,
                        ex.offset,
                        ex.total_chars,
                        ex.truncated
                    );
                    println!("{}", ex.text);
                }
            }
        }
        Commands::Triage {
            query,
            source,
            locators,
            all,
            messages: _,
            question,
            instructions,
            kind,
            options,
            min,
            max,
            schema_version,
            expect,
            min_confidence,
            min_score,
            top,
            limit,
            no_persist,
        } => {
            if let Some(visual) = build_visual_interpreter(&cli)? {
                catalog.set_visual_interpreter(Some(visual));
            }
            let q = build_cli_decision_question(
                question,
                instructions,
                *kind,
                options,
                *min,
                *max,
                schema_version,
            )?;

            let candidates = if !locators.is_empty() {
                let mut out = Vec::with_capacity(locators.len());
                for loc in locators {
                    out.push(catalog.match_for_locator(loc, DEFAULT_MAX_SNIPPET_CHARS)?);
                }
                out
            } else if let Some(query_text) = query {
                let mut sq = SearchQuery::new(query_text).with_limit(*limit);
                if let Some(src) = source {
                    sq = sq.with_source(src);
                }
                catalog.search(&sq)?
            } else if *all || source.is_some() {
                catalog.list_active_matches(source.as_deref(), *limit, DEFAULT_MAX_SNIPPET_CHARS)?
            } else {
                return Err(
                    "specify --query <TEXT>, --locator <PATH>, --all, --source <NAME>, or --messages <PATH>"
                        .into(),
                );
            };

            let interpreter = OllamaClefInterpreter::new(&cli.ollama_url, &cli.clef_model);
            let mut opts = TriageOptions::default().with_persist(!*no_persist);
            if let Some(exp) = expect {
                opts = opts.with_expected_outcome(exp);
            }
            if let Some(mc) = min_confidence {
                opts = opts.with_min_confidence(*mc);
            }
            if let Some(ms) = min_score {
                opts = opts.with_min_score(*ms);
            }
            if let Some(k) = top {
                opts = opts.with_top_k(*k);
            }

            let report = catalog.triage_matches(
                &candidates,
                std::slice::from_ref(&q),
                &interpreter,
                &opts,
            )?;
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                println!(
                    "Triaged {} catalog candidates -> {} selected:",
                    report.evaluated,
                    report.selected.len()
                );
                for item in &report.selected {
                    let summary = item
                        .decisions
                        .iter()
                        .map(|d| format!("{}={} ({:.2})", d.question_key, d.outcome, d.confidence))
                        .collect::<Vec<_>>()
                        .join(", ");
                    println!(
                        "[{:.4}] ({}) {} — {}",
                        item.priority_score, summary, item.matched.locator, item.matched.snippet
                    );
                }
            }
        }
        Commands::Plan { command } => match command {
            PlanCommands::Propose {
                plan_file,
                moves,
                renames,
                archives,
                exports,
                tags,
                dest,
                policy,
                note,
            } => {
                let mut proposed: Vec<ProposedAction> = Vec::new();
                let mut effective_note = note.clone();

                if let Some(file_path) = plan_file {
                    let input = ActionPlanInput::load_from_path(file_path)?;
                    if effective_note.is_none() {
                        effective_note = input.note;
                    }
                    proposed.extend(input.actions);
                }

                for [src, dst] in moves.as_chunks::<2>().0 {
                    proposed.push(ProposedAction::move_item(src, dst));
                }
                for [src, new_name] in renames.as_chunks::<2>().0 {
                    proposed.push(ProposedAction::rename(src, new_name)?);
                }
                for [src, dst] in exports.as_chunks::<2>().0 {
                    proposed.push(ProposedAction::export(src, dst));
                }
                for [locator, tag] in tags.as_chunks::<2>().0 {
                    proposed.push(ProposedAction::tag(locator, tag)?);
                }
                if !archives.is_empty() {
                    let archive_dir = dest.as_ref().ok_or(
                        "--archive requires --dest <DIR> specifying the archive directory",
                    )?;
                    for src in archives {
                        proposed.push(ProposedAction::archive(src, archive_dir)?);
                    }
                }

                let approval_policy = match policy {
                    Some(policy_path) => ApprovalPolicy::load_from_path(policy_path)?,
                    None => ApprovalPolicy::confirm_all(),
                };

                let plan = propose_action_plan(
                    &catalog,
                    &proposed,
                    &approval_policy,
                    effective_note.as_deref(),
                )?;
                if cli.json {
                    println!("{}", serde_json::to_string_pretty(&plan)?);
                } else {
                    print_action_plan(&plan);
                }
            }
            PlanCommands::List => {
                let plans = list_action_plans(&catalog)?;
                if cli.json {
                    println!("{}", serde_json::to_string_pretty(&plans)?);
                } else if plans.is_empty() {
                    println!("No action plans.");
                } else {
                    for p in &plans {
                        let approval = if p.all_auto_approved {
                            "auto_approved"
                        } else if p.approved_by_owner {
                            "approved_by_owner"
                        } else {
                            "requires_confirmation"
                        };
                        let note_suffix = p
                            .note
                            .as_deref()
                            .map(|n| format!(" — {n}"))
                            .unwrap_or_default();
                        println!(
                            "{} [status={}, actions={}, approval={}]{}",
                            p.id,
                            p.status,
                            p.actions.len(),
                            approval,
                            note_suffix
                        );
                    }
                }
            }
            PlanCommands::Show { plan_id } => {
                let plan = get_action_plan(&catalog, plan_id)?;
                if cli.json {
                    println!("{}", serde_json::to_string_pretty(&plan)?);
                } else {
                    print_action_plan(&plan);
                }
            }
            PlanCommands::Execute { plan_id, yes } => {
                let report = execute_plan(&mut catalog, plan_id, *yes)?;
                if cli.json {
                    println!("{}", serde_json::to_string_pretty(&report)?);
                } else {
                    println!(
                        "Executed plan {} ({} action(s), approved_by_owner={}, auto_approved={}):",
                        report.plan_id,
                        report.executed_count,
                        report.approved_by_owner,
                        report.auto_approved
                    );
                    for entry in &report.journal_entries {
                        println!(
                            "  #{} [{}] {} -> {}",
                            entry.id, entry.action_kind, entry.before_locator, entry.after_locator
                        );
                    }
                }
            }
            PlanCommands::Journal { plan } => {
                let entries = list_action_journal(&catalog, plan.as_deref())?;
                if cli.json {
                    println!("{}", serde_json::to_string_pretty(&entries)?);
                } else if entries.is_empty() {
                    println!("Action journal is empty.");
                } else {
                    for entry in &entries {
                        println!(
                            "#{} [{} status={} reversed={}] plan={} {} -> {}",
                            entry.id,
                            entry.action_kind,
                            entry.status,
                            entry.reversed,
                            entry.plan_id.as_deref().unwrap_or("-"),
                            entry.before_locator,
                            entry.after_locator
                        );
                    }
                }
            }
        },
        Commands::Undo { plan, action } => {
            let report = if let Some(plan_id) = plan {
                undo_plan(&mut catalog, plan_id)?
            } else if let Some(journal_id) = action {
                undo_action(&mut catalog, *journal_id)?
            } else {
                undo_last_plan(&mut catalog)?
            };
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                println!(
                    "Restored {} action(s){}:",
                    report.restored_count,
                    report
                        .plan_id
                        .as_deref()
                        .map(|pid| format!(" from plan {pid}"))
                        .unwrap_or_default()
                );
                for entry in &report.restored {
                    println!(
                        "  #{} [{}] {} -> {}",
                        entry.id, entry.action_kind, entry.before_locator, entry.after_locator
                    );
                }
            }
        }
        Commands::Mcp { command } => match command {
            McpCommands::Setup { .. } => unreachable!("handled prior to opening Catalog"),
            McpCommands::Serve {
                policy,
                policy_only_execution,
            } => {
                if let Some(visual) = build_visual_interpreter(&cli)? {
                    catalog.set_visual_interpreter(Some(visual));
                }
                let approval_policy = match policy {
                    Some(policy_path) => ApprovalPolicy::load_from_path(policy_path)?,
                    None => ApprovalPolicy::confirm_all(),
                };
                let decision_interpreter =
                    OllamaClefInterpreter::new(&cli.ollama_url, &cli.clef_model);

                eprintln!("organize-everything MCP server ready on stdio.");
                if *policy_only_execution {
                    eprintln!(
                        "Policy-only execution enabled: MCP Agents cannot set approved_by_owner=true."
                    );
                }
                eprintln!("{}", privacy_boundary_notice());

                let mut server = McpServer::new(catalog, approval_policy)
                    .with_decision_interpreter(Box::new(decision_interpreter))
                    .with_policy_only_execution(*policy_only_execution);
                let stdin = std::io::stdin();
                let stdout = std::io::stdout();
                server.serve_stdio(stdin.lock(), stdout.lock())?;
            }
        },
    }

    Ok(())
}

fn print_action_plan(plan: &ActionPlan) {
    let approval = if plan.all_auto_approved {
        "auto_approved"
    } else if plan.approved_by_owner {
        "approved_by_owner"
    } else {
        "requires_confirmation"
    };
    println!(
        "Plan {} [status={}, approval={}, actions={}]",
        plan.id,
        plan.status,
        approval,
        plan.actions.len()
    );
    if let Some(ref note) = plan.note {
        println!("Note: {note}");
    }
    for action in &plan.actions {
        let rule_suffix = action
            .matched_rule
            .as_deref()
            .map(|r| format!(" rule={r}"))
            .unwrap_or_default();
        println!(
            "  [{}] {} ({}{}): {} -> {}",
            action.action_index,
            action.kind,
            action.approval_status,
            rule_suffix,
            action.before_locator,
            action.after_locator
        );
    }
}

fn build_cli_decision_question(
    key: &str,
    instructions: &str,
    kind: CliDecisionKind,
    options: &[String],
    min: f64,
    max: f64,
    schema_version: &str,
) -> Result<DecisionQuestion, Box<dyn std::error::Error>> {
    let q = match kind {
        CliDecisionKind::Noul => DecisionQuestion::noul(key, instructions),
        CliDecisionKind::Choice => DecisionQuestion::choice(key, instructions, options.to_vec()),
        CliDecisionKind::Score => DecisionQuestion::score(key, instructions, min, max),
    }
    .with_schema_version(schema_version);
    q.validate()?;
    Ok(q)
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}
