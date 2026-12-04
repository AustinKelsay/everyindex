use clap::{Parser, Subcommand};
use organize_everything::catalog::{
    Catalog, DEFAULT_MAX_SNIPPET_CHARS, DEFAULT_PEEK_MAX_CHARS, DEFAULT_SEARCH_LIMIT, PeekRequest,
    SearchQuery,
};
use organize_everything::interpreter::InterpreterSuite;
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Debug, Parser)]
#[command(
    name = "oe",
    about = "Local, private, agent-first Catalog and Action interface"
)]
struct Cli {
    /// Path to the local SQLite Catalog file
    #[arg(long, global = true, env = "OE_CATALOG")]
    catalog: Option<PathBuf>,

    /// Emit machine-readable JSON output
    #[arg(long, global = true)]
    json: bool,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Manage registered Sources
    Source {
        #[command(subcommand)]
        command: SourceCommands,
    },
    /// Sync registered Sources incrementally into the local Catalog
    Sync {
        /// Sync only the named Source
        #[arg(long)]
        source: Option<String>,
    },
    /// Search the Catalog and return compact Matches
    Search {
        /// Search query text
        query: String,
        /// Restrict matches to a named Source
        #[arg(long)]
        source: Option<String>,
        /// Maximum number of Matches to return
        #[arg(long, default_value_t = DEFAULT_SEARCH_LIMIT)]
        limit: usize,
        /// Maximum snippet length in characters
        #[arg(long, default_value_t = DEFAULT_MAX_SNIPPET_CHARS)]
        max_snippet_chars: usize,
    },
    /// Inspect a single Match locator with bounded text/OCR excerpts and metadata
    Peek {
        /// Item locator (path returned by search)
        locator: String,
        /// Maximum excerpt characters to return per Interpretation
        #[arg(long, default_value_t = DEFAULT_PEEK_MAX_CHARS)]
        max_chars: usize,
        /// Character offset into each Interpretation
        #[arg(long, default_value_t = 0)]
        offset: usize,
    },
}

#[derive(Debug, Subcommand)]
enum SourceCommands {
    /// Register a local folder as a Source (indexed in place, never copied)
    Add {
        /// Path to the local folder to register
        path: PathBuf,
        /// Optional friendly name for this Source
        #[arg(long)]
        name: Option<String>,
    },
    /// List registered Sources
    List,
}

fn default_catalog_path() -> PathBuf {
    if let Ok(home) = std::env::var("HOME")
        && !home.is_empty()
    {
        return PathBuf::from(home)
            .join(".local")
            .join("share")
            .join("organize-everything")
            .join("catalog.sqlite");
    }
    PathBuf::from("catalog.sqlite")
}

fn run(cli: Cli) -> Result<(), Box<dyn std::error::Error>> {
    let catalog_path = cli.catalog.unwrap_or_else(default_catalog_path);
    let mut catalog = Catalog::open(&catalog_path)?;

    match cli.command {
        Commands::Source { command } => match command {
            SourceCommands::Add { path, name } => {
                let source = catalog.register_local_source(&path, name.as_deref())?;
                if cli.json {
                    println!("{}", serde_json::to_string_pretty(&source)?);
                } else {
                    println!(
                        "Registered source '{}' ({}) -> {}",
                        source.name, source.kind, source.root_locator
                    );
                    println!(
                        "Privacy boundary: Catalog and Interpreters run locally on this Mac; \
                         indexed data stays on-host unless you connect a non-private cloud Agent."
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
                        println!("{} [{}] {}", s.name, s.kind, s.root_locator);
                    }
                }
            }
        },
        Commands::Sync { source } => {
            let interpreters = InterpreterSuite::native();
            let reports = match source {
                Some(name) => vec![catalog.sync_source(&name, &interpreters)?],
                None => catalog.sync_all_sources(&interpreters)?,
            };
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&reports)?);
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
                    for err in &r.errors {
                        eprintln!("  error [{}]: {}", err.locator, err.message);
                    }
                }
            }
        }
        Commands::Search {
            query,
            source,
            limit,
            max_snippet_chars,
        } => {
            let mut q = SearchQuery::new(query)
                .with_limit(limit)
                .with_max_snippet_chars(max_snippet_chars);
            if let Some(src) = source {
                q = q.with_source(src);
            }
            let matches = catalog.search(&q)?;
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&matches)?);
            } else if matches.is_empty() {
                println!("No matches.");
            } else {
                for m in matches {
                    println!(
                        "[{:.2}] ({}:{}) {} — {}",
                        m.score, m.source_name, m.interpretation_kind, m.locator, m.snippet
                    );
                }
            }
        }
        Commands::Peek {
            locator,
            max_chars,
            offset,
        } => {
            let req = PeekRequest::new(locator)
                .with_max_chars(max_chars)
                .with_offset(offset);
            let result = catalog.peek(&req)?;
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&result)?);
            } else {
                println!(
                    "{} [source={}, kind={}, status={}, bytes={}]",
                    result.locator,
                    result.source_name,
                    result.media_kind,
                    result.status,
                    result.size_bytes
                );
                for ex in result.excerpts {
                    println!(
                        "--- {} ({}@{}) [offset={}, total_chars={}, truncated={}] ---",
                        ex.kind,
                        ex.interpreter_name,
                        ex.interpreter_version,
                        ex.offset,
                        ex.total_chars,
                        ex.truncated
                    );
                    println!("{}", ex.text);
                }
            }
        }
    }

    Ok(())
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}
