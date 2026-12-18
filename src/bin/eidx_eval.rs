//! `eidx-eval` — the two-tier synthetic and private Eval & regression harness CLI.
//!
//! `run` indexes an **Eval corpus** (or a private **Source**) into a scratch Catalog,
//! grades retrieval, Clef **Decision** calibration, and live **Agent** suites against
//! an **Answer key**, and writes a **Scorecard**; `compare` diffs two saved
//! Scorecards and enforces regression gates. See `crate::eval` (ADR 0010).

use clap::{Args, Parser, Subcommand, ValueEnum};
use everyindex::eval::{
    AgentEvalOptions, AnswerKey, ClefEvalOptions, DEFAULT_AGENT_TIMEOUT_SECS,
    DEFAULT_MAX_REGRESSION, DEFAULT_SEGMENT_WINDOW_SECS, DEFAULT_TOP_K, DiffStatus,
    RetrievalEvalOptions, canonicalize_with_existing_ancestor, compare_scorecards, diff_scorecards,
    evaluate_all_hard_gates, expand_tilde, find_unresolved_items_for_corpus,
    format_comparison_terminal, format_scorecard_terminal, has_hard_safety_failure, read_scorecard,
    run_agent_eval, run_agent_eval_scorecard, run_clef_eval, run_retrieval_and_clef_eval,
    run_retrieval_eval, utc_timestamp_filename, write_scorecard_atomic,
};
use everyindex::interpreter::{
    ClipstralSubprocessInterpreter, CommandSpeechInterpreter, DEFAULT_CLEF_MODEL,
    DEFAULT_CLIPSTRAL_MODEL, DEFAULT_CLIPSTRAL_PRESET, DEFAULT_OLLAMA_URL, DEFAULT_SEMANTIC_MODEL,
    DEFAULT_WHISPER_BIN, InterpreterSuite, OllamaClefInterpreter, OllamaTextEmbeddingInterpreter,
    SpeechInterpreter, VisualEmbeddingInterpreter, WhisperCliSpeechInterpreter,
};
use everyindex::mcp::privacy_boundary_notice;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

#[derive(Debug, Parser)]
#[command(
    name = "eidx-eval",
    version,
    about = "Two-tier synthetic and private Eval & Regression Harness for Everyindex"
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum EvalSuite {
    Retrieval,
    Clef,
    Agent,
    All,
}

impl EvalSuite {
    fn as_str(&self) -> &'static str {
        match self {
            EvalSuite::Retrieval => "retrieval",
            EvalSuite::Clef => "clef",
            EvalSuite::Agent => "agent",
            EvalSuite::All => "all",
        }
    }
}

#[derive(Debug, Args)]
struct RunArgs {
    /// Which eval suite to execute (default: retrieval)
    #[arg(long, value_enum, default_value_t = EvalSuite::Retrieval)]
    suite: EvalSuite,

    /// Path to the synthetic Eval corpus directory
    #[arg(long, default_value = "evals/corpus")]
    corpus: PathBuf,

    /// Path to the committed synthetic Answer key JSON
    #[arg(long, default_value = "evals/answer_key.json")]
    answer_key: PathBuf,

    /// Path to an off-repo private local Answer key JSON (never modifies committed files)
    #[arg(long)]
    private_answer_key: Option<PathBuf>,

    /// Path to the pinned Baseline Scorecard JSON (default: evals/baseline.json in synthetic mode)
    #[arg(long)]
    baseline: Option<PathBuf>,

    /// Skip Baseline loading and diffing (prints [NO BASELINE] and exits 0 unless hard safety gates or sync errors fail)
    #[arg(long, conflicts_with_all = ["baseline", "update_baseline"])]
    no_baseline: bool,

    /// Output directory for timestamped Scorecard JSON files (defaults to evals/results in synthetic mode, or ~/.local/share/everyindex/eval-results in private mode)
    #[arg(long)]
    out_dir: Option<PathBuf>,

    /// Atomically promote the new Scorecard to the --baseline path (refused on regressions or sync errors unless --force-baseline is set; hard safety gates, synthetic-mode sync errors, and private-mode referenced_sync_errors can never be bypassed)
    #[arg(long)]
    update_baseline: bool,

