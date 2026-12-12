//! `eidx doctor` — non-destructive local environment and Catalog diagnostics.
//!
//! Checks required and optional local tools, Apple Vision OCR support, Clipstral
//! helper resolution, local Ollama / Clef and semantic-search model reachability, Apple Photos Full Disk
//! Access readability, and local Catalog stats without creating or modifying any
//! files on disk.

use super::{Cli, CliResult, absolutize_path, resolve_default_helper_script};
use everyindex::catalog::{Catalog, CatalogStats};
use everyindex::connector::ApplePhotosConnector;
use everyindex::query_log::{query_log_path, query_log_size};
use serde::Serialize;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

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
    catalog_path: String,
    catalog_exists: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    catalog_stats: Option<CatalogStats>,
    #[serde(skip_serializing_if = "Option::is_none")]
    catalog_error: Option<String>,
    checks: Vec<DoctorCheck>,
}

fn check_binary(name: &str, bin: &Path, args: &[&str], hint: &str) -> DoctorCheck {
    match Command::new(bin).args(args).output() {
        Ok(out) if out.status.success() => {
            let stdout = String::from_utf8_lossy(&out.stdout);
            let stderr = String::from_utf8_lossy(&out.stderr);
            let first_line = stdout
                .lines()
                .chain(stderr.lines())
                .map(str::trim)
                .find(|l| !l.is_empty())
                .unwrap_or("available")
                .to_string();
            DoctorCheck {
                name: name.to_string(),
                status: CheckStatus::Ok,
                detail: first_line,
                hint: None,
            }
        }
        Ok(out) => DoctorCheck {
            name: name.to_string(),
            status: CheckStatus::Warn,
            detail: format!("exited with status {}", out.status),
            hint: Some(hint.to_string()),
        },
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => DoctorCheck {
            name: name.to_string(),
            status: CheckStatus::Warn,
            detail: format!("'{}' not found on PATH", bin.display()),
            hint: Some(hint.to_string()),
        },
        Err(err) => DoctorCheck {
            name: name.to_string(),
            status: CheckStatus::Warn,
            detail: format!("failed to run '{}': {err}", bin.display()),
            hint: Some(hint.to_string()),
        },
    }
}

fn check_apple_vision() -> DoctorCheck {
    if cfg!(target_os = "macos") {
        DoctorCheck {
            name: "apple_vision_ocr".to_string(),
            status: CheckStatus::Ok,
            detail: "macOS native Apple Vision OCR compiled in".to_string(),
            hint: None,
        }
    } else {
        DoctorCheck {
            name: "apple_vision_ocr".to_string(),
            status: CheckStatus::Warn,
            detail: "Apple Vision OCR is macOS-only; image OCR skipped on this platform"
                .to_string(),
            hint: None,
        }
    }
}

