//! `eidx doctor` — non-destructive local environment and Catalog diagnostics.
//!
//! Checks required and optional local tools, local OCR support (Apple Vision / Tesseract),
//! Clipstral helper resolution, local Ollama models, native app permissions, local Tailnet
//! configuration and aggregate Catalog statistics. No peer probes or Source scans.

use super::{Cli, CliResult, absolutize_path, resolve_default_helper_script};
use everyindex::catalog::{Catalog, CatalogStats};
use everyindex::connector::contacts::{ACCESS_HINT, Authorization};
use everyindex::connector::{
    AppleMailConnector, AppleMessagesConnector, AppleNotesConnector, ApplePhotosConnector,
    AppleVoiceMemosConnector, BrowserConnector, BrowserFamily, SourceKind,
};
use everyindex::connector::{calendar, reminders};
use everyindex::interpreter::{
    HttpRerankInterpreter, OpenAiTextEmbeddingInterpreter, probe_ollama_models,
};
use everyindex::peer::{Registry, service};
use everyindex::query_log::{query_log_path, query_log_size};
use serde::Serialize;
use std::{
    fs, io,
    path::{Path, PathBuf},
    time::Duration,
};

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "snake_case")]
enum CheckStatus {
    Ok,
    Warn,
    Error,
}

impl CheckStatus {
    fn tag(&self) -> &'static str {
        match self {
            CheckStatus::Ok => "OK",
            CheckStatus::Warn => "WARN",
            CheckStatus::Error => "ERROR",
        }
    }
}

#[derive(Debug, Clone, Serialize)]
struct DoctorCheck {
    name: String,
    status: CheckStatus,
    detail: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    hint: Option<String>,
}

#[derive(Debug, Serialize)]
struct DoctorReport {
    version: String,
    ok: bool,
    catalog_exists: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    catalog_stats: Option<CatalogStats>,
    #[serde(skip_serializing_if = "Option::is_none")]
    catalog_error: Option<String>,
    checks: Vec<DoctorCheck>,
}

const DOCTOR_BINARY_PROBE_TIMEOUT: Duration = Duration::from_secs(5);

fn check_binary(name: &str, bin: &Path, args: &[&str], hint: &str) -> DoctorCheck {
    use everyindex::interpreter::{BinaryProbeOutcome, probe_binary_with_timeout};
    let explicit_path = bin.to_string_lossy().chars().any(std::path::is_separator);
    match probe_binary_with_timeout(bin, args, DOCTOR_BINARY_PROBE_TIMEOUT) {
        BinaryProbeOutcome::Available => DoctorCheck {
            name: name.to_string(),
            status: CheckStatus::Ok,
            detail: "available".into(),
            hint: None,
        },
        BinaryProbeOutcome::NonZero(code) => DoctorCheck {
            name: name.to_string(),
            status: CheckStatus::Warn,
            detail: match code {
                Some(c) => format!("exited with status {c}"),
                None => "terminated by signal".into(),
            },
            hint: Some(hint.to_string()),
        },
        BinaryProbeOutcome::TimedOut => DoctorCheck {
            name: name.to_string(),
            status: CheckStatus::Warn,
            detail: "timed out".into(),
            hint: Some(hint.to_string()),
        },
        BinaryProbeOutcome::NotFound => DoctorCheck {
            name: name.to_string(),
            status: CheckStatus::Warn,
            detail: if explicit_path {
                "not found".into()
            } else {
                "not found on PATH".into()
            },
            hint: Some(hint.to_string()),
        },
        BinaryProbeOutcome::IoError(kind) => DoctorCheck {
            name: name.to_string(),
            status: CheckStatus::Warn,
            detail: format!("cannot run tool ({kind})"),
            hint: Some(hint.to_string()),
        },
    }
}

fn check_ocr(cli: &Cli) -> Vec<DoctorCheck> {
    let mut out = Vec::new();
    let explicit_bin = cli
        .tesseract_bin
        .as_ref()
        .filter(|p| !p.as_os_str().is_empty());
    let check_tesseract = |bin: &Path| {
        if let Some(lang) = cli.tesseract_lang.as_deref().filter(|s| !s.is_empty())
            && everyindex::interpreter::validate_tesseract_lang(lang).is_err()
        {
            return DoctorCheck {
                name: "tesseract_ocr".to_string(),
                status: CheckStatus::Warn,
                detail: "invalid tesseract language configuration".to_string(),
                hint: Some(
                    "Set --tesseract-lang or EIDX_TESSERACT_LANG to a valid Tesseract language tag (e.g. `eng` or `eng+deu`)."
                        .to_string(),
                ),
            };
        }
        check_binary(
            "tesseract_ocr",
            bin,
            &["--version"],
            "Install Tesseract OCR (e.g. `apt install tesseract-ocr`) or set EIDX_TESSERACT_BIN for image, video slide, and scanned-PDF OCR.",
        )
    };
    if cfg!(target_os = "macos") {
        out.push(DoctorCheck {
            name: "apple_vision_ocr".to_string(),
            status: CheckStatus::Ok,
            detail: "macOS native Apple Vision OCR compiled in".to_string(),
            hint: None,
        });
        if let Some(bin) = explicit_bin {
            out.push(check_tesseract(bin));
        }
    } else {
        let bin = explicit_bin
            .map(PathBuf::as_path)
            .unwrap_or_else(|| Path::new(everyindex::interpreter::DEFAULT_TESSERACT_BIN));
        out.push(check_tesseract(bin));
    }
    out
}