    /// Allow --update-baseline to overwrite an existing Baseline despite quality regression or coverage changes (never bypasses hard safety gates, synthetic-mode sync errors, or private-mode referenced_sync_errors; in private mode it may override unrelated sync-error increases)
    #[arg(long)]
    force_baseline: bool,

    /// Enable local Clipstral MLX visual embeddings for visual & reference-image queries
    #[arg(long, env = "EIDX_VISUAL")]
    visual: bool,

    /// Custom command line launching a Clipstral NDJSON helper (implies --visual)
    #[arg(long, env = "EIDX_CLIPSTRAL_CMD")]
    clipstral_cmd: Option<String>,

    /// Path to the disposable Python Clipstral helper script
    #[arg(long, env = "EIDX_CLIPSTRAL_HELPER")]
    clipstral_helper: Option<PathBuf>,

    /// Clipstral MLX model ID or local path
    #[arg(long, env = "EIDX_CLIPSTRAL_MODEL", default_value = DEFAULT_CLIPSTRAL_MODEL)]
    clipstral_model: String,

    /// Clipstral MLX weight preset (e.g. 4bit, 6bit, 8bit, fp16)
    #[arg(long, env = "EIDX_CLIPSTRAL_PRESET")]
    clipstral_preset: Option<String>,

    /// Custom local command line launching a speech-to-text transcriber emitting JSON spans on stdout
    #[arg(long, env = "EIDX_SPEECH_CMD")]
    speech_cmd: Option<String>,

    /// Path to a local whisper.cpp GGML model file for on-host speech transcription via whisper-cli
    #[arg(long, env = "EIDX_WHISPER_MODEL")]
    whisper_model: Option<PathBuf>,

    /// Path or executable name for local whisper-cli
    #[arg(long, env = "EIDX_WHISPER_BIN", default_value = DEFAULT_WHISPER_BIN)]
    whisper_bin: PathBuf,

    /// Path or executable name for local `tesseract` binary (default OCR on non-macOS; opt-in on macOS)
    #[arg(long, env = "EIDX_TESSERACT_BIN")]
    tesseract_bin: Option<PathBuf>,

    /// Tesseract OCR language tag (e.g. `eng`, `eng+deu`, `chi_sim`; default `eng`)
    #[arg(long, env = "EIDX_TESSERACT_LANG")]
    tesseract_lang: Option<String>,

    /// Video Segment window duration in seconds (overrides answer_key.default_segment_window_secs)
    #[arg(long)]
    segment_window_secs: Option<u64>,

    /// Local Ollama base URL for Clef /v1/systemone decision evaluation
    #[arg(long, env = "EIDX_OLLAMA_URL", default_value = DEFAULT_OLLAMA_URL)]
    ollama_url: String,

    /// Enable local semantic (dense text) search (ADR 0012): embeds the corpus with the Ollama
    /// model at --ollama-url, searches with it, and evaluates `semantic` queries
    #[arg(long, env = "EIDX_SEMANTIC")]
    semantic: bool,

    /// Ollama embedding model used by --semantic
    #[arg(long, env = "EIDX_SEMANTIC_MODEL", default_value = DEFAULT_SEMANTIC_MODEL)]
    semantic_model: String,

    /// Ollama Clef decision model ID (default: clef-flash; e.g. clef for 27B)
    #[arg(long, env = "EIDX_CLEF_MODEL", default_value = DEFAULT_CLEF_MODEL)]
    clef_model: String,

    /// Clutter-classification confidence threshold for Clef triage (overrides answer key; default: 0.85)
    #[arg(long)]
    clef_threshold: Option<f64>,

    /// Hard ceiling on Clef keeper false-positive rate at the clutter-classification threshold (overrides answer key; default: 0.0)
    #[arg(long)]
    max_keeper_fp_rate: Option<f64>,

    /// Maximum allowed drop/regression tolerance against Baseline before failing non-zero
    #[arg(long, default_value_t = DEFAULT_MAX_REGRESSION, allow_hyphen_values = true)]
    max_regression: f64,