fn check_clipstral_helper(cli: &Cli) -> DoctorCheck {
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
                "{} (uv.lock: {})",
                resolved.display(),
                if has_lock { "present" } else { "absent" }
            ),
            hint: None,
        }
    } else {
        DoctorCheck {
            name: "clipstral_helper".to_string(),
            status: CheckStatus::Warn,
            detail: format!("not found at {}", helper.display()),
            hint: Some(
                "Run from the repository checkout, symlink `eidx` from target/release, or pass --clipstral-helper <PATH>."
                    .to_string(),
            ),
        }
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
                "on, {} bytes at {} (query text and result ids, mode 0600, never leaves this machine)",
                size.unwrap_or(0),
                path.display()
            ),
            hint: Some(
                "`eidx query-log clear` deletes it; unset EIDX_QUERY_LOG to stop logging.".into(),
            ),
        },
        (false, Some(size)) => DoctorCheck {
            name,
            status: CheckStatus::Ok,
            detail: format!("off, but a {size}-byte log remains at {}", path.display()),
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

fn check_rerank_helper(cli: &Cli) -> DoctorCheck {
    let helper = cli.rerank_helper_path();
    let present = helper.is_file();
    DoctorCheck {
        name: "rerank_helper".into(),
        status: if present || !cli.rerank_enabled() { CheckStatus::Ok } else { CheckStatus::Warn },
        detail: format!("{} (reranking {})", helper.display(), if cli.rerank_enabled() { "on" } else { "off (--no-rerank or EIDX_RERANK=0)" }),
        hint: (!present && cli.rerank_enabled()).then(|| "Pass --rerank-helper <PATH>; install uv for the local helper. Search falls back if it is unavailable.".into()),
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
    if !helper_platform_supported(std::env::consts::OS, std::env::consts::ARCH) {
        return DoctorCheck {
            name,
            status: CheckStatus::Ok,
            detail: "unavailable: reranking needs macOS on Apple Silicon; search is not reranked"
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
            detail: format!("missing ({RERANK_MODEL_DOWNLOAD_MB} MB); search skips reranking until it is cached"),
            hint: Some("Run `eidx fetch-rerank-model` (also happens during `eidx sync`), or pass --no-rerank.".into()),
        }
    }
}

fn check_deep_rerank_model(cli: &Cli) -> DoctorCheck {
    use everyindex::interpreter::{
        DEEP_RERANK_MODEL_DOWNLOAD_MB, deep_rerank_model_cached, helper_platform_supported,
    };
    let name = "deep_rerank_model".to_string();
    if !cli.rerank_enabled() {
        return DoctorCheck {
            name,
            status: CheckStatus::Ok,
            detail: "reranking is off".into(),
            hint: None,
        };
    }
    if !helper_platform_supported(std::env::consts::OS, std::env::consts::ARCH) {
        return DoctorCheck {
            name,
            status: CheckStatus::Ok,
            detail: "unavailable: deep reranking needs macOS on Apple Silicon".into(),
            hint: None,
        };
    }
    if std::env::var_os("EIDX_RERANK_DEEP").as_deref() == Some(std::ffi::OsStr::new("0")) {
        return DoctorCheck {
            name,
            status: CheckStatus::Ok,
            detail: "off (EIDX_RERANK_DEEP=0)".into(),
            hint: None,
        };
    }
    if deep_rerank_model_cached() {
        DoctorCheck {
            name,
            status: CheckStatus::Ok,
            detail: "cached".into(),
            hint: None,
        }
    } else {
        DoctorCheck {
            name,
            status: CheckStatus::Ok,
            detail: format!(
                "not cached (optional {DEEP_RERANK_MODEL_DOWNLOAD_MB} MB local 4B escalator for vague/ambiguous queries)"
            ),
            hint: Some(
                "Optional: run `eidx fetch-rerank-model --deep` for higher accuracy on vague or ambiguous text queries.".into(),
            ),
        }
    }
}

fn check_visual_rerank_model(cli: &Cli) -> DoctorCheck {
    use everyindex::interpreter::{
        VISUAL_RERANK_MODEL_DOWNLOAD_MB, helper_platform_supported, visual_rerank_model_cached,
    };
    let name = "visual_rerank_model".to_string();
    if !cli.rerank_enabled() {
        return DoctorCheck {
            name,
            status: CheckStatus::Ok,
            detail: "reranking is off".into(),
            hint: None,
        };
    }
    if !helper_platform_supported(std::env::consts::OS, std::env::consts::ARCH) {
        return DoctorCheck {
            name,
            status: CheckStatus::Ok,
            detail: "unavailable: visual reranking needs macOS on Apple Silicon".into(),
            hint: None,
        };
    }
    if visual_rerank_model_cached() {
        DoctorCheck {
            name,
            status: CheckStatus::Ok,
            detail: "cached".into(),
            hint: None,
        }
    } else {
        DoctorCheck {
            name,
            status: CheckStatus::Ok,
            detail: format!(
                "not cached (optional {VISUAL_RERANK_MODEL_DOWNLOAD_MB} MB local visual photo reranker)"
            ),
            hint: Some(
                "Optional: run `eidx fetch-rerank-model --visual` to visually rerank top-5 photo and video matches.".into(),
            ),
        }
    }
}

/// Lists the model names a local Ollama serves, or `None` when it is not reachable.
fn ollama_models(base: &str) -> Option<Vec<String>> {
    let config = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(2)))
        .build();
    let agent: ureq::Agent = config.into();
    let mut resp = agent.get(&format!("{base}/api/tags")).call().ok()?;
    let body: serde_json::Value = resp
        .body_mut()
        .read_json()
        .unwrap_or_else(|_| serde_json::json!({}));
    Some(
        body.get("models")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|m| m.get("name").and_then(|n| n.as_str()))
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default(),
    )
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

