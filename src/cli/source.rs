//! `eidx source`, `eidx sync`, `eidx watch`, `eidx launchd`, and `eidx systemd` subcommand handlers.

use super::{
    Cli, CliResult, LaunchdCommands, LaunchdSyncArgs, SourceCommands, SystemdCommands,
    SystemdSyncArgs, absolutize_path, build_sync_interpreters, resolve_default_helper_script,
};
use everyindex::catalog::{Catalog, SyncReport};
use everyindex::connector::{
    AppleMailConnector, AppleMessagesConnector, AppleNotesConnector, ApplePhotosConnector,
    AppleVoiceMemosConnector, BrowserConnector, BrowserFamily, IcloudDriveConnector, Source,
    SourceKind,
};
use everyindex::interpreter::InterpreterSuite;
use everyindex::interpreter::{DEFAULT_CLIPSTRAL_MODEL, DEFAULT_WHISPER_BIN};
use everyindex::launchd::{
    DEFAULT_LAUNCHD_LABEL, DEFAULT_LAUNCHD_THROTTLE_SECS, LaunchdConfig, default_launchd_path_env,
    default_log_paths_for_catalog, default_plist_path, launchd_load, launchd_status,
    launchd_unload, remove_launchd_plist, render_launchd_plist, validate_launchd_label,
    write_launchd_plist,
};
use everyindex::systemd::{
    DEFAULT_SYSTEMD_ENV_PATH, DEFAULT_SYSTEMD_UNIT_PREFIX, SystemdSyncConfig, default_unit_dir,
    install_sync_units, render_sync_service, render_sync_timer, sync_timer_status,
    uninstall_sync_units, validate_unit_prefix,
};
use everyindex::watch::{WatchLoopOptions, WatchPass, run_watch_loop};
use std::path::{Path, PathBuf};
use std::time::Duration;

fn resolve_launchd_label(label: Option<&str>) -> CliResult<String> {
    let resolved = label
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_LAUNCHD_LABEL)
        .to_string();
    validate_launchd_label(&resolved)?;
    Ok(resolved)
}

fn resolve_plist_path(plist_path: Option<&Path>, label: &str) -> PathBuf {
    plist_path
        .map(Path::to_path_buf)
        .unwrap_or_else(|| default_plist_path(label))
}

fn ensure_registered_source(catalog: &Catalog, source: Option<&str>) -> CliResult<Vec<Source>> {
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
) -> CliResult<LaunchdConfig> {
    let source = args.source.as_deref();
    let sources = ensure_registered_source(catalog, source)?;

    launchd_config(
        cli,
        catalog_path,
        args,
        sources
            .iter()
            .filter(|s| source.is_none_or(|name| s.name == name))
            .map(|s| (s.kind, s.root_locator.as_str())),
    )
}