pub(super) fn contacts_authorization() -> Option<Authorization> {
    #[cfg(target_os = "macos")]
    return Some(everyindex::connector::contacts::apple_contacts_status());
    #[cfg(not(target_os = "macos"))]
    None
}

pub(super) fn calendar_authorization() -> Option<calendar::Authorization> {
    #[cfg(target_os = "macos")]
    return Some(calendar::apple_calendar_status());
    #[cfg(not(target_os = "macos"))]
    None
}

fn check_apple_calendar(access: calendar::Authorization) -> DoctorCheck {
    DoctorCheck {
        name: "apple_calendar".into(),
        status: if access.readable() {
            CheckStatus::Ok
        } else {
            CheckStatus::Warn
        },
        detail: access.as_str().into(),
        hint: (!access.readable()).then(|| calendar::ACCESS_HINT.into()),
    }
}

pub(super) fn reminders_authorization() -> Option<reminders::Authorization> {
    #[cfg(target_os = "macos")]
    return Some(reminders::apple_reminders_status());
    #[cfg(not(target_os = "macos"))]
    None
}

fn check_apple_reminders(access: reminders::Authorization) -> DoctorCheck {
    DoctorCheck {
        name: "apple_reminders".into(),
        status: if access.readable() {
            CheckStatus::Ok
        } else {
            CheckStatus::Warn
        },
        detail: access.as_str().into(),
        hint: (!access.readable()).then(|| reminders::ACCESS_HINT.into()),
    }
}

fn check_apple_contacts(access: Authorization) -> DoctorCheck {
    DoctorCheck {
        name: "apple_contacts".into(),
        status: if access.readable() {
            CheckStatus::Ok
        } else {
            CheckStatus::Warn
        },
        detail: access.as_str().into(),
        hint: (access != Authorization::Authorized).then(|| ACCESS_HINT.into()),
    }
}

fn check_clipstral_helper(cli: &Cli) -> DoctorCheck {
    if cli.no_visual {
        return DoctorCheck {
            name: "clipstral_helper".to_string(),
            status: CheckStatus::Ok,
            detail: "MLX helper unused while visual search is disabled".into(),
            hint: None,
        };
    }
    if cli.visual_url().is_some() {
        return DoctorCheck {
            name: "clipstral_helper".to_string(),
            status: CheckStatus::Ok,
            detail: "MLX helper unused with local HTTP visual embeddings".into(),
            hint: None,
        };
    }
    let helper = cli
        .clipstral_helper
        .clone()
        .unwrap_or_else(resolve_default_helper_script);
    if helper.is_file() {
        let resolved = absolutize_path(&helper);
        let has_lock = resolved
            .parent()
            .is_some_and(|dir| dir.join("uv.lock").is_file());
        DoctorCheck {
            name: "clipstral_helper".to_string(),
            status: CheckStatus::Ok,
            detail: format!(
                "available (uv.lock: {})",
                if has_lock { "present" } else { "absent" }
            ),
            hint: None,
        }
    } else {
        DoctorCheck {
            name: "clipstral_helper".to_string(),
            status: CheckStatus::Warn,
            detail: "not found".into(),
            hint: Some(
                "Run from the repository checkout, symlink `eidx` from target/release, or pass --clipstral-helper <PATH>."
                    .to_string(),
            ),
        }
    }
}

fn check_visual_search(cli: &Cli) -> DoctorCheck {
    let name = "visual_search".to_string();
    if cli.no_visual {
        return DoctorCheck {
            name,
            status: CheckStatus::Ok,
            detail: if cli.visual_disabled_by_config {
                "disabled (config.toml)".into()
            } else {
                "disabled (--no-visual)".into()
            },
            hint: None,
        };
    }
    if let Some(url) = cli.visual_url() {
        return http_model_check(
            name,
            "visual embeddings",
            everyindex::interpreter::HttpVisualEmbeddingInterpreter::probe(url, cli.visual_model())
                .is_ok(),
            "Check the loopback --visual-url and use a 1024-dimensional --visual-model.",
        );
    }
    if cli.clipstral_cmd.is_some() {
        return DoctorCheck {
            name,
            status: CheckStatus::Ok,
            detail: "custom EIDX_CLIPSTRAL_CMD configured".into(),
            hint: None,
        };
    }
    if cli.visual || cli.clipstral_helper.is_some() {
        if !everyindex::interpreter::helper_platform_supported(
            std::env::consts::OS,
            std::env::consts::ARCH,
        ) {
            return DoctorCheck {
                name,
                status: CheckStatus::Warn,
                detail: "Clipstral MLX needs Apple Silicon".into(),
                hint: Some(
                    "Configure --visual-url for local HTTP multimodal visual embeddings on this host."
                        .into(),
                ),
            };
        }
        return DoctorCheck {
            name,
            status: CheckStatus::Ok,
            detail: "Clipstral MLX enabled".into(),
            hint: None,
        };
    }
    DoctorCheck {
        name,
        status: CheckStatus::Ok,
        detail: "off (pass --visual or --visual-url to enable)".into(),
        hint: None,
    }
}