fn check_ollama_and_clef(base: &str, models: Option<&[String]>, clef_model: &str) -> DoctorCheck {
    match models {
        Some(models) if has_model(models, clef_model) => DoctorCheck {
            name: "ollama_clef".to_string(),
            status: CheckStatus::Ok,
            detail: format!("{base} reachable; model '{clef_model}' available"),
            hint: None,
        },
        Some(models) => DoctorCheck {
            name: "ollama_clef".to_string(),
            status: CheckStatus::Warn,
            detail: format!(
                "{base} reachable, but model '{clef_model}' is not pulled ({} local model(s))",
                models.len()
            ),
            hint: Some(format!(
                "Pull the Clef Decision model with `ollama pull {clef_model}` for `eidx triage`."
            )),
        },
        None => DoctorCheck {
            name: "ollama_clef".to_string(),
            status: CheckStatus::Warn,
            detail: format!("Ollama not reachable at {base}"),
            hint: Some(format!(
                "Start Ollama (`ollama serve`) and pull `{clef_model}` if you want `eidx triage`."
            )),
        },
    }
}

fn check_semantic_model(cli: &Cli, base: &str, models: Option<&[String]>) -> DoctorCheck {
    let model = &cli.semantic_model;
    let name = "semantic_search".to_string();
    if !cli.semantic_enabled() {
        return DoctorCheck {
            name,
            status: CheckStatus::Ok,
            detail: "off (--no-semantic, --semantic=false, or EIDX_SEMANTIC=0)".to_string(),
            hint: None,
        };
    }
    let hint = Some(format!(
        "Semantic search is on by default. Install Ollama and run `ollama pull {model}`, or pass --no-semantic to turn it off; until then Sync skips it and search stays lexical + visual."
    ));
    match models {
        Some(models) if has_model(models, model) => DoctorCheck {
            name,
            status: CheckStatus::Ok,
            detail: format!("on; embedding model '{model}' available at {base}"),
            hint: None,
        },
        Some(_) => DoctorCheck {
            name,
            status: CheckStatus::Warn,
            detail: format!("on, but embedding model '{model}' is not pulled at {base}"),
            hint,
        },
        None => DoctorCheck {
            name,
            status: CheckStatus::Warn,
            detail: format!("on, but Ollama is not reachable at {base}"),
            hint,
        },
    }
}