fn sync_program_arguments(
    cli: &Cli,
    resolved_catalog: &Path,
    source: Option<&str>,
    segment_window_secs: Option<u64>,
    forward_tesseract_lang_without_bin: bool,
) -> CliResult<Vec<String>> {
    let exe_path = std::env::current_exe()
        .map(|p| absolutize_path(&p).to_string_lossy().into_owned())
        .unwrap_or_else(|_| "eidx".to_string());

    let mut program_arguments = vec![exe_path];
    cli.append_config_args(&mut program_arguments);
    program_arguments.extend([
        "--catalog".to_string(),
        resolved_catalog.to_string_lossy().into_owned(),
    ]);

    if !cli.no_visual && cli.visual_url().is_none() {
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
        let model_path = Path::new(&cli.clipstral_model);
        if model_path.is_dir() {
            program_arguments.push("--clipstral-model".to_string());
            program_arguments.push(absolutize_path(model_path).to_string_lossy().into_owned());
        } else if cli.clipstral_model != DEFAULT_CLIPSTRAL_MODEL {
            program_arguments.push("--clipstral-model".to_string());
            program_arguments.push(cli.clipstral_model.clone());
        }
        if let Some(ref preset) = cli.clipstral_preset {
            program_arguments.push("--clipstral-preset".to_string());
            program_arguments.push(preset.clone());
        }
    }
    cli.append_model_args(&mut program_arguments);
    if let Some(url) = cli.speech_url() {
        program_arguments.push("--speech-url".to_string());
        program_arguments.push(url.to_string());
        if let Some(model) = cli.speech_model() {
            program_arguments.push(format!("--speech-model={model}"));
        }
    } else {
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
    let has_tesseract_bin = cli
        .tesseract_bin
        .as_ref()
        .filter(|p| !p.as_os_str().is_empty())
        .is_some();
    if let Some(tesseract_bin) = cli
        .tesseract_bin
        .as_ref()
        .filter(|p| !p.as_os_str().is_empty())
    {
        program_arguments.push("--tesseract-bin".to_string());
        let resolved_bin = if tesseract_bin.components().count() > 1 {
            absolutize_path(tesseract_bin)
        } else {
            tesseract_bin.clone()
        };
        program_arguments.push(resolved_bin.to_string_lossy().into_owned());
    }
    if (has_tesseract_bin || forward_tesseract_lang_without_bin)
        && let Some(lang) = cli.tesseract_lang.as_deref().filter(|s| !s.is_empty())
    {
        everyindex::interpreter::validate_tesseract_lang(lang)?;
        program_arguments.push("--tesseract-lang".to_string());
        program_arguments.push(lang.to_string());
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
    Ok(program_arguments)
}

pub(super) fn launchd_config<'a>(
    cli: &Cli,
    catalog_path: &Path,
    args: &LaunchdSyncArgs,
    sources: impl Iterator<Item = (SourceKind, &'a str)>,
) -> CliResult<LaunchdConfig> {
    let source = args.source.as_deref();
    let segment_window_secs = args.segment_window_secs;
    let label = resolve_launchd_label(args.label.as_deref())?;
    let no_watch_paths = args.no_watch_paths;

    let watch_paths: Vec<String> = sources
        .filter(|(kind, _)| {
            !no_watch_paths && matches!(kind, SourceKind::LocalFolder | SourceKind::IcloudDrive)
        })
        .map(|(_, root)| root.to_owned())
        .collect();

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
    let program_arguments =
        sync_program_arguments(cli, &resolved_catalog, source, segment_window_secs, false)?;

    let working_directory = std::env::current_dir().ok().map(|p| absolutize_path(&p));
    let (stdout_log_path, stderr_log_path) =
        default_log_paths_for_catalog(&resolved_catalog, &label);
    Ok(LaunchdConfig {
        keep_alive: false,
        label,
        program_arguments,
        watch_paths,
        start_interval_secs,
        throttle_interval_secs: DEFAULT_LAUNCHD_THROTTLE_SECS,
        working_directory,
        stdout_log_path,
        stderr_log_path,
        env_path: Some(default_launchd_path_env()),
        // The job's Sync downloads the reranker model, so it must use the cache that search in
        // this shell will check, and preserve an explicit Executor CLI override for Executor Sources.
        extra_env: [
            "HF_HOME",
            "HF_HUB_CACHE",
            "EIDX_RERANK_MODEL_PATH",
            "EIDX_EXECUTOR_BIN",
        ]
        .into_iter()
        .filter_map(|key| {
            std::env::var(key)
                .ok()
                .filter(|v| !v.is_empty())
                .map(|v| (key.to_string(), v))
        })
        .collect(),
    })
}

pub(crate) fn run_launchd_status(
    cli: &Cli,
    label: Option<&str>,
    plist_path: Option<&Path>,
) -> CliResult {
    let resolved_label = resolve_launchd_label(label)?;
    let resolved_plist = resolve_plist_path(plist_path, &resolved_label);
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
    Ok(())
}

pub(crate) fn run_launchd_uninstall(
    cli: &Cli,
    label: Option<&str>,
    plist_path: Option<&Path>,
    no_load: bool,
) -> CliResult {
    let resolved_label = resolve_launchd_label(label)?;
    let resolved_plist = resolve_plist_path(plist_path, &resolved_label);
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
    Ok(())
}

pub(super) fn add_source(
    catalog: &Catalog,
    source_kind: SourceKind,
    root: Option<&str>,
    name: Option<&str>,
) -> CliResult<Source> {
    let cli_kind = match source_kind {
        SourceKind::LocalFolder => crate::cli::CliSourceKind::Local,
        SourceKind::IcloudDrive => crate::cli::CliSourceKind::IcloudDrive,
        SourceKind::ApplePhotos => crate::cli::CliSourceKind::ApplePhotos,
        SourceKind::AppleMessages => crate::cli::CliSourceKind::AppleMessages,
        SourceKind::AppleMail => crate::cli::CliSourceKind::AppleMail,
        SourceKind::Calendar => crate::cli::CliSourceKind::Calendar,
        SourceKind::Reminders => crate::cli::CliSourceKind::Reminders,
        SourceKind::Contacts => crate::cli::CliSourceKind::Contacts,
        SourceKind::AppleNotes => crate::cli::CliSourceKind::AppleNotes,
        SourceKind::AppleVoiceMemos => crate::cli::CliSourceKind::AppleVoiceMemos,
        SourceKind::Browser => crate::cli::CliSourceKind::Browser,
        SourceKind::Rclone => crate::cli::CliSourceKind::Rclone,
        SourceKind::Executor => crate::cli::CliSourceKind::Executor,
    };
    add_source_with_cli_kind(catalog, cli_kind, root, name)
}

fn add_source_with_cli_kind(
    catalog: &Catalog,
    cli_kind: crate::cli::CliSourceKind,
    root: Option<&str>,
    name: Option<&str>,
) -> CliResult<Source> {
    let source_kind: SourceKind = cli_kind.into();
    let browser_family = cli_kind.browser_family();
    let explicit_root = root.map(str::trim).filter(|r| !r.is_empty());
    let mut used_thunderbird_default = false;
    let resolved_root = match root {
        Some(r) if !r.trim().is_empty() => r.to_owned(),
        Some(_) if source_kind == SourceKind::Reminders => {
            return Err("An explicit Reminders root must be an .ics file or directory".into());
        }
        Some(_) if source_kind == SourceKind::Calendar => {
            return Err("An explicit Calendar root must be an .ics file or directory".into());
        }
        Some(_) if source_kind == SourceKind::Contacts => {
            return Err("An explicit Contacts root must be a .vcf file or directory".into());
        }
        _ => match cli_kind {
            crate::cli::CliSourceKind::Thunderbird => {
                used_thunderbird_default = true;
                AppleMailConnector::default_thunderbird_root()
                    .ok_or("could not resolve default Thunderbird profile, pass <ROOT> explicitly")?
                    .to_string_lossy()
                    .into_owned()
            }
            crate::cli::CliSourceKind::Mbox => {
                return Err("mbox source requires an .mbox file or directory <ROOT> path".into());
            }
            crate::cli::CliSourceKind::Maildir => {
                return Err("maildir source requires a Maildir directory <ROOT> path".into());
            }
            crate::cli::CliSourceKind::Chat
            | crate::cli::CliSourceKind::WhatsApp
            | crate::cli::CliSourceKind::Telegram
            | crate::cli::CliSourceKind::Slack
            | crate::cli::CliSourceKind::Signal => {
                return Err(
                    "chat export source requires an export file or directory <ROOT> path".into(),
                );
            }
            crate::cli::CliSourceKind::AppleBooks => {
                everyindex::connector::reading::default_apple_books_root()
                    .ok_or(
                        "could not resolve default macOS Apple Books directory; pass <ROOT> explicitly",
                    )?
                    .to_string_lossy()
                    .into_owned()
            }
            crate::cli::CliSourceKind::Kindle | crate::cli::CliSourceKind::Highlights => {
                return Err(
                    "reading highlights source requires a Kindle clippings file or export directory <ROOT> path"
                        .into(),
                );
            }
            crate::cli::CliSourceKind::Bookmarks
            | crate::cli::CliSourceKind::Raindrop
            | crate::cli::CliSourceKind::Pocket
            | crate::cli::CliSourceKind::Instapaper => {
                return Err(
                    "bookmarks export source requires an .html/.csv file or directory <ROOT> path"
                        .into(),
                );
            }
            _ => match source_kind {
                SourceKind::IcloudDrive => IcloudDriveConnector::default_root()
                    .ok_or("could not resolve default macOS iCloud Drive root; pass <ROOT> explicitly")?
                    .to_string_lossy()
                    .into_owned(),
                SourceKind::ApplePhotos => ApplePhotosConnector::default_root()
                    .ok_or("could not resolve default macOS Photos library; pass <ROOT> explicitly")?
                    .to_string_lossy()
                    .into_owned(),
                SourceKind::AppleMessages => AppleMessagesConnector::default_root()
                    .ok_or(
                        "could not resolve default macOS Messages directory, pass <ROOT> explicitly",
                    )?
                    .to_string_lossy()
                    .into_owned(),
                SourceKind::AppleMail => {
                    if let Some(apple_mail) = AppleMailConnector::default_root()
                        .filter(|p| p.try_exists().unwrap_or(true))
                    {
                        apple_mail.to_string_lossy().into_owned()
                    } else if let Some(tb) = AppleMailConnector::default_thunderbird_root() {
                        used_thunderbird_default = true;
                        tb.to_string_lossy().into_owned()
                    } else if let Some(apple_mail) = AppleMailConnector::default_root() {
                        apple_mail.to_string_lossy().into_owned()
                    } else {
                        return Err(
                            "could not resolve default Mail directory or Thunderbird profile, pass <ROOT> explicitly"
                                .into(),
                        );
                    }
                }
                SourceKind::AppleNotes => AppleNotesConnector::default_root()
                    .ok_or("could not resolve default macOS Notes container, pass <ROOT> explicitly")?
                    .to_string_lossy()
                    .into_owned(),
                SourceKind::AppleVoiceMemos => AppleVoiceMemosConnector::default_root()
                    .ok_or(
                        "could not resolve default macOS Voice Memos directory, pass <ROOT> explicitly",
                    )?
                    .to_string_lossy()
                    .into_owned(),
                SourceKind::Browser => match browser_family {
                    Some(family) => BrowserConnector::default_root_for(family)
                        .ok_or_else(|| {
                            format!(
                                "could not resolve default {} profile, pass <ROOT> explicitly",
                                family.label()
                            )
                        })?
                        .to_string_lossy()
                        .into_owned(),
                    None => BrowserConnector::default_root()
                        .ok_or("could not resolve default browser profile, pass <ROOT> explicitly")?
                        .to_string_lossy()
                        .into_owned(),
                },
                SourceKind::Reminders => everyindex::connector::reminders::LIVE_ROOT.into(),
                SourceKind::Calendar => everyindex::connector::calendar::LIVE_ROOT.into(),
                SourceKind::Contacts => everyindex::connector::contacts::LIVE_ROOT.into(),
                SourceKind::LocalFolder => {
                    return Err("local source requires a folder <ROOT> path".into());
                }
                SourceKind::Executor => {
                    return Err("executor requires board, drive-recent/you@example.com or map/NAME".into());
                }
                SourceKind::Rclone => {
                    return Err(
                        "rclone source requires a remote <ROOT> (e.g. `gdrive:Documents`)".into(),
                    );
                }
            },
        },
    };
    let chat_platform = match cli_kind {
        crate::cli::CliSourceKind::WhatsApp => {
            Some(everyindex::connector::chat_exports::ChatPlatform::WhatsApp)
        }
        crate::cli::CliSourceKind::Telegram => {
            Some(everyindex::connector::chat_exports::ChatPlatform::Telegram)
        }
        crate::cli::CliSourceKind::Slack => {
            Some(everyindex::connector::chat_exports::ChatPlatform::Slack)
        }
        crate::cli::CliSourceKind::Signal => {
            Some(everyindex::connector::chat_exports::ChatPlatform::Signal)
        }
        _ => None,
    };
    if let Some(platform) = chat_platform {
        let raw_path = Path::new(&resolved_root);
        let canonical = std::fs::canonicalize(raw_path).map_err(|_| {
            format!(
                "invalid {} export path '{}': path does not exist",
                platform.display_name(),
                resolved_root
            )
        })?;
        if !everyindex::connector::chat_exports::matches_platform_root(platform, &canonical) {
            return Err(format!(
                "invalid {} export path '{}': no {} export found at that path",
                platform.display_name(),
                resolved_root,
                platform.display_name()
            )
            .into());
        }
    }
    let reading_platform = match cli_kind {
        crate::cli::CliSourceKind::Kindle => {
            Some(everyindex::connector::reading::ReadingPlatform::Kindle)
        }
        crate::cli::CliSourceKind::AppleBooks => {
            Some(everyindex::connector::reading::ReadingPlatform::AppleBooks)
        }
        _ => None,
    };
    if let Some(platform) = reading_platform {
        let canonical = std::fs::canonicalize(Path::new(&resolved_root)).map_err(|e| {
            if e.kind() == std::io::ErrorKind::PermissionDenied {
                format!(
                    "permission denied reading {} path '{}': grant Full Disk Access (or read permissions) to the terminal/app running `eidx`",
                    platform.display_name(),
                    resolved_root
                )
            } else {
                format!(
                    "invalid {} path '{}': path does not exist",
                    platform.display_name(),
                    resolved_root
                )
            }
        })?;
        if !everyindex::connector::reading::matches_reading_platform(platform, &canonical) {
            if matches!(
                std::fs::read_dir(&canonical),
                Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied
            ) {
                return Err(format!(
                    "permission denied reading {} path '{}': grant Full Disk Access to the terminal/app running `eidx`",
                    platform.display_name(),
                    resolved_root
                )
                .into());
            }
            return Err(format!(
                "invalid {} path '{}': no {} highlights found at that path",
                platform.display_name(),
                resolved_root,
                platform.display_name()
            )
            .into());
        }
    } else if cli_kind == crate::cli::CliSourceKind::Highlights {
        let canonical = std::fs::canonicalize(Path::new(&resolved_root)).map_err(|e| {
            if e.kind() == std::io::ErrorKind::PermissionDenied {
                format!("permission denied reading highlights path '{resolved_root}'")
            } else {
                format!("invalid highlights path '{resolved_root}': path does not exist")
            }
        })?;
        if !everyindex::connector::reading::is_reading_root(&canonical) {
            return Err(format!(
                "invalid highlights path '{resolved_root}': no Apple Books or Kindle highlights found at that path"
            )
            .into());
        }
    }
    let bookmark_format = match cli_kind {
        crate::cli::CliSourceKind::Raindrop => {
            Some(everyindex::connector::reading::BookmarkFormat::RaindropCsv)
        }
        crate::cli::CliSourceKind::Pocket => {
            Some(everyindex::connector::reading::BookmarkFormat::PocketCsv)
        }
        crate::cli::CliSourceKind::Instapaper => {
            Some(everyindex::connector::reading::BookmarkFormat::InstapaperCsv)
        }
        _ => None,
    };
    if let Some(fmt) = bookmark_format {
        let canonical = std::fs::canonicalize(Path::new(&resolved_root)).map_err(|_| {
            format!(
                "invalid {} export path '{}': path does not exist",
                fmt.display_name(),
                resolved_root
            )
        })?;
        if !everyindex::connector::reading::matches_bookmark_format(fmt, &canonical) {
            return Err(format!(
                "invalid {} export path '{}': no {} bookmark export found at that path",
                fmt.display_name(),
                resolved_root,
                fmt.display_name()
            )
            .into());
        }
    } else if cli_kind == crate::cli::CliSourceKind::Bookmarks {
        let canonical = std::fs::canonicalize(Path::new(&resolved_root)).map_err(|_| {
            format!("invalid bookmarks export path '{resolved_root}': path does not exist")
        })?;
        if !everyindex::connector::reading::is_bookmark_export_root(&canonical) {
            return Err(format!(
                "invalid bookmarks export path '{resolved_root}': no Netscape HTML or bookmark CSV export found"
            )
            .into());
        }
    }
    let effective_name = name.or_else(|| {
        if explicit_root.is_none() {
            if used_thunderbird_default {
                Some("thunderbird")
            } else if cli_kind == crate::cli::CliSourceKind::AppleBooks {
                Some("apple-books")
            } else {
                browser_family.map(BrowserFamily::slug)
            }
        } else {
            None
        }
    });
    Ok(catalog.register_source(source_kind, &resolved_root, effective_name)?)
}

pub(crate) fn run_source(cli: &Cli, catalog: &mut Catalog, command: &SourceCommands) -> CliResult {
    match command {
        SourceCommands::Add {
            root,
            name,
            kind,
            exclude,
        } => {
            let source_kind: SourceKind = (*kind).into();
            if !exclude.is_empty() {
                if !source_kind.supports_excludes() {
                    return Err(format!(
                        "--exclude is only supported for local, icloud-drive, and rclone Sources (got {source_kind})"
                    )
                    .into());
                }
                let mut deduped = Vec::with_capacity(exclude.len());
                for pat in exclude {
                    let clean = everyindex::connector::validate_exclude_pattern(pat)?;
                    if !deduped.contains(&clean) {
                        deduped.push(clean);
                    }
                }
                if deduped.len() > everyindex::connector::MAX_EXCLUDE_PATTERNS_PER_SOURCE {
                    return Err(format!(
                        "at most {} --exclude patterns are allowed per Source",
                        everyindex::connector::MAX_EXCLUDE_PATTERNS_PER_SOURCE
                    )
                    .into());
                }
            }
            let existing_before = catalog.list_sources()?;
            let mut source =
                add_source_with_cli_kind(catalog, *kind, root.as_deref(), name.as_deref())?;
            if !exclude.is_empty() {
                let already_existed = existing_before.iter().any(|s| s.id == source.id);
                if already_existed {
                    return Err(format!(
                        "source '{}' is already registered; update its excludes with `eidx source exclude {} --add ...`",
                        source.name, source.name
                    )
                    .into());
                }
                source.exclude_patterns = catalog.add_source_excludes(&source.name, exclude)?;
            }
            if source.kind == SourceKind::Reminders {
                eprintln!("{}", everyindex::connector::reminders::PRIVACY_NOTE);
            }
            if source.kind == SourceKind::Calendar {
                eprintln!("{}", everyindex::connector::calendar::PRIVACY_NOTE);
            }
            if source.kind == SourceKind::Contacts {
                eprintln!(
                    "Contacts is opt-in. Your directory is searchable and resolves names in Mail, Messages and Calendar. Serving this Catalog exposes all searchable Sources, including Contacts, to trusted Tailnet peers."
                );
            }
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&source)?);
            } else {
                println!(
                    "Registered source '{}' ({}) -> {}",
                    source.name, source.kind, source.root_locator
                );
                if !source.exclude_patterns.is_empty() {
                    println!("Excludes: {}", source.exclude_patterns.join(", "));
                }
                if !matches!(
                    source.kind,
                    SourceKind::Contacts | SourceKind::Calendar | SourceKind::Reminders
                ) {
                    println!(
                        "Privacy boundary: Catalog and Interpreters run locally on this Mac; \
                     indexed data stays on-host unless you connect a non-private cloud Agent."
                    );
                }
            }
        }
        SourceCommands::Exclude {
            name,
            add,
            remove,
            clear,
        } => {
            let patterns = if *clear {
                catalog.clear_source_excludes(name)?
            } else if !add.is_empty() || !remove.is_empty() {
                catalog.update_source_excludes(name, add, remove)?
            } else {
                catalog.get_source_excludes(name)?
            };
            if cli.json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "source": name,
                        "exclude_patterns": patterns,
                    }))?
                );
            } else if patterns.is_empty() {
                println!("Source '{name}' has no custom --exclude patterns.");
            } else {
                println!("Excludes for '{name}':");
                for pat in &patterns {
                    println!("  {pat}");
                }
            }
        }
        SourceCommands::Protect { check, add, remove } => {
            let report = if !check.is_empty() {
                catalog.check_protected_paths(check)?
            } else if !add.is_empty() {
                catalog.update_protected_paths(add, true)?
            } else if !remove.is_empty() {
                catalog.update_protected_paths(remove, false)?
            } else {
                let paths = catalog.protected_paths()?;
                if cli.json {
                    println!("{}", serde_json::to_string_pretty(&paths)?);
                } else {
                    for path in paths {
                        println!("{}", path.display());
                    }
                }
                return Ok(());
            };
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                println!(
                    "{} of {} paths lack an explicit protection. {} overlapping Sources ({} nested). {} indexed Items remain. {} removed.",
                    report.unprotected_paths,
                    report.paths,
                    report.overlapping_sources,
                    report.nested_sources,
                    report.indexed_items,
                    report.removed_items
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
                    if s.exclude_patterns.is_empty() {
                        println!("{} [{}] {}", s.name, s.kind, s.root_locator);
                    } else {
                        println!(
                            "{} [{}] {} (excludes: {})",
                            s.name,
                            s.kind,
                            s.root_locator,
                            s.exclude_patterns.join(", ")
                        );
                    }
                }
            }
        }
        SourceCommands::Remove { name } => {
            let report = catalog.remove_source(name)?;
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                println!(
                    "Removed source '{}' ({}) from Catalog: {} item(s), {} segment(s), {} interpretation(s), {} embedding(s), {} decision(s) cleared.",
                    report.source_name,
                    report.root_locator,
                    report.removed_items,
                    report.removed_segments,
                    report.removed_interpretations,
                    report.removed_embeddings,
                    report.removed_decisions
                );
                println!("Source files on disk were not modified.");
            }
        }
    }
    Ok(())
}