fn check_uv_binary(cli: &Cli) -> DoctorCheck {
    let mlx_supported = everyindex::interpreter::helper_platform_supported(
        std::env::consts::OS,
        std::env::consts::ARCH,
    );
    let mlx_unused = !mlx_supported
        || ((cli.no_visual || cli.visual_url().is_some())
            && (!cli.rerank_enabled()
                || cli.rerank_url().is_some()
                || std::env::var_os("EIDX_RERANK_CMD").is_some_and(|v| !v.is_empty())));
    if mlx_unused {
        return DoctorCheck {
            name: "uv".to_string(),
            status: CheckStatus::Ok,
            detail: "unused without MLX helpers".into(),
            hint: None,
        };
    }
    check_binary(
        "uv",
        Path::new("uv"),
        &["--version"],
        "Install uv for the local Clipstral MLX visual helper: `brew install uv`.",
    )
}

fn check_whisper_cli(cli: &Cli) -> DoctorCheck {
    if cli.speech_url().is_some() {
        return DoctorCheck {
            name: "whisper_cli".to_string(),
            status: CheckStatus::Ok,
            detail: "unused with local HTTP speech transcription".into(),
            hint: None,
        };
    }
    check_binary(
        "whisper_cli",
        &cli.whisper_bin,
        &["--help"],
        "Optional: install whisper.cpp (`brew install whisper-cpp`) and pass --whisper-model, or configure --speech-url.",
    )
}

fn check_speech_transcription(cli: &Cli) -> DoctorCheck {
    let name = "speech_transcription".to_string();
    if let Some(url) = cli.speech_url() {
        return http_model_check(
            name,
            "speech transcription",
            everyindex::interpreter::HttpSpeechInterpreter::probe(url, cli.speech_model.as_deref())
                .is_ok(),
            "Check the loopback --speech-url and --speech-model (OpenAI /v1/audio/transcriptions or whisper-server /inference).",
        );
    }
    if let Some(raw_model) = cli.speech_model.as_deref()
        && everyindex::interpreter::validate_speech_model(raw_model).is_err()
    {
        return DoctorCheck {
            name,
            status: CheckStatus::Warn,
            detail: "invalid --speech-model value".into(),
            hint: Some("Remove control characters from --speech-model / EIDX_SPEECH_MODEL.".into()),
        };
    }
    if cli.speech_cmd.is_some() {
        return DoctorCheck {
            name,
            status: CheckStatus::Ok,
            detail: "custom EIDX_SPEECH_CMD configured".into(),
            hint: None,
        };
    }
    if cli.whisper_model.is_some() {
        return DoctorCheck {
            name,
            status: CheckStatus::Ok,
            detail: "whisper-cli model configured".into(),
            hint: None,
        };
    }
    DoctorCheck {
        name,
        status: CheckStatus::Ok,
        detail: "off (pass --speech-url, --speech-cmd, or --whisper-model to enable)".into(),
        hint: None,
    }
}

fn check_query_log(cli: &Cli) -> DoctorCheck {
    let path = query_log_path(&cli.catalog_path());
    let size = query_log_size(&path);
    let name = "query_log".to_string();
    match (cli.query_log_enabled(), size) {
        (true, size) => DoctorCheck {
            name,
            status: CheckStatus::Ok,
            detail: format!(
                "on, {} bytes (query text and result ids, mode 0600, never leaves this machine)",
                size.unwrap_or(0)
            ),
            hint: Some(
                "`eidx query-log clear` deletes it; unset EIDX_QUERY_LOG or `eidx config unset query_log` to stop logging."
                    .into(),
            ),
        },
        (false, Some(size)) => DoctorCheck {
            name,
            status: CheckStatus::Ok,
            detail: format!("off, but a {size}-byte log remains"),
            hint: Some("Run `eidx query-log clear` to delete it.".into()),
        },
        (false, None) => DoctorCheck {
            name,
            status: CheckStatus::Ok,
            detail: "off (opt-in: --query-log or EIDX_QUERY_LOG=1)".into(),
            hint: None,
        },
    }
}

fn http_model_check(name: String, label: &str, ready: bool, hint: &str) -> DoctorCheck {
    DoctorCheck {
        name,
        status: if ready {
            CheckStatus::Ok
        } else {
            CheckStatus::Warn
        },
        detail: format!(
            "local HTTP {label} {}",
            if ready {
                "ready"
            } else {
                "unavailable or invalid response"
            }
        ),
        hint: (!ready).then(|| hint.to_owned()),
    }
}

fn check_rerank_helper(cli: &Cli) -> DoctorCheck {
    if !cli.rerank_enabled() {
        let helper = cli.rerank_helper_path();
        let present = helper.is_file();
        return DoctorCheck {
            name: "rerank_helper".into(),
            status: CheckStatus::Ok,
            detail: format!(
                "{} (reranking off (--no-rerank or EIDX_RERANK=0))",
                if present { "available" } else { "not found" }
            ),
            hint: None,
        };
    }
    if cli.rerank_url().is_some() {
        return DoctorCheck {
            name: "rerank_helper".into(),
            status: CheckStatus::Ok,
            detail: "MLX helper unused with local HTTP reranking".into(),
            hint: None,
        };
    }
    if std::env::var_os("EIDX_RERANK_CMD").is_some_and(|v| !v.is_empty()) {
        return DoctorCheck {
            name: "rerank_helper".into(),
            status: CheckStatus::Ok,
            detail: "MLX helper unused with custom EIDX_RERANK_CMD".into(),
            hint: None,
        };
    }
    if !everyindex::interpreter::helper_platform_supported(
        std::env::consts::OS,
        std::env::consts::ARCH,
    ) {
        return DoctorCheck {
            name: "rerank_helper".into(),
            status: CheckStatus::Ok,
            detail: "MLX helper needs Apple Silicon; configure --rerank-url for local HTTP text reranking".into(),
            hint: None,
        };
    }
    let helper = cli.rerank_helper_path();
    let present = helper.is_file();
    DoctorCheck {
        name: "rerank_helper".into(),
        status: if present { CheckStatus::Ok } else { CheckStatus::Warn },
        detail: format!("{} (reranking on)", if present { "available" } else { "not found" }),
        hint: (!present).then(|| "Pass --rerank-helper <PATH>; install uv for the local helper. Search falls back if it is unavailable.".into()),
    }
}

