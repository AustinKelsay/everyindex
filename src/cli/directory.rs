use super::{Cli, CliResult};
use clap::Subcommand;
use everyindex::catalog::{Catalog, DirectoryCardMap, DirectoryOverlay};
use std::path::PathBuf;

const DEFAULT_STALE_AFTER_SECS: u64 = 86_400;

#[derive(Debug, Subcommand)]
pub enum DirectoryCommands {
    /// Emit a read-only live overlay of observed Catalog facts for Directory cards
    Overlay {
        /// Path to the local card-binding JSON file (default: ~/.config/everyindex/directory-cards.json)
        #[arg(long)]
        map: Option<PathBuf>,
        /// Age in seconds after which a Source sync is reported as Stale (default: 86400)
        #[arg(long, default_value_t = DEFAULT_STALE_AFTER_SECS)]
        stale_after_secs: u64,
    },
}

fn default_map_path() -> Option<PathBuf> {
    everyindex::config::default_config_path().map(|p| p.with_file_name("directory-cards.json"))
}

pub(super) fn run(cli: &Cli, command: &DirectoryCommands) -> CliResult {
    match command {
        DirectoryCommands::Overlay {
            map,
            stale_after_secs,
        } => {
            let (path, explicit) = match map {
                Some(p) => (p.clone(), true),
                None => match default_map_path() {
                    Some(p) => (p, false),
                    None => {
                        println!(
                            "{}",
                            serde_json::to_string_pretty(&DirectoryOverlay::empty())?
                        );
                        return Ok(());
                    }
                },
            };
            let bytes = match std::fs::read(&path) {
                Ok(b) => b,
                Err(e) if !explicit && e.kind() == std::io::ErrorKind::NotFound => {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&DirectoryOverlay::empty())?
                    );
                    return Ok(());
                }
                Err(e) => return Err(format!("cannot read Directory card map: {e}").into()),
            };
            let card_map: DirectoryCardMap = serde_json::from_slice(&bytes)
                .map_err(|e| format!("invalid Directory card map JSON: {e}"))?;
            let catalog_path = cli.catalog_path();
            let overlay = if !catalog_path.exists() {
                DirectoryOverlay::offline_for(&card_map)
            } else {
                let catalog = Catalog::open_readonly(catalog_path)?;
                catalog.directory_overlay(&card_map, *stale_after_secs)?
            };
            println!("{}", serde_json::to_string_pretty(&overlay)?);
            Ok(())
        }
    }
}