pub(crate) fn run_sync(
    cli: &Cli,
    catalog: &mut Catalog,
    source: Option<&str>,
    segment_window_secs: Option<u64>,
    no_scan: bool,
) -> CliResult {
    let result = sync_sources(cli, catalog, source, segment_window_secs, no_scan);
    // After the index is fresh: the one-time model download must never delay indexing.
    super::prefetch_rerank_model(cli);
    result
}

fn sync_sources(
    cli: &Cli,
    catalog: &mut Catalog,
    source: Option<&str>,
    segment_window_secs: Option<u64>,
    no_scan: bool,
) -> CliResult {
    let interpreters = build_sync_interpreters(cli, segment_window_secs)?;
    if no_scan {
        if interpreters.text_embedding().is_none() {
            return Err(
                "--no-scan only runs the semantic text-embedding backfill, which is off or unavailable (see `eidx doctor`)"
                    .into(),
            );
        }
        let reports = catalog.backfill_text_embeddings(source, &interpreters)?;
        if cli.json {
            println!("{}", serde_json::to_string_pretty(&reports)?);
        } else {
            for r in reports {
                println!(
                    "Embedded '{}': items={}, chunks={}, errors={}",
                    r.source_name,
                    r.embedded_items,
                    r.chunks,
                    r.errors.len()
                );
                for err in &r.errors {
                    eprintln!("  error [{}]: {}", err.locator, err.message);
                }
            }
        }
        return Ok(());
    }
    let mut failures = Vec::new();
    let reports = match source {
        Some(name) => vec![catalog.sync_source(name, &interpreters)?],
        None => catalog.sync_all_sources_with_handler(&interpreters, |name, err| {
            failures.push(format!("Source '{name}': connector error: {err}"));
            Ok(())
        })?,
    };
    if cli.json {
        println!("{}", serde_json::to_string_pretty(&reports)?);
    } else if reports.is_empty() && failures.is_empty() {
        println!(
            "No Sources registered yet. Register one with `eidx source add <PATH> --name <NAME>`."
        );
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
            print_sync_diagnostics(&r);
        }
    }
    if !failures.is_empty() {
        return Err(failures.join("\n").into());
    }
    Ok(())
}