    /// Include the live Pi MCP Agent suite alongside `--suite retrieval` or `--suite all`
    #[arg(long)]
    with_agent: bool,

    /// Path or executable name for the `pi` CLI used by the Agent eval suite
    #[arg(long, env = "EIDX_PI_BIN", default_value = "pi")]
    pi_bin: PathBuf,

    /// Optional model override forwarded to `pi --model <MODEL>` for the Agent eval suite
    #[arg(long, env = "EIDX_PI_MODEL")]
    pi_model: Option<String>,

    /// Path to the `eidx` binary wired into `.pi/mcp.json` for the Agent eval suite
    #[arg(long, env = "EIDX_BIN")]
    eidx_bin: Option<PathBuf>,

    /// Per-task timeout in seconds for each live Pi Agent task
    #[arg(long, env = "EIDX_AGENT_TIMEOUT_SECS", default_value_t = DEFAULT_AGENT_TIMEOUT_SECS)]
    agent_timeout_secs: u64,

    /// Emit machine-readable JSON output
    #[arg(long)]
    json: bool,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Run an evaluation suite in an isolated temporary Catalog and emit a Scorecard
    Run(Box<RunArgs>),

    /// Compare two saved Scorecard JSON files side-by-side (A = reference/before, B = candidate/after)
    Compare {
        /// Path to the reference ("before") Scorecard JSON file
        scorecard_a: PathBuf,

        /// Path to the candidate ("after") Scorecard JSON file
        scorecard_b: PathBuf,

        /// Maximum allowed drop/regression tolerance on gated quality metrics before failing
        #[arg(long, default_value_t = DEFAULT_MAX_REGRESSION, allow_hyphen_values = true)]
        max_regression: f64,

        /// Emit machine-readable JSON output
        #[arg(long)]
        json: bool,
    },
}

fn resolve_default_helper_script() -> PathBuf {
    let relative = PathBuf::from("helpers/clipstral/clipstral_embed.py");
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
                let candidate = ancestor.join("helpers/clipstral/clipstral_embed.py");
                if candidate.is_file() {
                    return candidate;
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
            .join("clipstral")
            .join("clipstral_embed.py");
        if installed.is_file() {
            return installed;
        }
    }
    relative
}

fn resolve_default_eidx_bin() -> PathBuf {
    let bin_name = if cfg!(windows) { "eidx.exe" } else { "eidx" };
    if let Ok(exe) = std::env::current_exe() {
        let mut bases = vec![exe.clone()];
        if let Ok(canonical) = std::fs::canonicalize(&exe)
            && canonical != exe
        {
            bases.push(canonical);
        }
        for base in bases {
            if let Some(dir) = base.parent() {
                let sibling = dir.join(bin_name);
                if sibling.is_file() {
                    return sibling;
                }
            }
        }
    }
    PathBuf::from("eidx")
}

fn resolve_default_private_out_dir() -> Result<PathBuf, Box<dyn std::error::Error>> {
    if let Some(home) = std::env::var_os("HOME")
        && !home.is_empty()
    {
        return Ok(PathBuf::from(home)
            .join(".local")
            .join("share")
            .join("everyindex")
            .join("eval-results"));
    }
    Err("cannot determine default private --out-dir because HOME is unset; pass --out-dir <PATH> explicitly".into())
}

fn resolve_path_for_containment(path: &Path) -> std::io::Result<PathBuf> {
    let expanded = expand_tilde(&path.to_string_lossy());
    let abs = if expanded.is_absolute() {
        expanded
    } else {
        std::env::current_dir()?.join(expanded)
    };
    Ok(canonicalize_with_existing_ancestor(&abs))
}

