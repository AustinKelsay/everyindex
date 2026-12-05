use clap::{Parser, Subcommand};
use organize_everything::catalog::{
    Catalog, DEFAULT_MAX_SNIPPET_CHARS, DEFAULT_PEEK_KEYFRAME_MAX_DIM, DEFAULT_PEEK_MAX_CHARS,
    DEFAULT_SEARCH_LIMIT, PeekRequest, SearchQuery,
};
use organize_everything::interpreter::{
    ClipstralSubprocessInterpreter, CommandSpeechInterpreter, DEFAULT_CLIPSTRAL_MODEL,
    DEFAULT_VIDEO_SEGMENT_WINDOW_MS, DEFAULT_WHISPER_BIN, InterpreterSuite, SpeechInterpreter,
    VisualEmbeddingInterpreter, WhisperCliSpeechInterpreter,
};
use std::path::PathBuf;
use std::process::ExitCode;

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

    #[command(subcommand)]
    command: Commands,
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
        /// Video Segment window duration in seconds (default 30, max 60 matching Clipstral)
        #[arg(long)]
        segment_window_secs: Option<u64>,
    },
    /// Search the Catalog and return compact Matches (lexical, hybrid RRF visual, or reference image)
    Search {
        /// Natural-language search query text
        #[arg(required_unless_present = "image")]
        query: Option<String>,
        /// Reference image path for visual similarity search across Images and video Segments
        #[arg(long, conflicts_with = "query")]
        image: Option<PathBuf>,
        /// Restrict matches to a named Source
        #[arg(long)]
        source: Option<String>,
        /// Maximum number of Matches to return
        #[arg(long, default_value_t = DEFAULT_SEARCH_LIMIT)]
        limit: usize,
        /// Maximum snippet length in characters
        #[arg(long, default_value_t = DEFAULT_MAX_SNIPPET_CHARS)]
        max_snippet_chars: usize,
    },
    /// Inspect a single Match locator (or locator#start_ms-end_ms) with bounded excerpts or keyframe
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
}

#[derive(Debug, Subcommand)]
enum SourceCommands {
    /// Register a local folder as a Source (indexed in place, never copied)
    Add {
        /// Path to the local folder to register
        path: PathBuf,
        /// Optional friendly name for this Source
        #[arg(long)]
        name: Option<String>,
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
        let interp = ClipstralSubprocessInterpreter::from_command_line(cmd, &cli.clipstral_model)?;
        return Ok(Some(Box::new(interp)));
    }
    if cli.visual || cli.clipstral_helper.is_some() {
        let script = cli
            .clipstral_helper
            .clone()
            .unwrap_or_else(resolve_default_helper_script);
        let interp = ClipstralSubprocessInterpreter::for_uv_helper(&script, &cli.clipstral_model);
        return Ok(Some(Box::new(interp)));
    }
    Ok(None)
}

fn build_speech_interpreter(
    cli: &Cli,
) -> Result<Option<Box<dyn SpeechInterpreter>>, Box<dyn std::error::Error>> {
    if let Some(ref cmd) = cli.speech_cmd {
        let interp = CommandSpeechInterpreter::from_command_line(cmd)?;
        return Ok(Some(Box::new(interp)));
    }
    if let Some(ref model_path) = cli.whisper_model {
        let interp =
            WhisperCliSpeechInterpreter::new(model_path).with_binary(&cli.whisper_bin);
        return Ok(Some(Box::new(interp)));
    }
    Ok(None)
}

fn run(cli: Cli) -> Result<(), Box<dyn std::error::Error>> {
    let catalog_path = cli.catalog.clone().unwrap_or_else(default_catalog_path);
    let mut catalog = Catalog::open(&catalog_path)?;

    match &cli.command {
        Commands::Source { command } => match command {
            SourceCommands::Add { path, name } => {
                let source = catalog.register_local_source(path, name.as_deref())?;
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
            let mut interpreters = InterpreterSuite::native();
            if let Some(secs) = segment_window_secs {
                let window_ms = (*secs as i64).saturating_mul(1000);
                interpreters = interpreters.with_video_segment_window_ms(window_ms);
            } else {
                interpreters =
                    interpreters.with_video_segment_window_ms(DEFAULT_VIDEO_SEGMENT_WINDOW_MS);
            }
            if let Some(visual) = build_visual_interpreter(&cli)? {
                interpreters = interpreters.with_visual(visual);
            }
            if let Some(speech) = build_speech_interpreter(&cli)? {
                interpreters = interpreters.with_speech(speech);
            }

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
        Commands::Search {
            query,
            image,
            source,
            limit,
            max_snippet_chars,
        } => {
            if let Some(visual) = build_visual_interpreter(&cli)? {
                catalog.set_visual_interpreter(Some(visual));
            }
            let mut q = match (query, image) {
                (Some(text), None) => SearchQuery::new(text),
                (None, Some(img_path)) => SearchQuery::from_image(img_path),
                _ => {
                    return Err("provide either a search <QUERY> or --image <PATH>".into());
                }
            }
            .with_limit(*limit)
            .with_max_snippet_chars(*max_snippet_chars);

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
    }

    Ok(())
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