fn print_sync_diagnostics(report: &SyncReport) {
    for warning in &report.warnings {
        eprintln!(
            "  warning [{}]: {} Previously indexed items still searchable: {}.",
            report.source_name, warning.message, warning.retained_items
        );
    }
    for err in &report.errors {
        eprintln!("  error [{}]: {}", err.locator, err.message);
    }
}

/// Options for `eidx watch`.
pub(crate) struct WatchOptions<'a> {
    pub source: Option<&'a str>,
    pub interval_secs: Option<u64>,
    pub poll: bool,
    pub debounce_ms: u64,
    pub segment_window_secs: Option<u64>,
    pub max_runs: Option<usize>,
}

pub(crate) fn run_watch(
    cli: &Cli,
    catalog: &mut Catalog,
    catalog_path: &Path,
    opts: WatchOptions<'_>,
) -> CliResult {
    let sources = ensure_registered_source(catalog, opts.source)?;
    if opts.max_runs == Some(0) {
        return Ok(());
    }
    let interpreters = build_sync_interpreters(cli, opts.segment_window_secs)?;
    let resolved_catalog = absolutize_path(catalog_path);
    let loop_opts = WatchLoopOptions {
        poll: opts.poll,
        interval: opts.interval_secs.map(Duration::from_secs),
        debounce: Duration::from_millis(opts.debounce_ms),
        max_runs: opts.max_runs,
        ignore: vec![
            resolved_catalog.clone(),
            resolved_catalog.with_file_name("logs"),
            // Searches elsewhere append to the query log (ADR 0015) beside the Catalog, which a
            // Source root may contain.
            everyindex::query_log::query_log_path(&resolved_catalog),
        ],
    };
    run_watch_loop(
        &sources,
        opts.source,
        &loop_opts,
        |msg| eprintln!("watch: {msg}"),
        |pass| watch_pass(cli, catalog, &interpreters, opts.source, pass),
    )
}

