use super::{Cli, CliResult};
use clap::{Subcommand, ValueEnum};
use everyindex::catalog::{
    Catalog, DEFAULT_SUGGEST_LIMIT, DirectoryCardMap, DirectoryExistingIndex,
    DirectoryInventorySnapshot, DirectoryOverlay, DirectorySuggestOptions, DirectorySuggestReport,
    DirectorySuggestionKind,
};
use std::collections::BTreeMap;
use std::path::PathBuf;

const DEFAULT_STALE_AFTER_SECS: u64 = 86_400;

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum SuggestKindArg {
    Skill,
    Repo,
    Account,
    Source,
}

impl From<SuggestKindArg> for DirectorySuggestionKind {
    fn from(value: SuggestKindArg) -> Self {
        match value {
            SuggestKindArg::Skill => Self::Skill,
            SuggestKindArg::Repo => Self::Repo,
            SuggestKindArg::Account => Self::Account,
            SuggestKindArg::Source => Self::Source,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum, PartialEq, Eq)]
pub enum SuggestFormat {
    /// Structured suggestion report with card drafts, provenance, and overlay bindings
    Json,
    /// Portable Directory v1 JSON document (`{ version: 1, cards, decks: [] }`) for "Add only new items"
    DirectoryV1,
    /// Compact Markdown checklist ready to route through the Universal Inbox (`#inbox` -> Clarify)
    Inbox,
}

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
    /// Emit read-only Directory v1 card suggestions for newly discovered items without creating cards
    Suggest {
        /// Path to the local card-binding JSON file used to exclude already-bound items (default: ~/.config/everyindex/directory-cards.json)
        #[arg(long)]
        map: Option<PathBuf>,
        /// Optional path to a Directory v1 JSON inventory export used to skip existing cards by ID, title, or link
        #[arg(long)]
        inventory: Option<PathBuf>,
        /// Candidate kinds to scan (repeatable; defaults to skill, repo, account)
        #[arg(long = "kind", value_enum)]
        kinds: Vec<SuggestKindArg>,
        /// Limit suggestions to one or more Source names (repeatable)
        #[arg(long = "source")]
        sources: Vec<String>,
        /// Only suggest items first seen within the last N seconds
        #[arg(long)]
        since_secs: Option<u64>,
        /// Maximum number of suggestions to emit (default: 25, max: 200)
        #[arg(long, default_value_t = DEFAULT_SUGGEST_LIMIT)]
        limit: usize,
        /// Output shape: json (default), directory-v1 (importable JSON), or inbox (Markdown for #inbox -> Clarify)
        #[arg(long, value_enum, default_value_t = SuggestFormat::Json)]
        format: SuggestFormat,
    },
}

fn default_map_path() -> Option<PathBuf> {
    everyindex::config::default_config_path().map(|p| p.with_file_name("directory-cards.json"))
}

fn load_optional_card_map(map: &Option<PathBuf>) -> CliResult<Option<DirectoryCardMap>> {
    let (path, explicit) = match map {
        Some(p) => (p.clone(), true),
        None => match default_map_path() {
            Some(p) => (p, false),
            None => return Ok(None),
        },
    };
    let bytes = match std::fs::read(&path) {
        Ok(b) => b,
        Err(e) if !explicit && e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("cannot read Directory card map: {e}").into()),
    };
    let card_map: DirectoryCardMap = serde_json::from_slice(&bytes)
        .map_err(|e| format!("invalid Directory card map JSON: {e}"))?;
    Ok(Some(card_map))
}

pub(super) fn run(cli: &Cli, command: &DirectoryCommands) -> CliResult {
    match command {
        DirectoryCommands::Overlay {
            map,
            stale_after_secs,
        } => {
            let Some(card_map) = load_optional_card_map(map)? else {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&DirectoryOverlay::empty())?
                );
                return Ok(());
            };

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
        DirectoryCommands::Suggest {
            map,
            inventory,
            kinds,
            sources,
            since_secs,
            limit,
            format,
        } => {
            let mut existing = DirectoryExistingIndex::default();
            if let Some(card_map) = load_optional_card_map(map)? {
                existing.extend_from_map(&card_map);
            }
            if let Some(inv_path) = inventory {
                let bytes = std::fs::read(inv_path)
                    .map_err(|e| format!("cannot read Directory inventory JSON: {e}"))?;
                let snapshot: DirectoryInventorySnapshot = serde_json::from_slice(&bytes)
                    .map_err(|e| format!("invalid Directory inventory JSON: {e}"))?;
                existing.extend_from_inventory(&snapshot);
            }

            let catalog_path = cli.catalog_path();
            let report = if catalog_path.exists() {
                let cat = Catalog::open_readonly(catalog_path)?;
                let opts = DirectorySuggestOptions {
                    kinds: kinds.iter().copied().map(Into::into).collect(),
                    sources: sources.clone(),
                    since_secs: *since_secs,
                    limit: *limit,
                    existing,
                };
                cat.directory_suggestions(&opts)?
            } else {
                DirectorySuggestReport::empty()
            };

            match format {
                SuggestFormat::Json => {
                    println!("{}", serde_json::to_string_pretty(&report)?);
                }
                SuggestFormat::DirectoryV1 => {
                    let doc = report.into_directory_v1();
                    println!("{}", serde_json::to_string_pretty(&doc)?);
                }
                SuggestFormat::Inbox => {
                    print!("{}", report.render_inbox_markdown());
                }
            }
            Ok(())
        }
    }
}