fn check_rerank_model(cli: &Cli) -> DoctorCheck {
    use everyindex::interpreter::{
        RERANK_MODEL_DOWNLOAD_MB, helper_platform_supported, rerank_model_cached,
    };
    let name = "rerank_model".to_string();
    if !cli.rerank_enabled() {
        return DoctorCheck {
            name,
            status: CheckStatus::Ok,
            detail: "reranking is off".into(),
            hint: None,
        };
    }
    if let Some(url) = cli.rerank_url() {
        return http_model_check(
            name,
            "text reranker",
            HttpRerankInterpreter::probe(url, cli.rerank_model()).is_ok(),
            "Check the loopback --rerank-url and --rerank-model. Use /rerank for TEI or /v1/rerank for documents.",
        );
    }
    if std::env::var_os("EIDX_RERANK_CMD").is_some_and(|v| !v.is_empty()) {
        return DoctorCheck {
            name,
            status: CheckStatus::Ok,
            detail: "custom EIDX_RERANK_CMD configured".into(),
            hint: None,
        };
    }
    if !helper_platform_supported(std::env::consts::OS, std::env::consts::ARCH) {
        return DoctorCheck {
            name,
            status: CheckStatus::Ok,
            detail:
                "MLX needs Apple Silicon. Configure --rerank-url for local HTTP text reranking."
                    .into(),
            hint: None,
        };
    }
    if rerank_model_cached() {
        DoctorCheck {
            name,
            status: CheckStatus::Ok,
            detail: "cached".into(),
            hint: None,
        }
    } else {
        DoctorCheck {
            name,
            status: CheckStatus::Warn,
            detail: format!("missing ({RERANK_MODEL_DOWNLOAD_MB} MB unified multimodal model); search skips reranking until it is cached"),
            hint: Some("Run `eidx fetch-rerank-model` (also happens during `eidx sync`), or pass --no-rerank.".into()),
        }
    }
}

/// `qwen3-embedding:0.6b` matches itself; a bare `clef-flash` also matches `clef-flash:<tag>`.
fn has_model(models: &[String], wanted: &str) -> bool {
    models.iter().any(|name| {
        name == wanted
            || name
                .strip_prefix(wanted)
                .is_some_and(|rest| rest.starts_with(':'))
    })
}

fn check_ollama_and_clef(cli: &Cli, models: Option<&[String]>) -> DoctorCheck {
    if cli.triage_url().is_some() {
        return DoctorCheck {
            name: "ollama_clef".to_string(),
            status: CheckStatus::Ok,
            detail: "unused with local HTTP triage".into(),
            hint: None,
        };
    }
    let clef_model = &cli.clef_model;
    let display = if clef_model == everyindex::interpreter::DEFAULT_CLEF_MODEL {
        clef_model
    } else {
        "<configured-model>"
    };
    match models {
        Some(models) if has_model(models, clef_model) => DoctorCheck {
            name: "ollama_clef".to_string(),
            status: CheckStatus::Ok,
            detail: "Ollama reachable, Clef model available".into(),
            hint: None,
        },
        Some(models) => DoctorCheck {
            name: "ollama_clef".to_string(),
            status: CheckStatus::Warn,
            detail: format!(
                "Ollama reachable, but the Clef model is not pulled ({} local model(s))",
                models.len()
            ),
            hint: Some(format!(
                "Pull the Clef Decision model with `ollama pull {display}` for `eidx triage`, or configure --triage-url."
            )),
        },
        None => DoctorCheck {
            name: "ollama_clef".to_string(),
            status: CheckStatus::Warn,
            detail: "local Ollama not reachable".into(),
            hint: Some(format!(
                "Start Ollama (`ollama serve`) and pull `{display}` for `eidx triage`, or configure --triage-url."
            )),
        },
    }
}

fn check_triage_decision(cli: &Cli) -> DoctorCheck {
    let name = "triage_decision".to_string();
    if let Some(url) = cli.triage_url() {
        return http_model_check(
            name,
            "triage decision",
            everyindex::interpreter::HttpDecisionInterpreter::probe(
                url,
                cli.triage_model.as_deref(),
            )
            .is_ok(),
            "Check the loopback --triage-url and --triage-model (OpenAI /v1/chat/completions or /v1/systemone).",
        );
    }
    if let Some(raw_model) = cli.triage_model.as_deref()
        && everyindex::interpreter::validate_triage_model(raw_model).is_err()
    {
        return DoctorCheck {
            name,
            status: CheckStatus::Warn,
            detail: "invalid --triage-model value".into(),
            hint: Some("Remove control characters from --triage-model / EIDX_TRIAGE_MODEL.".into()),
        };
    }
    DoctorCheck {
        name,
        status: CheckStatus::Ok,
        detail: "uses Ollama Clef (pass --triage-url for a local HTTP server)".into(),
        hint: None,
    }
}