/// Runs one incremental Sync pass and prints its tick. Sync failures are reported and
/// retried on the next pass rather than ending the watch.
fn watch_pass(
    cli: &Cli,
    catalog: &mut Catalog,
    interpreters: &InterpreterSuite,
    source: Option<&str>,
    pass: &WatchPass,
) -> CliResult {
    let tick = pass.tick;
    let mut had_error = false;
    let target_names: Vec<String> = match (&pass.sources, source) {
        (Some(names), _) => names.clone(),
        (None, Some(name)) => vec![name.to_string()],
        (None, None) => match catalog.list_sources() {
            Ok(sources) => sources.into_iter().map(|s| s.name).collect(),
            Err(err) => {
                had_error = true;
                report_watch_error(cli, tick, None, &err.to_string())?;
                Vec::new()
            }
        },
    };

    let mut reports = Vec::with_capacity(target_names.len());
    for name in &target_names {
        match catalog.sync_source(name, interpreters) {
            Ok(report) => reports.push(report),
            Err(err) => {
                had_error = true;
                report_watch_error(cli, tick, Some(name), &err.to_string())?;
            }
        }
    }

    if !reports.is_empty() || !had_error {
        if cli.json {
            println!(
                "{}",
                serde_json::to_string(&serde_json::json!({
                    "tick": tick,
                    "trigger": pass.trigger.as_str(),
                    "reports": reports,
                }))?
            );
        } else {
            for r in &reports {
                println!(
                    "[watch #{tick} {}] '{}': indexed={}, updated={}, skipped={}, stale={}, errors={}",
                    pass.trigger.as_str(),
                    r.source_name,
                    r.indexed,
                    r.updated,
                    r.skipped,
                    r.marked_stale,
                    r.errors.len()
                );
                print_sync_diagnostics(r);
            }
        }
    }
    Ok(())
}

