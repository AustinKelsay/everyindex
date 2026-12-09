//! `eidx query-log` and `eidx mark` subcommand handlers (ADR 0015).

use super::{Cli, CliResult, MarkArgs};
use everyindex::query_log::{QuerySurface, clear_query_log, query_log_path};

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

/// What the Owner asked `eidx mark` to record: the number of a Match, or "none was right".
fn parse_mark_target(raw: &str) -> CliResult<Option<usize>> {
    if raw.eq_ignore_ascii_case("none") {
        return Ok(None);
    }
    match raw.parse::<i64>() {
        Ok(n) if n >= 1 => Ok(Some(n as usize)),
        Ok(_) => Err("the Match number must be 1 or higher (or `none`)".into()),
        Err(_) => Err("expected the number of a Match from your last search, or `none`".into()),
    }
}

/// `eidx mark <n>` / `eidx mark none`: append a `mark` event for the most recent logged search,
/// from either surface. Needs no Catalog. Errors never echo a query, path, or snippet.
pub(crate) fn run_mark(cli: &Cli, args: &MarkArgs) -> CliResult {
    let rank = parse_mark_target(&args.target)?;
    let Some(log) = cli.query_log() else {
        return Err("the query log is off, so there is no search to mark. Turn it on with --query-log or EIDX_QUERY_LOG=1, search, then run `eidx mark <n>`".into());
    };
    let record = log.log_mark(QuerySurface::Cli, rank)?;
    if cli.json {
        println!("{}", serde_json::to_string(&record)?);
    } else if let Some(n) = record.rank {
        println!("Marked Match {n} of your last search as the right one.");
    } else {
        println!("Marked your last search: no Match was right.");
    }
    Ok(())
}