fn check_semantic_model(cli: &Cli, models: Option<&[String]>) -> DoctorCheck {
    let model = cli.semantic_model();
    let name = "semantic_search".to_string();
    if !cli.semantic_enabled() {
        return DoctorCheck {
            name,
            status: CheckStatus::Ok,
            detail: "off (--no-semantic, --semantic=false, or EIDX_SEMANTIC=0)".to_string(),
            hint: None,
        };
    }
    if let Some(url) = cli.semantic_url() {
        return http_model_check(
            name,
            "OpenAI-compatible embeddings",
            OpenAiTextEmbeddingInterpreter::probe(url, model).is_ok(),
            "Check the loopback --semantic-url and use a 1024-dimensional --semantic-model.",
        );
    }
    let display = if model == everyindex::interpreter::DEFAULT_SEMANTIC_MODEL {
        model
    } else {
        "<configured-model>"
    };
    let hint = Some(format!(
        "Semantic search is on by default. Install Ollama and run `ollama pull {display}`, or pass --no-semantic to turn it off; until then Sync skips it and search stays lexical + visual."
    ));
    match models {
        Some(models) if has_model(models, model) => DoctorCheck {
            name,
            status: CheckStatus::Ok,
            detail: "on, embedding model available".into(),
            hint: None,
        },
        Some(_) => DoctorCheck {
            name,
            status: CheckStatus::Warn,
            detail: "on, but the embedding model is not pulled".into(),
            hint,
        },
        None => DoctorCheck {
            name,
            status: CheckStatus::Warn,
            detail: "on, but local Ollama is not reachable".into(),
            hint,
        },
    }
}