fn report_watch_error(cli: &Cli, tick: usize, source: Option<&str>, message: &str) -> CliResult {
    if cli.json {
        let mut payload = serde_json::json!({ "tick": tick, "error": message });
        if let Some(name) = source {
            payload["source"] = serde_json::json!(name);
        }
        eprintln!("{}", serde_json::to_string(&payload)?);
    } else if let Some(name) = source {
        eprintln!("[watch #{tick}] transient sync error for '{name}' (will retry): {message}");
    } else {
        eprintln!(
            "[watch #{tick}] transient catalog error listing sources (will retry): {message}"
        );
    }
    Ok(())
}

pub(crate) fn run_launchd_with_catalog(
    cli: &Cli,
    catalog: &Catalog,
    catalog_path: &Path,
    command: &LaunchdCommands,
) -> CliResult {
    match command {
        LaunchdCommands::Status { .. } | LaunchdCommands::Uninstall { .. } => {
            unreachable!("handled prior to opening Catalog")
        }
        LaunchdCommands::Print { sync } => {
            let cfg = build_launchd_config_from_cli(cli, catalog, catalog_path, sync)?;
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
            let cfg = build_launchd_config_from_cli(cli, catalog, catalog_path, sync)?;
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
    }
    Ok(())
}

fn resolve_systemd_unit_prefix(prefix: Option<&str>) -> CliResult<String> {
    match prefix {
        None => Ok(DEFAULT_SYSTEMD_UNIT_PREFIX.to_string()),
        Some(raw) => Ok(validate_unit_prefix(raw)?.to_string()),
    }
}

fn resolve_systemd_unit_dir(unit_dir: Option<&Path>) -> CliResult<PathBuf> {
    match unit_dir {
        Some(dir) => Ok(absolutize_path(dir)),
        None => Ok(default_unit_dir()?),
    }
}

pub(super) fn systemd_sync_config(
    cli: &Cli,
    catalog_path: &Path,
    args: &SystemdSyncArgs,
) -> CliResult<SystemdSyncConfig> {
    let unit_prefix = resolve_systemd_unit_prefix(args.unit_prefix.as_deref())?;
    if args.interval_secs == 0 {
        return Err("systemd sync --interval-secs must be at least 1".into());
    }
    let resolved_catalog = absolutize_path(catalog_path);
    let program_arguments = sync_program_arguments(
        cli,
        &resolved_catalog,
        args.source.as_deref(),
        args.segment_window_secs,
        true,
    )?;
    Ok(SystemdSyncConfig {
        unit_prefix,
        program_arguments,
        interval_secs: args.interval_secs,
        env_path: DEFAULT_SYSTEMD_ENV_PATH.to_string(),
    })
}

fn ensure_registered_source_if_specified(
    catalog_path: &Path,
    source: Option<&str>,
) -> CliResult<()> {
    let Some(target_source) = source else {
        return Ok(());
    };
    if !catalog_path.try_exists()? {
        return Err(format!(
            "Catalog '{}' does not exist yet; register source '{target_source}' before installing a source-scoped timer",
            catalog_path.display()
        )
        .into());
    }
    let sources = Catalog::inspect_sources(catalog_path)?;
    if !sources.iter().any(|s| s.name == target_source) {
        return Err(format!("source '{target_source}' is not registered in this Catalog").into());
    }
    Ok(())
}

pub(crate) fn run_systemd(cli: &Cli, command: &SystemdCommands) -> CliResult {
    match command {
        SystemdCommands::Print { sync } => {
            let catalog_path = cli.catalog_path();
            ensure_registered_source_if_specified(&catalog_path, sync.source.as_deref())?;
            let cfg = systemd_sync_config(cli, &catalog_path, sync)?;
            let service_unit = render_sync_service(&cfg)?;
            let timer_unit = render_sync_timer(&cfg)?;
            if cli.json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "unit_prefix": cfg.unit_prefix,
                        "service_name": cfg.service_unit_name(),
                        "timer_name": cfg.timer_unit_name(),
                        "program_arguments": cfg.program_arguments,
                        "interval_secs": cfg.interval_secs,
                        "service_unit": service_unit,
                        "timer_unit": timer_unit,
                    }))?
                );
            } else {
                println!("# {}", cfg.service_unit_name());
                print!("{service_unit}");
                println!("\n# {}", cfg.timer_unit_name());
                print!("{timer_unit}");
            }
        }
        SystemdCommands::Install {
            sync,
            unit_dir,
            no_load,
        } => {
            let catalog_path = cli.catalog_path();
            ensure_registered_source_if_specified(&catalog_path, sync.source.as_deref())?;
            let cfg = systemd_sync_config(cli, &catalog_path, sync)?;
            let dir = resolve_systemd_unit_dir(unit_dir.as_deref())?;
            let (planned_service, planned_timer) =
                everyindex::systemd::unit_paths(&dir, &cfg.unit_prefix)?;
            let resolved_catalog = absolutize_path(&catalog_path);
            if absolutize_path(&planned_service) == resolved_catalog
                || absolutize_path(&planned_timer) == resolved_catalog
            {
                return Err("Catalog and systemd unit file must have distinct paths".into());
            }
            let (service_path, timer_path) = install_sync_units(&dir, &cfg, !*no_load)?;
            let loaded = !*no_load;
            if cli.json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "unit_prefix": cfg.unit_prefix,
                        "service_path": service_path.display().to_string(),
                        "timer_path": timer_path.display().to_string(),
                        "interval_secs": cfg.interval_secs,
                        "loaded": loaded,
                    }))?
                );
            } else {
                println!(
                    "Installed systemd Sync timer '{}' -> {} and {} (loaded={})",
                    cfg.unit_prefix,
                    service_path.display(),
                    timer_path.display(),
                    loaded
                );
            }
        }
        SystemdCommands::Status {
            unit_prefix,
            unit_dir,
        } => {
            let prefix = resolve_systemd_unit_prefix(unit_prefix.as_deref())?;
            let dir = resolve_systemd_unit_dir(unit_dir.as_deref())?;
            let status = sync_timer_status(&dir, &prefix)?;
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&status)?);
            } else {
                println!("systemd Sync timer '{}':", status.unit_prefix);
                println!(
                    "  service: {} (installed={})",
                    status.service_path.display(),
                    status.service_installed
                );
                println!(
                    "  timer:   {} (installed={})",
                    status.timer_path.display(),
                    status.timer_installed
                );
                println!("  enabled: {}", status.enabled);
                println!("  active:  {}", status.active);
                if let Some(ref detail) = status.detail {
                    println!("  detail:  {detail}");
                }
            }
        }
        SystemdCommands::Uninstall {
            unit_prefix,
            unit_dir,
            no_unload,
        } => {
            let prefix = resolve_systemd_unit_prefix(unit_prefix.as_deref())?;
            let dir = resolve_systemd_unit_dir(unit_dir.as_deref())?;
            let result = uninstall_sync_units(&dir, &prefix, !*no_unload)?;
            if cli.json {
                let (service_path, timer_path) = everyindex::systemd::unit_paths(&dir, &prefix)?;
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "unit_prefix": prefix,
                        "service_path": service_path.display().to_string(),
                        "timer_path": timer_path.display().to_string(),
                        "unloaded": result.unloaded,
                        "removed": result.removed(),
                        "removed_service": result.removed_service,
                        "removed_timer": result.removed_timer,
                    }))?
                );
            } else {
                println!(
                    "Uninstalled systemd Sync timer '{}' from {} (unloaded={}, removed={})",
                    prefix,
                    dir.display(),
                    result.unloaded,
                    result.removed()
                );
            }
        }
    }
    Ok(())
}