fn detect_repo_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    let mut push_if_new = |candidate: PathBuf| {
        if let Ok(resolved) = resolve_path_for_containment(&candidate)
            && !roots.contains(&resolved)
        {
            roots.push(resolved);
        }
    };

    if let Ok(cwd) = std::env::current_dir() {
        for ancestor in cwd.ancestors() {
            if ancestor.join(".git").exists() {
                push_if_new(ancestor.to_path_buf());
                break;
            }
        }
    }

    if let Ok(exe) = std::env::current_exe() {
        for ancestor in exe.ancestors().skip(1).take(6) {
            if ancestor.join(".git").exists()
                || (ancestor.join("Cargo.toml").is_file() && ancestor.join("evals").is_dir())
            {
                push_if_new(ancestor.to_path_buf());
                break;
            }
        }
    }

    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    if manifest_dir.is_dir() && manifest_dir.join("Cargo.toml").is_file() {
        push_if_new(manifest_dir.to_path_buf());
    }

    roots
}

fn is_resolved_path_inside_repo_root(resolved: &Path) -> bool {
    for root in detect_repo_roots() {
        if resolved == root || resolved.starts_with(&root) {
            return true;
        }
    }
    false
}

fn build_speech_interpreter(
    speech_cmd: Option<&str>,
    whisper_model: Option<&PathBuf>,
    whisper_bin: &Path,
) -> Result<Option<Box<dyn SpeechInterpreter>>, Box<dyn std::error::Error>> {
    if let Some(cmd) = speech_cmd {
        let interp = CommandSpeechInterpreter::from_command_line(cmd)?;
        return Ok(Some(Box::new(interp)));
    }
    if let Some(model_path) = whisper_model {
        let interp = WhisperCliSpeechInterpreter::new(model_path).with_binary(whisper_bin);
        return Ok(Some(Box::new(interp)));
    }
    Ok(None)
}

fn build_visual_interpreter(
    visual: bool,
    clipstral_cmd: Option<&str>,
    clipstral_helper: Option<&PathBuf>,
    clipstral_model: &str,
    clipstral_preset: Option<&str>,
) -> Result<Option<Box<dyn VisualEmbeddingInterpreter>>, Box<dyn std::error::Error>> {
    if let Some(cmd) = clipstral_cmd {
        let mut interp = ClipstralSubprocessInterpreter::from_command_line(cmd, clipstral_model)?;
        if let Some(preset) = clipstral_preset {
            interp = interp.with_preset(preset);
        }
        return Ok(Some(Box::new(interp)));
    }
    if visual || clipstral_helper.is_some() {
        let script = clipstral_helper
            .cloned()
            .unwrap_or_else(resolve_default_helper_script);
        let mut interp = ClipstralSubprocessInterpreter::for_uv_helper(&script, clipstral_model);
        if let Some(preset) = clipstral_preset {
            interp = interp.with_preset(preset);
        }
        return Ok(Some(Box::new(interp)));
    }
    Ok(None)
}