// Open only fixed, known stores. Never enumerate entries or connect SQLite to a Source.
fn probe(root: &Path, files: &[&str], require_file: bool) -> io::Result<()> {
    fs::read_dir(root)?;
    for file in files {
        let path = root.join(file);
        match fs::metadata(&path) {
            Ok(meta) if meta.is_file() => {
                fs::File::open(path)?;
            }
            Ok(_) => return Err(io::Error::other("unexpected store type")),
            Err(e) if !require_file && e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Readiness {
    Readable,
    Missing,
    Denied,
    Unavailable,
    Explicit,
    #[serde(untagged)]
    AppleContacts(Authorization),
    #[serde(untagged)]
    AppleCalendar(calendar::Authorization),
    #[serde(untagged)]
    AppleReminders(reminders::Authorization),
}

impl Readiness {
    pub(super) fn description(self) -> &'static str {
        match self {
            Self::Readable => "readable",
            Self::Missing => "not present",
            Self::Denied => "permission denied",
            Self::Unavailable => "unavailable",
            Self::Explicit => "enter a root",
            Self::AppleContacts(access) => access.as_str(),
            Self::AppleCalendar(access) | Self::AppleReminders(access) => access.as_str(),
        }
    }
}

/// Only fixed labels and access states may appear in diagnostics.
#[derive(Serialize)]
pub(super) struct Store {
    pub kind: SourceKind,
    pub label: std::borrow::Cow<'static, str>,
    #[serde(skip)]
    pub root: Option<PathBuf>,
    pub readiness: Readiness,
}

impl Store {
    pub(super) fn apple_calendar(access: calendar::Authorization) -> Self {
        Self {
            kind: SourceKind::Calendar,
            label: std::borrow::Cow::Borrowed("Apple Calendar (live macOS)"),
            root: None,
            readiness: Readiness::AppleCalendar(access),
        }
    }

    pub(super) fn apple_reminders(access: reminders::Authorization) -> Self {
        Self {
            kind: SourceKind::Reminders,
            label: std::borrow::Cow::Borrowed("Apple Reminders (live macOS)"),
            root: None,
            readiness: Readiness::AppleReminders(access),
        }
    }

    pub(super) fn apple_contacts(access: Authorization) -> Self {
        Self {
            kind: SourceKind::Contacts,
            label: std::borrow::Cow::Borrowed("Apple Contacts (live macOS)"),
            root: None,
            readiness: Readiness::AppleContacts(access),
        }
    }

    pub(super) fn inspect(
        kind: SourceKind,
        label: impl Into<std::borrow::Cow<'static, str>>,
        root: Option<PathBuf>,
        files: &[&str],
        required: bool,
    ) -> Self {
        let readiness = match root.as_deref().map(|p| probe(p, files, required)) {
            Some(Ok(())) => Readiness::Readable,
            Some(Err(e)) if e.kind() == io::ErrorKind::NotFound => Readiness::Missing,
            Some(Err(e)) if e.kind() == io::ErrorKind::PermissionDenied => Readiness::Denied,
            _ => Readiness::Unavailable,
        };
        Self {
            kind,
            label: label.into(),
            root,
            readiness,
        }
    }
}

fn probe_browser(root: &Path, files: &[&str]) -> io::Result<()> {
    let meta = std::fs::symlink_metadata(root)?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err(io::Error::from(io::ErrorKind::NotFound));
    }
    std::fs::read_dir(root)?;
    let mut found_regular = false;
    for file in files {
        let path = root.join(file);
        match std::fs::symlink_metadata(&path) {
            Ok(meta) if meta.is_file() && !meta.file_type().is_symlink() => {
                std::fs::File::open(&path)?;
                found_regular = true;
            }
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
    }
    if found_regular {
        Ok(())
    } else {
        Err(io::Error::from(io::ErrorKind::NotFound))
    }
}

impl Store {
    fn inspect_browser(
        label: impl Into<std::borrow::Cow<'static, str>>,
        root: PathBuf,
        files: &[&str],
    ) -> Self {
        let readiness = match probe_browser(&root, files) {
            Ok(()) => Readiness::Readable,
            Err(e) if e.kind() == io::ErrorKind::NotFound => Readiness::Missing,
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied => Readiness::Denied,
            Err(_) => Readiness::Unavailable,
        };
        Self {
            kind: SourceKind::Browser,
            label: label.into(),
            root: Some(root),
            readiness,
        }
    }
}

pub(super) fn browser_stores() -> Vec<Store> {
    let discovered = BrowserConnector::discover_profiles();
    let mut stores = Vec::new();
    let has_home = std::env::var_os("HOME").is_some_and(|h| !h.is_empty());

    let push_profile =
        |stores: &mut Vec<Store>, profile: &everyindex::connector::DiscoveredBrowserProfile| {
            stores.push(Store::inspect_browser(
                profile.diagnostic_label(),
                profile.root.clone(),
                profile.probe_files(),
            ));
        };

    if cfg!(target_os = "macos") {
        let missing_state = if has_home {
            Readiness::Missing
        } else {
            Readiness::Unavailable
        };
        for fixed in [BrowserFamily::Ardia, BrowserFamily::Safari] {
            let mut matched = false;
            for profile in discovered.iter().filter(|p| p.family == fixed) {
                matched = true;
                push_profile(&mut stores, profile);
            }
            if !matched {
                stores.push(Store {
                    kind: SourceKind::Browser,
                    label: std::borrow::Cow::Borrowed(fixed.label()),
                    root: None,
                    readiness: missing_state,
                });
            }
        }
        for profile in discovered
            .iter()
            .filter(|p| !matches!(p.family, BrowserFamily::Ardia | BrowserFamily::Safari))
        {
            push_profile(&mut stores, profile);
        }
    } else {
        for profile in &discovered {
            push_profile(&mut stores, profile);
        }
    }
    stores
}

pub(super) fn thunderbird_stores() -> Vec<Store> {
    AppleMailConnector::discover_thunderbird_profiles()
        .into_iter()
        .map(|profile| Store {
            kind: SourceKind::AppleMail,
            label: profile.diagnostic_label(),
            root: Some(profile.root),
            readiness: if profile.access_denied {
                Readiness::Denied
            } else {
                Readiness::Readable
            },
        })
        .collect()
}

fn check_mail_profiles() -> DoctorCheck {
    let stores = thunderbird_stores();
    if stores.is_empty() {
        return DoctorCheck {
            name: "mail_profiles".into(),
            status: CheckStatus::Ok,
            detail: "not present".into(),
            hint: None,
        };
    }
    let denied = stores.iter().any(|s| s.readiness == Readiness::Denied);
    let detail = stores
        .iter()
        .map(|s| format!("{} {}", s.label, s.readiness.description()))
        .collect::<Vec<_>>()
        .join(", ");
    DoctorCheck {
        name: "mail_profiles".into(),
        status: if denied {
            CheckStatus::Warn
        } else {
            CheckStatus::Ok
        },
        detail,
        hint: denied.then(|| "Check local file permissions on your Thunderbird profile.".into()),
    }
}

pub(super) fn native_stores() -> [(&'static str, Vec<Store>); 6] {
    fn group(
        name: &'static str,
        inspect: impl FnOnce() -> Vec<Store>,
    ) -> (&'static str, Vec<Store>) {
        (
            name,
            if cfg!(target_os = "macos") {
                inspect()
            } else {
                vec![]
            },
        )
    }
    [
        group("apple_photos_fda", || {
            vec![Store::inspect(
                SourceKind::ApplePhotos,
                "Photos",
                ApplePhotosConnector::default_root(),
                &["database/Photos.sqlite"],
                true,
            )]
        }),
        group("apple_notes_fda", || {
            vec![Store::inspect(
                SourceKind::AppleNotes,
                "Notes",
                AppleNotesConnector::default_root(),
                &["NoteStore.sqlite"],
                true,
            )]
        }),
        group("apple_voice_memos", || {
            vec![Store::inspect(
                SourceKind::AppleVoiceMemos,
                "Voice Memos",
                AppleVoiceMemosConnector::default_root(),
                &["CloudRecordings.db"],
                false,
            )]
        }),
        ("browser_profiles", browser_stores()),
        group("apple_messages_fda", || {
            vec![Store::inspect(
                SourceKind::AppleMessages,
                "Messages",
                AppleMessagesConnector::default_root(),
                &["chat.db"],
                true,
            )]
        }),
        group("apple_mail_fda", || {
            vec![Store::inspect(
                SourceKind::AppleMail,
                "Mail",
                AppleMailConnector::default_root(),
                &[],
                false,
            )]
        }),
    ]
}

fn native_checks() -> [DoctorCheck; 6] {
    native_stores().map(|(name, stores)| {
        let hint = if stores.iter().any(|s| s.readiness == Readiness::Denied) {
            Some("Grant Full Disk Access to your terminal or agent in System Settings -> Privacy & Security -> Full Disk Access.".into())
        } else if stores.iter().any(|s| s.readiness == Readiness::Unavailable) {
            Some("Check HOME and local file permissions.".into())
        } else {
            None
        };
        let detail = if stores.is_empty() {
            if name == "browser_profiles" {
                "not present".into()
            } else {
                "skipped (non-macOS)".into()
            }
        } else {
            stores.iter()
                .map(|s| format!("{} {}", s.label, s.readiness.description()))
                .collect::<Vec<_>>().join(", ")
        };
        DoctorCheck {
            name: name.into(),
            status: if hint.is_some() {CheckStatus::Warn} else {CheckStatus::Ok},
            detail,
            hint,
        }
    })
}

fn tailnet_peers(catalog: &Path) -> DoctorCheck {
    let (cli, connected) = match service::tailscale_ipv4() {
        Ok(Some(_)) => ("Tailscale connected", true),
        Ok(None) => ("Tailscale CLI available, not connected", false),
        Err(e) if e.kind() == io::ErrorKind::TimedOut => ("Tailscale CLI timed out", false),
        Err(_) => ("Tailscale CLI unavailable", false),
    };
    let peers = Registry::beside(catalog).list();
    let enabled_count = peers
        .as_ref()
        .map(|list| list.iter().filter(|p| p.enabled).count())
        .unwrap_or(0);
    let count = match &peers {
        Ok(_) => format!(
            "{enabled_count} enabled peer{}",
            if enabled_count == 1 { "" } else { "s" }
        ),
        Err(_) => "peer registry unreadable".into(),
    };
    let service_installed = service::installed();
    let installed = if service_installed {
        "installed"
    } else {
        "not installed"
    };
    let tailnet_in_use = enabled_count > 0 || service_installed;
    let hint = if peers.is_err() {
        Some("Check peers.json syntax and permissions beside the Catalog.".into())
    } else if !connected && tailnet_in_use {
        Some("Install or connect Tailscale and check tailscale ip -4. Use eidx peer status for live probes.".into())
    } else {
        None
    };
    DoctorCheck {
        name: "tailnet_peers".into(),
        status: if hint.is_some() {
            CheckStatus::Warn
        } else {
            CheckStatus::Ok
        },
        detail: format!("{cli}, {count}, default peer service {installed}"),
        hint,
    }
}

fn check_config_file(cli: &Cli) -> DoctorCheck {
    use everyindex::config::ConfigLoadStatus;
    match &cli.config_status {
        Some(ConfigLoadStatus::Loaded { count }) => DoctorCheck {
            name: "config_file".to_string(),
            status: CheckStatus::Ok,
            detail: format!("loaded {count} setting(s)"),
            hint: None,
        },
        Some(ConfigLoadStatus::NotPresent) | None => DoctorCheck {
            name: "config_file".to_string(),
            status: CheckStatus::Ok,
            detail: "not present (using defaults and environment)".to_string(),
            hint: None,
        },
        Some(ConfigLoadStatus::Disabled) => DoctorCheck {
            name: "config_file".to_string(),
            status: CheckStatus::Ok,
            detail: "disabled (--no-config / EIDX_NO_CONFIG)".to_string(),
            hint: None,
        },
        Some(ConfigLoadStatus::Invalid { summary }) => DoctorCheck {
            name: "config_file".to_string(),
            status: CheckStatus::Warn,
            detail: (*summary).to_string(),
            hint: Some(
                "Run `eidx config show` to inspect and fix the local config file, or pass `--no-config`."
                    .to_string(),
            ),
        },
    }
}

pub(crate) fn run_doctor(cli: &Cli) -> CliResult {
    let rclone_bin = cli
        .rclone_bin
        .clone()
        .unwrap_or_else(|| Path::new("rclone").to_path_buf());

    let ollama_base = cli.ollama_url.trim_end_matches('/');
    let need_ollama =
        cli.triage_url().is_none() || (cli.semantic_enabled() && cli.semantic_url().is_none());
    let ollama = if need_ollama {
        probe_ollama_models(ollama_base)
    } else {
        None
    };
    let mut checks = vec![check_config_file(cli)];
    checks.extend(check_ocr(cli));
    checks.extend([
        check_binary(
            "pdftotext",
            Path::new("pdftotext"),
            &["-v"],
            "Install Poppler for PDF text extraction: `brew install poppler`.",
        ),
        check_binary(
            "pdftoppm",
            Path::new("pdftoppm"),
            &["-v"],
            "Install Poppler for scanned PDF OCR fallback: `brew install poppler`.",
        ),
        check_binary(
            "ffmpeg",
            Path::new("ffmpeg"),
            &["-version"],
            "Install FFmpeg for video Segment frames & audio extraction: `brew install ffmpeg`.",
        ),
        check_binary(
            "ffprobe",
            Path::new("ffprobe"),
            &["-version"],
            "Install FFmpeg (includes ffprobe) for video duration probing: `brew install ffmpeg`.",
        ),
        check_uv_binary(cli),
        check_clipstral_helper(cli),
        check_visual_search(cli),
        check_rerank_helper(cli),
        check_rerank_model(cli),
        check_query_log(cli),
        check_whisper_cli(cli),
        check_speech_transcription(cli),
        check_ollama_and_clef(cli, ollama.as_deref()),
        check_triage_decision(cli),
        check_semantic_model(cli, ollama.as_deref()),
        check_binary(
            "rclone",
            &rclone_bin,
            &["version"],
            "Optional: install rclone (`brew install rclone`) to index Google Drive / cloud remotes.",
        ),
        tailnet_peers(&cli.catalog_path()),
    ]);
    checks.extend(native_checks());
    checks.push(check_mail_profiles());
    checks.extend(reminders_authorization().map(check_apple_reminders));
    checks.extend(calendar_authorization().map(check_apple_calendar));
    checks.extend(contacts_authorization().map(check_apple_contacts));

    let catalog_path = cli.catalog_path();
    let catalog_exists = catalog_path.is_file();
    let (catalog_stats, catalog_error) = if catalog_exists {
        match Catalog::open_readonly(&catalog_path).and_then(|c| c.stats()) {
            Ok(mut stats) => {
                // Per-Source names and locators belong in status, not diagnostics.
                stats.per_source.clear();
                (Some(stats), None)
            }
            Err(_) => {
                let msg = "Cannot read Catalog statistics".to_string();
                checks.push(DoctorCheck {
                    name: "catalog_db".to_string(),
                    status: CheckStatus::Error,
                    detail: msg.clone(),
                    hint: Some(
                        "Verify file permissions and SQLite integrity on the Catalog path."
                            .to_string(),
                    ),
                });
                (None, Some(msg))
            }
        }
    } else {
        (None, None)
    };

    let ok = !checks
        .iter()
        .any(|c| matches!(c.status, CheckStatus::Error));

    let report = DoctorReport {
        version: env!("CARGO_PKG_VERSION").to_string(),
        ok,
        catalog_exists,
        catalog_stats,
        catalog_error,
        checks,
    };

    if cli.json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        println!("Everyindex v{} — Local Environment Doctor", report.version);
        println!();
        for c in &report.checks {
            println!("[{:7}] {:18} {}", c.status.tag(), c.name, c.detail);
            if let Some(ref hint) = c.hint {
                println!("          hint: {hint}");
            }
        }
        println!();
        if let Some(ref stats) = report.catalog_stats {
            println!(
                "Catalog: schema v{}, {} bytes",
                stats.schema_version, stats.db_bytes
            );
            println!(
                "  Sources: {} | Items: {} active, {} stale | Segments: {} | Interpretations: {} | Embeddings: {} | Decisions: {}",
                stats.sources,
                stats.active_items,
                stats.stale_items,
                stats.segments,
                stats.interpretations,
                stats.embeddings,
                stats.decisions
            );
        } else if let Some(ref err) = report.catalog_error {
            println!("Catalog: ERROR: {err}");
        } else {
            println!(
                "Catalog: not initialized yet — register a Source with `eidx source add <PATH>`"
            );
        }
    }

    Ok(())
}

#[cfg(test)]
mod contacts_tests {
    use super::*;
    use everyindex::connector::contacts::Authorization::*;

    #[test]
    fn contacts_readiness_matches_setup_and_does_not_expose_a_root() {
        for (status, label, level) in [
            (Authorized, "authorized", "ok"),
            (Limited, "limited", "ok"),
            (NotDetermined, "not_determined", "warn"),
            (Denied, "denied", "warn"),
            (Restricted, "restricted", "warn"),
            (Unknown, "unknown", "warn"),
        ] {
            let check = serde_json::json!(check_apple_contacts(status));
            assert_eq!(check["name"], "apple_contacts");
            assert_eq!(check["status"], level);
            assert_eq!(check["detail"], label);
            if level == "warn" {
                assert!(
                    check["hint"]
                        .as_str()
                        .unwrap()
                        .contains("System Settings -> Privacy & Security -> Contacts")
                );
            }
            let choice = serde_json::json!(Store::apple_contacts(status));
            assert_eq!(choice["kind"], "contacts");
            assert_eq!(choice["readiness"], label);
            assert!(choice.get("root").is_none());
        }
    }
}

#[cfg(test)]
mod calendar_tests {
    use super::*;
    use everyindex::connector::calendar::Authorization::*;

    #[test]
    fn calendar_readiness_matches_setup_without_a_store_or_root() {
        for (access, label) in [
            (FullAccess, "full_access"),
            (WriteOnly, "write_only"),
            (NotDetermined, "not_determined"),
            (Restricted, "restricted"),
            (Denied, "denied"),
            (Unknown, "unknown"),
        ] {
            let check = serde_json::json!(check_apple_calendar(access));
            assert_eq!(check["name"], "apple_calendar");
            assert_eq!(check["detail"], label);
            if access == FullAccess {
                assert_eq!(check["status"], "ok");
            } else {
                assert_eq!(check["status"], "warn");
                assert!(
                    check["hint"]
                        .as_str()
                        .unwrap()
                        .contains("System Settings -> Privacy & Security -> Calendars")
                );
            }
            let choice = serde_json::json!(Store::apple_calendar(access));
            assert_eq!(choice["readiness"], label);
            assert_eq!(choice["kind"], "calendar");
            assert!(choice.get("root").is_none());
        }
    }
}

#[cfg(test)]
mod reminders_tests {
    use super::*;
    use everyindex::connector::reminders::Authorization::*;

    #[test]
    fn reminders_readiness_matches_setup_without_a_store_or_root() {
        for (access, label) in [
            (FullAccess, "full_access"),
            (WriteOnly, "write_only"),
            (NotDetermined, "not_determined"),
            (Restricted, "restricted"),
            (Denied, "denied"),
            (Unknown, "unknown"),
        ] {
            let check = serde_json::json!(check_apple_reminders(access));
            assert_eq!(check["name"], "apple_reminders");
            assert_eq!(check["detail"], label);
            if access == FullAccess {
                assert_eq!(check["status"], "ok");
            } else {
                assert_eq!(check["status"], "warn");
                assert!(
                    check["hint"]
                        .as_str()
                        .unwrap()
                        .contains("System Settings -> Privacy & Security -> Reminders")
                );
            }
            let choice = serde_json::json!(Store::apple_reminders(access));
            assert_eq!(choice["readiness"], label);
            assert_eq!(choice["kind"], "reminders");
            assert!(choice.get("root").is_none());
        }
    }
}