fn check_apple_photos_access() -> DoctorCheck {
    if !cfg!(target_os = "macos") {
        return DoctorCheck {
            name: "apple_photos_fda".to_string(),
            status: CheckStatus::Ok,
            detail: "skipped (non-macOS)".to_string(),
            hint: None,
        };
    }
    let Some(lib) = ApplePhotosConnector::default_root() else {
        return DoctorCheck {
            name: "apple_photos_fda".to_string(),
            status: CheckStatus::Warn,
            detail: "HOME is unset; cannot locate default Photos library".to_string(),
            hint: None,
        };
    };
    let db = lib.join("database").join("Photos.sqlite");
    match std::fs::metadata(&db) {
        Ok(meta) if meta.is_file() => match std::fs::File::open(&db) {
            Ok(_) => DoctorCheck {
                name: "apple_photos_fda".to_string(),
                status: CheckStatus::Ok,
                detail: format!("readable ({})", db.display()),
                hint: None,
            },
            Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => DoctorCheck {
                name: "apple_photos_fda".to_string(),
                status: CheckStatus::Warn,
                detail: format!("permission denied reading {}", db.display()),
                hint: Some(
                    "Grant Full Disk Access to your terminal or agent in System Settings -> Privacy & Security -> Full Disk Access."
                        .to_string(),
                ),
            },
            Err(err) => DoctorCheck {
                name: "apple_photos_fda".to_string(),
                status: CheckStatus::Warn,
                detail: format!("cannot open {}: {err}", db.display()),
                hint: None,
            },
        },
        Ok(_) => DoctorCheck {
            name: "apple_photos_fda".to_string(),
            status: CheckStatus::Warn,
            detail: format!("{} is not a regular file", db.display()),
            hint: None,
        },
        Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => DoctorCheck {
            name: "apple_photos_fda".to_string(),
            status: CheckStatus::Warn,
            detail: format!("permission denied inspecting {}", db.display()),
            hint: Some(
                "Grant Full Disk Access to your terminal or agent in System Settings -> Privacy & Security -> Full Disk Access."
                    .to_string(),
            ),
        },
        Err(_) => DoctorCheck {
            name: "apple_photos_fda".to_string(),
            status: CheckStatus::Warn,
            detail: format!("no default Apple Photos library at {}", lib.display()),
            hint: None,
        },
    }
}

pub(crate) fn run_doctor(cli: &Cli) -> CliResult {
    let rclone_bin = cli
        .rclone_bin
        .clone()
        .unwrap_or_else(|| Path::new("rclone").to_path_buf());

    let ollama_base = cli.ollama_url.trim_end_matches('/');
    let ollama = ollama_models(ollama_base);
    let mut checks = vec![
        check_apple_vision(),
        check_binary(
            "pdftotext",
            Path::new("pdftotext"),
            &["-v"],
            "Install Poppler for PDF text extraction: `brew install poppler`.",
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
        check_binary(
            "uv",
            Path::new("uv"),
            &["--version"],
            "Install uv for the local Clipstral MLX visual helper: `brew install uv`.",
        ),
        check_clipstral_helper(cli),
        check_rerank_helper(cli),
        check_rerank_model(cli),
        check_deep_rerank_model(cli),
        check_visual_rerank_model(cli),
        check_query_log(cli),
        check_binary(
            "whisper_cli",
            &cli.whisper_bin,
            &["--help"],
            "Optional: install whisper.cpp (`brew install whisper-cpp`) and pass --whisper-model for speech transcription.",
        ),
        check_ollama_and_clef(ollama_base, ollama.as_deref(), &cli.clef_model),
        check_semantic_model(cli, ollama_base, ollama.as_deref()),
        check_binary(
            "rclone",
            &rclone_bin,
            &["version"],
            "Optional: install rclone (`brew install rclone`) to index Google Drive / cloud remotes.",
        ),
        check_apple_photos_access(),
    ];

    let catalog_path = cli.catalog_path();
    let catalog_exists = catalog_path.is_file();
    let (catalog_stats, catalog_error) = if catalog_exists {
        match Catalog::open_readonly(&catalog_path).and_then(|c| c.stats()) {
            Ok(stats) => (Some(stats), None),
            Err(err) => {
                let msg = err.to_string();
                checks.push(DoctorCheck {
                    name: "catalog_db".to_string(),
                    status: CheckStatus::Error,
                    detail: format!("failed to inspect {}: {msg}", catalog_path.display()),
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
        catalog_path: catalog_path.display().to_string(),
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
                "Catalog: {} (schema v{}, {} bytes)",
                report.catalog_path, stats.schema_version, stats.db_bytes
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
            println!("Catalog: {} (ERROR: {err})", report.catalog_path);
        } else {
            println!(
                "Catalog: {} (not initialized yet — register a Source with `eidx source add <PATH>`)",
                report.catalog_path
            );
        }
    }

    Ok(())
}