fn run_command(cli: Cli) -> Result<ExitCode, Box<dyn std::error::Error>> {
    match cli.command {
        Commands::Run(args) => {
            let RunArgs {
                suite,
                corpus,
                answer_key,
                private_answer_key,
                baseline,
                no_baseline,
                out_dir,
                update_baseline,
                force_baseline,
                visual,
                clipstral_cmd,
                clipstral_helper,
                clipstral_model,
                clipstral_preset,
                speech_cmd,
                whisper_model,
                whisper_bin,
                tesseract_bin,
                tesseract_lang,
                segment_window_secs,
                ollama_url,
                semantic,
                semantic_model,
                clef_model,
                clef_threshold,
                max_keeper_fp_rate,
                max_regression,
                with_agent,
                pi_bin,
                pi_model,
                eidx_bin,
                agent_timeout_secs,
                json,
            } = *args;
            // All four suites (`retrieval`, `clef`, `agent`, `all`) are active.

            if !max_regression.is_finite() || max_regression < 0.0 {
                return Err(format!(
                    "max-regression must be a finite number >= 0.0, got {max_regression}"
                )
                .into());
            }

            let effective_answer_key_path = private_answer_key
                .as_ref()
                .map(|p| expand_tilde(&p.to_string_lossy()))
                .unwrap_or_else(|| expand_tilde(&answer_key.to_string_lossy()));
            let key = AnswerKey::load(&effective_answer_key_path)?;
            let private_mode = private_answer_key.is_some() || !key.sources.is_empty();

            // Resolve --out-dir and --baseline ONCE (expanding `~` and canonicalizing existing ancestors)
            // so private-mode containment checks and filesystem writes operate on the EXACT same PathBuf.
            let raw_out_dir = match out_dir {
                Some(dir) => dir,
                None if private_mode => resolve_default_private_out_dir()?,
                None => PathBuf::from("evals/results"),
            };
            let effective_out_dir = resolve_path_for_containment(&raw_out_dir)?;

            if private_mode && is_resolved_path_inside_repo_root(&effective_out_dir) {
                return Err(format!(
                    "refusing private-mode --out-dir '{}' because it resolves inside the git repository (use an off-repo path such as ~/.local/share/everyindex/eval-results)",
                    effective_out_dir.display()
                )
                .into());
            }

            let resolved_explicit_baseline = match baseline.as_ref() {
                Some(base_path) => Some(resolve_path_for_containment(base_path)?),
                None => None,
            };

            if private_mode && update_baseline {
                match resolved_explicit_baseline.as_ref() {
                    None => {
                        return Err(
                            "refusing --update-baseline in private mode without an explicit off-repo --baseline <PATH> (protects committed evals/baseline.json)"
                                .into(),
                        );
                    }
                    Some(base_path) if is_resolved_path_inside_repo_root(base_path) => {
                        return Err(format!(
                            "refusing --update-baseline in private mode for '{}' because it resolves inside the git repository (use an off-repo path outside the repository)",
                            base_path.display()
                        )
                        .into());
                    }
                    Some(_) => {}
                }
            }

            if let Some(ref base_path) = resolved_explicit_baseline
                && !update_baseline
                && !base_path.is_file()
            {
                return Err(format!(
                    "explicit --baseline file not found: '{}' (pass --update-baseline to create it, or --no-baseline to run without a baseline)",
                    base_path.display()
                )
                .into());
            }

            let effective_baseline_path = if no_baseline {
                None
            } else if private_mode {
                resolved_explicit_baseline
            } else {
                Some(match resolved_explicit_baseline {
                    Some(p) => p,
                    None => resolve_path_for_containment(Path::new("evals/baseline.json"))?,
                })
            };

            // Warn on stderr if any expected_items / case items do not resolve under configured sources.
            if let Ok(warnings) = find_unresolved_items_for_corpus(&key, &corpus) {
                for warning in warnings {
                    eprintln!("warning: {warning}");
                }
            }

            let effective_segment_secs = segment_window_secs
                .or(key.default_segment_window_secs)
                .unwrap_or(DEFAULT_SEGMENT_WINDOW_SECS);

            let visual_requested = visual || clipstral_cmd.is_some() || clipstral_helper.is_some();
            let effective_recorded_preset = if !visual_requested {
                None
            } else if clipstral_cmd.is_some() {
                clipstral_preset.clone()
            } else {
                clipstral_preset
                    .clone()
                    .or_else(|| Some(DEFAULT_CLIPSTRAL_PRESET.to_string()))
            };

            let mut interpreters = InterpreterSuite::native()
                .with_video_segment_window_ms((effective_segment_secs as i64).saturating_mul(1000));
            let explicit_tess_bin = tesseract_bin.as_ref().filter(|p| !p.as_os_str().is_empty());
            let explicit_tess_lang = tesseract_lang.as_deref().filter(|s| !s.is_empty());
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
            }
            if (!matches!(suite, EvalSuite::Clef) || with_agent)
                && let Some(vis) = build_visual_interpreter(
                    visual,
                    clipstral_cmd.as_deref(),
                    clipstral_helper.as_ref(),
                    &clipstral_model,
                    clipstral_preset.as_deref(),
                )?
            {
                interpreters = interpreters.with_visual(vis);
            }
            if let Some(speech) = build_speech_interpreter(
                speech_cmd.as_deref(),
                whisper_model.as_ref(),
                &whisper_bin,
            )? {
                interpreters = interpreters.with_speech(speech);
            }
            if semantic {
                interpreters = interpreters.with_text_embedding(Box::new(
                    OllamaTextEmbeddingInterpreter::new(&ollama_url, &semantic_model),
                ));
            }

            let run_agent = matches!(suite, EvalSuite::Agent) || with_agent;
            if run_agent && private_mode {
                eprintln!("Privacy boundary: {}", privacy_boundary_notice());
            }

            let effective_eidx_bin = eidx_bin.unwrap_or_else(resolve_default_eidx_bin);
            let suite_label = if with_agent && suite != EvalSuite::Agent {
                format!("{}+agent", suite.as_str())
            } else {
                suite.as_str().to_string()
            };

            let agent_opts = AgentEvalOptions {
                corpus_dir: corpus.clone(),
                answer_key_path: effective_answer_key_path.clone(),
                private_mode,
                suite_label: suite_label.clone(),
                segment_window_secs: Some(effective_segment_secs),
                visual_enabled: visual_requested,
                clipstral_cmd: clipstral_cmd.clone(),
                clipstral_helper: clipstral_helper.clone(),
                clipstral_model: Some(clipstral_model.clone()),
                clipstral_preset: clipstral_preset.clone(),
                speech_cmd: speech_cmd.clone(),
                whisper_model: whisper_model.clone(),
                whisper_bin: Some(whisper_bin.clone()),
                pi_bin,
                pi_model,
                eidx_bin: effective_eidx_bin,
                task_timeout_secs: agent_timeout_secs,
                max_regression,
            };

            let mut scorecard = match suite {
                EvalSuite::Retrieval => {
                    let opts = RetrievalEvalOptions {
                        corpus_dir: corpus,
                        answer_key_path: effective_answer_key_path,
                        private_mode,
                        suite_label,
                        segment_window_secs: Some(effective_segment_secs),
                        clipstral_model: Some(clipstral_model),
                        clipstral_preset: effective_recorded_preset,
                        max_regression,
                        top_k: DEFAULT_TOP_K,
                    };
                    run_retrieval_eval(&key, &opts, &interpreters)?
                }
                EvalSuite::Clef => {
                    let decision_interpreter = OllamaClefInterpreter::new(&ollama_url, &clef_model);
                    let opts = ClefEvalOptions {
                        corpus_dir: corpus,
                        answer_key_path: effective_answer_key_path,
                        private_mode,
                        suite_label,
                        segment_window_secs: Some(effective_segment_secs),
                        confidence_threshold: clef_threshold,
                        max_keeper_fp_rate,
                        max_regression,
                    };
                    run_clef_eval(&key, &opts, &interpreters, &decision_interpreter)?
                }
                EvalSuite::All => {
                    let decision_interpreter = if key.clef.cases.is_empty() {
                        None
                    } else {
                        Some(OllamaClefInterpreter::new(&ollama_url, &clef_model))
                    };
                    let opts = RetrievalEvalOptions {
                        corpus_dir: corpus,
                        answer_key_path: effective_answer_key_path,
                        private_mode,
                        suite_label,
                        segment_window_secs: Some(effective_segment_secs),
                        clipstral_model: Some(clipstral_model),
                        clipstral_preset: effective_recorded_preset,
                        max_regression,
                        top_k: DEFAULT_TOP_K,
                    };
                    run_retrieval_and_clef_eval(
                        &key,
                        &opts,
                        clef_threshold,
                        max_keeper_fp_rate,
                        &interpreters,
                        decision_interpreter
                            .as_ref()
                            .map(|d| d as &dyn everyindex::interpreter::DecisionInterpreter),
                    )?
                }
                EvalSuite::Agent => run_agent_eval_scorecard(&key, &agent_opts, &interpreters)?,
            };

            if run_agent && suite != EvalSuite::Agent {
                let (agent_sync, agent_scorecard) =
                    run_agent_eval(&key, &agent_opts, &interpreters)?;
                scorecard.sync.merge(&agent_sync);
                scorecard.agent = Some(agent_scorecard);
            }
            std::fs::create_dir_all(&effective_out_dir)?;
            let scorecard_path =
                effective_out_dir.join(format!("scorecard-{}.json", utc_timestamp_filename()));
            write_scorecard_atomic(&scorecard_path, &scorecard)?;

            // Always diff against existing Baseline BEFORE deciding whether to promote.
            let existing_baseline = match effective_baseline_path.as_ref() {
                Some(path) if path.is_file() => Some(read_scorecard(path)?),
                _ => None,
            };
            let baseline_diff = existing_baseline
                .as_ref()
                .map(|base| diff_scorecards(&scorecard, base, max_regression));

            let safety_failed = has_hard_safety_failure(&scorecard);
            let hard_gate_failures = evaluate_all_hard_gates(&scorecard, baseline_diff.as_ref());
            let hard_gate_blocked = !hard_gate_failures.is_empty();

            // Sync error gating:
            // - Synthetic mode: ANY sync_errors > 0 fails closed (exit 2, blocks --update-baseline even with --force-baseline).
            // - Private mode:
            //   - referenced_sync_errors > 0 ALWAYS fails closed (exit 2, blocks --update-baseline even with --force-baseline).
            //   - unrelated sync_errors > baseline.sync_errors fails normal runs (exit 2) and blocks --update-baseline unless --force-baseline is supplied.
            //   - unrelated sync_errors > 0 (not increasing above baseline) warns without exiting 2 and allows --update-baseline --force-baseline.
            let baseline_sync_increased = existing_baseline
                .as_ref()
                .is_some_and(|b| scorecard.sync.sync_errors > b.sync.sync_errors);
            let sync_errors_hard_blocked = if private_mode {
                scorecard.sync.referenced_sync_errors > 0
            } else {
                scorecard.sync.sync_errors > 0
            };
            let private_unrelated_sync_increased =
                private_mode && !sync_errors_hard_blocked && baseline_sync_increased;
            let private_unrelated_sync_warning = private_mode
                && scorecard.sync.sync_errors > 0
                && !sync_errors_hard_blocked
                && !private_unrelated_sync_increased;
            if private_unrelated_sync_warning {
                eprintln!(
                    "warning: private-mode sync encountered {} indexing error(s) on unrelated file(s) not referenced by the Answer key (referenced_sync_errors=0)",
                    scorecard.sync.sync_errors
                );
            } else if private_unrelated_sync_increased {
                eprintln!(
                    "warning: private-mode sync encountered {} indexing error(s) on unrelated file(s), increasing above Baseline ({})",
                    scorecard.sync.sync_errors,
                    existing_baseline
                        .as_ref()
                        .map(|b| b.sync.sync_errors)
                        .unwrap_or(0)
                );
            }

            let diff_regressed = baseline_diff
                .as_ref()
                .is_some_and(|d| d.status == DiffStatus::Regressed);

            let mut baseline_refusal_reasons = Vec::new();
            if hard_gate_blocked {
                baseline_refusal_reasons.extend(hard_gate_failures.clone());
            }
            if sync_errors_hard_blocked {
                if private_mode && scorecard.sync.referenced_sync_errors > 0 {
                    baseline_refusal_reasons.push(format!(
                        "sync encountered {} indexing error(s) on Answer-key-referenced item(s) (must be 0 to promote Baseline)",
                        scorecard.sync.referenced_sync_errors
                    ));
                } else {
                    baseline_refusal_reasons.push(format!(
                        "sync encountered {} indexing error(s) (must be 0 to promote Baseline)",
                        scorecard.sync.sync_errors
                    ));
                }
            } else if private_unrelated_sync_increased && !force_baseline {
                baseline_refusal_reasons.push(format!(
                    "private-mode sync encountered {} unrelated indexing error(s), increasing above Baseline ({}) (pass --force-baseline to promote private Baseline despite unrelated sync errors)",
                    scorecard.sync.sync_errors,
                    existing_baseline
                        .as_ref()
                        .map(|b| b.sync.sync_errors)
                        .unwrap_or(0)
                ));
            } else if private_unrelated_sync_warning && !force_baseline {
                baseline_refusal_reasons.push(format!(
                    "private-mode sync encountered {} unrelated indexing error(s) (pass --force-baseline to promote private Baseline despite unrelated sync errors)",
                    scorecard.sync.sync_errors
                ));
            }
            if diff_regressed
                && !force_baseline
                && let Some(ref diff) = baseline_diff
            {
                if diff.regressions.is_empty() {
                    baseline_refusal_reasons.push(
                        "candidate regressed against existing Baseline (pass --force-baseline to override non-safety regressions)"
                            .to_string(),
                    );
                } else {
                    for r in &diff.regressions {
                        if !baseline_refusal_reasons.contains(r) {
                            baseline_refusal_reasons.push(r.clone());
                        }
                    }
                }
            }
            let baseline_promotion_blocked = !baseline_refusal_reasons.is_empty();

            let baseline_updated = if update_baseline
                && !baseline_promotion_blocked
                && let Some(ref base_path) = effective_baseline_path
            {
                write_scorecard_atomic(base_path, &scorecard)?;
                Some(base_path.clone())
            } else {
                None
            };

            if json {
                let mut payload = serde_json::json!({
                    "scorecard_path": scorecard_path.display().to_string(),
                    "scorecard": scorecard,
                    "safety_failed": safety_failed,
                    "hard_gate_blocked": hard_gate_blocked,
                });
                if let Some(ref diff) = baseline_diff {
                    payload["baseline_diff"] = serde_json::to_value(diff)?;
                }
                if !hard_gate_failures.is_empty() {
                    payload["hard_gate_failures"] = serde_json::to_value(&hard_gate_failures)?;
                }
                if update_baseline && baseline_promotion_blocked {
                    payload["baseline_refusal_reasons"] =
                        serde_json::to_value(&baseline_refusal_reasons)?;
                }
                if let Some(ref base_path) = baseline_updated {
                    payload["baseline_updated"] =
                        serde_json::Value::String(base_path.display().to_string());
                }
                println!("{}", serde_json::to_string_pretty(&payload)?);
            } else {
                print!(
                    "{}",
                    format_scorecard_terminal(&scorecard, baseline_diff.as_ref())
                );
                println!("Saved Scorecard: {}", scorecard_path.display());
                if let Some(ref base_path) = baseline_updated {
                    println!("Updated Baseline: {}", base_path.display());
                } else if update_baseline && baseline_promotion_blocked {
                    eprintln!(
                        "Refused --update-baseline: {}",
                        baseline_refusal_reasons.join("; ")
                    );
                }
                if !update_baseline
                    && diff_regressed
                    && baseline_diff
                        .as_ref()
                        .is_some_and(|d| !d.coverage_mismatches.is_empty())
                {
                    if private_mode {
                        eprintln!(
                            "Hint: pass --no-baseline for a partial run without baseline gating."
                        );
                    } else {
                        eprintln!(
                            "Hint: pass --no-baseline for an offline/partial run without baseline gating, or run with --suite all --visual --whisper-model <PATH> (or --speech-cmd) to match evals/baseline.json."
                        );
                    }
                }
            }

            if update_baseline {
                if baseline_updated.is_some() {
                    return Ok(ExitCode::SUCCESS);
                }
                return Ok(ExitCode::from(1));
            }
            if hard_gate_blocked
                || sync_errors_hard_blocked
                || private_unrelated_sync_increased
                || diff_regressed
            {
                return Ok(ExitCode::from(2));
            }
            Ok(ExitCode::SUCCESS)
        }

        Commands::Compare {
            scorecard_a,
            scorecard_b,
            max_regression,
            json,
        } => {
            let a = read_scorecard(&scorecard_a)?;
            let b = read_scorecard(&scorecard_b)?;
            let comparison = compare_scorecards(
                &a,
                &b,
                scorecard_a.display().to_string(),
                scorecard_b.display().to_string(),
                max_regression,
            )?;

            if json {
                println!("{}", serde_json::to_string_pretty(&comparison)?);
            } else {
                print!("{}", format_comparison_terminal(&comparison));
            }

            if comparison.passed {
                Ok(ExitCode::SUCCESS)
            } else {
                Ok(ExitCode::from(1))
            }
        }
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run_command(cli) {
        Ok(code) => code,
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}
