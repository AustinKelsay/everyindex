//! `eidx query-log` subcommand handlers (ADR 0015).

use super::{Cli, CliResult};
use everyindex::query_log::{clear_query_log, query_log_path};

/// `eidx query-log clear`: delete `query_log.jsonl` beside the Catalog. Needs no Catalog and
/// works whether or not the log is currently turned on.
pub(crate) fn run_clear(cli: &Cli) -> CliResult {
    let path = query_log_path(&cli.catalog_path());
    let cleared = clear_query_log(&path)?;
    if cli.json {
        println!(
            "{}",
            serde_json::json!({
                "path": path.display().to_string(),
                "deleted": cleared.is_some(),
                "bytes": cleared.unwrap_or(0),
            })
        );
    } else if let Some(bytes) = cleared {
        println!("Deleted the query log {} ({bytes} bytes).", path.display());
    } else {
        println!("No query log at {}.", path.display());
    }
    Ok(())
}
