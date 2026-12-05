use clap::{Parser, Subcommand, ValueEnum};
use organize_everything::catalog::{
    Catalog, DEFAULT_MAX_SNIPPET_CHARS, DEFAULT_PEEK_KEYFRAME_MAX_DIM, DEFAULT_PEEK_MAX_CHARS,
    DEFAULT_SEARCH_LIMIT, DecisionFilter, PeekRequest, SearchQuery, TriageOptions, TriageTextInput,
    triage_texts,
};
use organize_everything::interpreter::{
    ClipstralSubprocessInterpreter, CommandSpeechInterpreter, DEFAULT_CLEF_MODEL,
    DEFAULT_CLIPSTRAL_MODEL, DEFAULT_DECISION_SCHEMA_VERSION, DEFAULT_OLLAMA_URL,
    DEFAULT_VIDEO_SEGMENT_WINDOW_MS, DEFAULT_WHISPER_BIN, DecisionQuestion, InterpreterSuite,
    OllamaClefInterpreter, SpeechInterpreter, VisualEmbeddingInterpreter,
    WhisperCliSpeechInterpreter,
};
use std::io::Read;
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

    #[command(subcommand)]
    command: Commands,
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
        /// Video Segment window duration in seconds (default 30, max 60 matching Clipstral)
        #[arg(long)]
        segment_window_secs: Option<u64>,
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
            decision,
            min_confidence,
            min_score,
            limit,
            max_snippet_chars,
        } => {
            if let Some(visual) = build_visual_interpreter(&cli)? {
                catalog.set_visual_interpreter(Some(visual));
            }
            let mut decision_filters = Vec::with_capacity(decision.len());
            for raw in decision {
                decision_filters.push(parse_decision_filter_arg(
                    raw,
                    *min_confidence,
                    *min_score,
                )?);
            }

            let mut q = match (query, image) {
                (Some(text), None) => SearchQuery::new(text),
                (None, Some(img_path)) => SearchQuery::from_image(img_path),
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

            let report =
                catalog.triage_matches(&candidates, std::slice::from_ref(&q), &interpreter, &opts)?;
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
    }

    Ok(())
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
