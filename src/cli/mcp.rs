//! `eidx mcp setup` and `eidx mcp serve` subcommand handlers.

use super::{
    Cli, CliResult, McpCommands, absolutize_path, build_decision_interpreter,
    build_text_interpreter, build_visual_interpreter, resolve_default_helper_script,
};
use everyindex::catalog::Catalog;
use everyindex::interpreter::{DEFAULT_CLEF_MODEL, DEFAULT_CLIPSTRAL_MODEL};
use everyindex::mcp::{McpServer, build_mcp_client_config_with_args, privacy_boundary_notice};

fn collect_mcp_setup_global_args(cli: &Cli) -> Vec<String> {
    let mut args = Vec::new();
    cli.append_config_args(&mut args);
    if let Some(source) = cli.distill() {
        let exe = source.executable;
        let resolved = if !exe.is_absolute() && exe.components().count() > 1 {
            absolutize_path(&exe)
        } else {
            exe
        };
        args.extend([
            "--distill-provider".into(),
            source.provider,
            "--distill-bin".into(),
            resolved.to_string_lossy().into_owned(),
        ]);
        if let Some(model) = source.model {
            args.extend(["--distill-model".into(), model]);
        }
    }
    if let Some(ref catalog) = cli.catalog {
        args.push("--catalog".to_string());
        args.push(absolutize_path(catalog).to_string_lossy().into_owned());
    }
    if !cli.no_visual && cli.visual_url().is_none() {
        if cli.visual {
            args.push("--visual".to_string());
        }
        if let Some(ref cmd) = cli.clipstral_cmd {
            args.push("--clipstral-cmd".to_string());
            args.push(cmd.clone());
        } else if let Some(ref helper) = cli.clipstral_helper {
            args.push("--clipstral-helper".to_string());
            args.push(absolutize_path(helper).to_string_lossy().into_owned());
        } else if cli.visual {
            let resolved_helper = resolve_default_helper_script();
            if resolved_helper.is_file() {
                args.push("--clipstral-helper".to_string());
                args.push(
                    absolutize_path(&resolved_helper)
                        .to_string_lossy()
                        .into_owned(),
                );
            }
        }
        let model_path = std::path::Path::new(&cli.clipstral_model);
        if model_path.is_dir() {
            args.push("--clipstral-model".to_string());
            args.push(absolutize_path(model_path).to_string_lossy().into_owned());
        } else if cli.clipstral_model != DEFAULT_CLIPSTRAL_MODEL {
            args.push("--clipstral-model".to_string());
            args.push(cli.clipstral_model.clone());
        }
        if let Some(ref preset) = cli.clipstral_preset {
            args.push("--clipstral-preset".to_string());
            args.push(preset.clone());
        }
    }
    if cli.query_log_enabled() {
        if cli.query_log_from_env {
            eprintln!(
                "note: EIDX_QUERY_LOG is on, so this MCP config logs searches and peeks too; \
                 pass --query-log=false to leave it out"
            );
        } else if cli.query_log_from_config {
            eprintln!(
                "note: query_log = true is set in config.toml, so this MCP config logs searches and peeks too; \
                 pass --query-log=false to leave it out"
            );
        }
        args.push("--query-log".to_string());
    } else if cli.query_log == Some(false) {
        args.push("--query-log=false".to_string());
    }
    cli.append_model_args(&mut args);
    if cli.rerank_url().is_none()
        && let Some(ref helper) = cli.rerank_helper
    {
        args.push("--rerank-helper".into());
        args.push(absolutize_path(helper).to_string_lossy().into_owned());
    }
    if let Some(url) = cli.triage_url() {
        args.push("--triage-url".to_string());
        args.push(url.to_string());
        if let Some(model) = cli.triage_model() {
            args.push(format!("--triage-model={model}"));
        }
    } else if cli.clef_model != DEFAULT_CLEF_MODEL {
        args.push("--clef-model".to_string());
        args.push(cli.clef_model.clone());
    }
    if let Some(ref rclone_bin) = cli.rclone_bin {
        args.push("--rclone-bin".to_string());
        let resolved = if !rclone_bin.is_absolute() && rclone_bin.components().count() > 1 {
            absolutize_path(rclone_bin)
        } else {
            rclone_bin.clone()
        };
        args.push(resolved.to_string_lossy().into_owned());
    }
    args
}

pub(super) fn setup_output(cli: &Cli) -> CliResult<String> {
    let command = std::env::current_exe()
        .ok()
        .and_then(|p| p.to_str().map(str::to_string))
        .unwrap_or_else(|| "eidx".to_string());
    let global_args = collect_mcp_setup_global_args(cli);
    let snippet = build_mcp_client_config_with_args(&command, &global_args);
    if cli.json {
        let payload = serde_json::json!({
            "privacy_boundary_notice": privacy_boundary_notice(),
            "mcpServers": snippet["mcpServers"]
        });
        Ok(serde_json::to_string_pretty(&payload)?)
    } else {
        Ok(format!(
            "=== PRIVACY BOUNDARY WARNING (ADR 0006) ===\n{}\n\nAdd this snippet to your MCP client configuration:\n{}",
            privacy_boundary_notice(),
            serde_json::to_string_pretty(&snippet)?
        ))
    }
}

pub(crate) fn run_mcp_setup(cli: &Cli) -> CliResult {
    println!("{}", setup_output(cli)?);
    Ok(())
}

pub(crate) fn run_mcp_with_catalog(
    cli: &Cli,
    mut catalog: Catalog,
    command: &McpCommands,
) -> CliResult {
    match command {
        McpCommands::Setup => unreachable!("handled prior to opening Catalog"),
        McpCommands::Serve => {
            if let Some(visual) = build_visual_interpreter(cli)? {
                catalog.set_visual_interpreter(Some(visual));
            }
            catalog.set_text_interpreter(build_text_interpreter(cli)?);
            catalog.set_reranker(super::build_reranker(cli)?, cli.rerank_enabled());
            let decision_interpreter = build_decision_interpreter(cli)?;

            eprintln!("Everyindex read-only MCP server ready on stdio.");
            eprintln!("{}", privacy_boundary_notice());

            let mut server =
                McpServer::new(catalog).with_decision_interpreter(decision_interpreter);
            if let Some(source) = cli.distill() {
                eprintln!(
                    "Distill sessions enabled for this server. Use only with the configured provider."
                );
                server = server.with_distill(source);
            }
            if let Some(log) = cli.query_log() {
                server = server.with_query_log(log);
            }
            let stdin = std::io::stdin();
            let stdout = std::io::stdout();
            server.serve_stdio(stdin.lock(), stdout.lock())?;
            Ok(())
        }
    }
}
