//! `eidx status` and `eidx compact` subcommand handlers.

use super::{Cli, CliResult};
use everyindex::catalog::{Catalog, CatalogStats};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(serde::Serialize)]
struct StatusReport {
    catalog_path: String,
    catalog_exists: bool,
    stats: Option<CatalogStats>,
}

pub(crate) fn run_status(cli: &Cli) -> CliResult {
    let catalog_path = cli.catalog_path();
    let catalog_exists = catalog_path.is_file();
    let stats = if catalog_exists {
        Some(Catalog::open_readonly(&catalog_path).and_then(|c| c.stats())?)
    } else {
        None
    };
    let report = StatusReport {
        catalog_path: catalog_path.display().to_string(),
        catalog_exists,
        stats,
    };
    if cli.json {
        println!("{}", serde_json::to_string_pretty(&report)?);
        return Ok(());
    }

    let Some(stats) = report.stats else {
        println!("No Catalog at {} yet.", report.catalog_path);
        println!(
            "Register a folder with `eidx source add <PATH> --name <NAME>`, then run `eidx sync`."
        );
        return Ok(());
    };
    println!(
        "Catalog: {} (schema v{}, {})",
        report.catalog_path,
        stats.schema_version,
        human_bytes(stats.db_bytes)
    );
    println!(
        "Totals:  {} Sources, {} active Items ({} stale), {} Segments, {} Interpretations, {} Embeddings, {} Decisions",
        stats.sources,
        stats.active_items,
        stats.stale_items,
        stats.segments,
        stats.interpretations,
        stats.embeddings,
        stats.decisions
    );
    if stats.per_source.is_empty() {
        println!("\nNo Sources registered. Add one with `eidx source add <PATH> --name <NAME>`.");
        return Ok(());
    }

    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    let name_w = stats
        .per_source
        .iter()
        .map(|s| s.source.name.chars().count())
        .max()
        .unwrap_or(0)
        .max("SOURCE".len());
    let kind_w = stats
        .per_source
        .iter()
        .map(|s| s.source.kind.as_str().len())
        .max()
        .unwrap_or(0)
        .max("KIND".len());
    println!();
    println!(
        "{:<name_w$}  {:<kind_w$}  {:>7}  {:>6}  {:>9}  {:>8}  {:>15}  {:>10}  {:>9}  LAST SYNC",
        "SOURCE",
        "KIND",
        "ITEMS",
        "STALE",
        "INDEXED",
        "SEGMENTS",
        "INTERPRETATIONS",
        "EMBEDDINGS",
        "DECISIONS"
    );
    for s in &stats.per_source {
        let last_sync = s
            .source
            .last_synced_at_ms
            .map(|ms| relative_age(now_ms, ms))
            .unwrap_or_else(|| "never".to_string());
        println!(
            "{:<name_w$}  {:<kind_w$}  {:>7}  {:>6}  {:>9}  {:>8}  {:>15}  {:>10}  {:>9}  {}",
            s.source.name,
            s.source.kind.as_str(),
            s.active_items,
            s.stale_items,
            human_bytes(s.indexed_bytes),
            s.segments,
            s.interpretations,
            s.embeddings,
            s.decisions,
            last_sync
        );
    }
    println!();
    println!("Roots (indexed in place, never copied):");
    for s in &stats.per_source {
        println!("  {:<name_w$}  {}", s.source.name, s.source.root_locator);
    }
    Ok(())
}

pub(crate) fn run_compact(cli: &Cli) -> CliResult {
    let catalog_path = cli.catalog_path();
    if !catalog_path.is_file() {
        return Err(format!(
            "no Catalog at {}; nothing to compact (run `eidx source add` and `eidx sync` first)",
            catalog_path.display()
        )
        .into());
    }
    let mut catalog = Catalog::open(&catalog_path)?;
    let report = catalog.compact()?;
    if cli.json {
        println!("{}", serde_json::to_string_pretty(&report)?);
        return Ok(());
    }
    let before = report.bytes_before + report.wal_bytes_before;
    let after = report.bytes_after + report.wal_bytes_after;
    let reclaimed = if report.reclaimed_bytes > 0 {
        format!("{} reclaimed", human_bytes(report.reclaimed_bytes as u64))
    } else {
        "already compact".to_string()
    };
    println!(
        "Compacted Catalog {}: {} -> {} ({reclaimed}).",
        report.catalog_path,
        human_bytes(before),
        human_bytes(after)
    );
    if report.checkpoint_busy {
        println!(
            "Note: another process (e.g. `eidx mcp serve` or `eidx watch`) held a read snapshot, so the WAL was not fully truncated."
        );
    }
    println!("Source files on disk were not modified.");
    Ok(())
}

fn human_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

fn relative_age(now_ms: i64, then_ms: i64) -> String {
    let secs = (now_ms - then_ms).max(0) / 1000;
    match secs {
        0..=59 => format!("{secs}s ago"),
        60..=3_599 => format!("{}m ago", secs / 60),
        3_600..=86_399 => format!("{}h ago", secs / 3_600),
        _ => format!("{}d ago", secs / 86_400),
    }
}

#[cfg(test)]
mod tests {
    use super::{human_bytes, relative_age};

    #[test]
    fn human_bytes_scales_units() {
        assert_eq!(human_bytes(512), "512 B");
        assert_eq!(human_bytes(1536), "1.5 KB");
        assert_eq!(human_bytes(9_281_384), "8.9 MB");
    }

    #[test]
    fn relative_age_buckets_and_clamps_clock_skew() {
        assert_eq!(relative_age(10_000, 7_000), "3s ago");
        assert_eq!(relative_age(600_000, 0), "10m ago");
        assert_eq!(relative_age(7_200_000, 0), "2h ago");
        assert_eq!(relative_age(3 * 86_400_000, 0), "3d ago");
        assert_eq!(relative_age(0, 5_000), "0s ago");
    }
}
