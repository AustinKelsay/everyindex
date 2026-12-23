use super::{Cli, CliResult};
use clap::Subcommand;
use everyindex::catalog::{Catalog, DirectoryCardMap, DirectoryOverlay};
use std::collections::BTreeMap;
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

            let default_catalog_path = cli.catalog_path().to_path_buf();
            let mut opened: BTreeMap<PathBuf, Option<Catalog>> = BTreeMap::new();
            let mut overlay = DirectoryOverlay::empty();

            for (card_id, binding) in &card_map.cards {
                let target_path = match binding.catalog_override() {
                    Some(raw) => everyindex::config::expand_tilde(raw),
                    None => default_catalog_path.clone(),
                };
                if !opened.contains_key(&target_path) {
                    let cat = if target_path.exists() {
                        Some(Catalog::open_readonly(&target_path)?)
                    } else {
                        None
                    };
                    opened.insert(target_path.clone(), cat);
                }
                let card = match opened.get(&target_path).and_then(Option::as_ref) {
                    Some(cat) => cat.directory_overlay_card(binding, *stale_after_secs)?,
                    None => DirectoryOverlay::offline_card(),
                };
                overlay.cards.insert(card_id.clone(), card);
            }

            println!("{}", serde_json::to_string_pretty(&overlay)?);
            Ok(())
        }
    }
}
