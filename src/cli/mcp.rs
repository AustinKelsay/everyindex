//! `eidx mcp setup` and `eidx mcp serve` subcommand handlers.

use super::{Cli, CliResult, McpCommands, build_visual_interpreter};
use everyindex::catalog::Catalog;
use everyindex::interpreter::OllamaClefInterpreter;
use everyindex::mcp::{McpServer, build_mcp_client_config, privacy_boundary_notice};

pub(crate) fn run_mcp_setup(cli: &Cli) -> CliResult {
    let command = std::env::current_exe()
        .ok()
        .and_then(|p| p.to_str().map(str::to_string))
        .unwrap_or_else(|| "eidx".to_string());
    let snippet = build_mcp_client_config(&command, cli.catalog.as_deref());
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
            let decision_interpreter = OllamaClefInterpreter::new(&cli.ollama_url, &cli.clef_model);

            eprintln!("Everyindex read-only MCP server ready on stdio.");
            eprintln!("{}", privacy_boundary_notice());

            let mut server =
                McpServer::new(catalog).with_decision_interpreter(Box::new(decision_interpreter));
            let stdin = std::io::stdin();
            let stdout = std::io::stdout();
            server.serve_stdio(stdin.lock(), stdout.lock())?;
            Ok(())
        }
    }
}
