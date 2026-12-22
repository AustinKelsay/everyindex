use super::{Cli, CliResult, source};
use clap::Args;
use everyindex::{
    catalog::Catalog,
    connector::{ExecutorPlan, ExecutorPreview, ExecutorSetup, discover_executor},
};
use serde_json::{Map, Value, json};
use std::io::{self, IsTerminal, Write};

#[derive(Debug, Args)]
pub struct Setup {
    /// Installed app slug (choose from a list in a terminal)
    app: Option<String>,
    /// Source and mapping name (defaults to the app slug)
    #[arg(long)]
    name: Option<String>,
    /// Suggest only this confirmed read tool
    #[arg(long, conflicts_with_all=["table","tables"])]
    tool: Option<String>,
    /// Read one response from the selected tool to infer its output structure
    #[arg(long, requires = "tool")]
    sample: bool,
    /// Read supported document contents using this confirmed query
    #[arg(long, requires = "tool")]
    document_tool: Option<String>,
    /// Supply a fixed query argument, repeatable
    #[arg(long, value_name="KEY=VALUE", conflicts_with_all=["table","tables"])]
    input: Vec<String>,
    /// Inspect the app database schema with app management permissions
    #[arg(long, conflicts_with = "table")]
    tables: bool,
    /// Suggest only this app table
    #[arg(long)]
    table: Option<String>,
    /// Match a table column exactly, repeatable
    #[arg(long, value_name = "COLUMN=VALUE")]
    filter: Vec<String>,
    /// Approve a specific preview, register it and run its first Sync
    #[arg(long, value_name = "DIGEST")]
    approve: Option<String>,
}

fn values(args: &[String], query: bool) -> CliResult<Map<String, Value>> {
    let mut map = Map::new();
    for arg in args {
        let (key, raw) = arg.split_once('=').ok_or("expected KEY=VALUE")?;
        let value = serde_json::from_str(raw).unwrap_or_else(|_| Value::String(raw.into()));
        if key.is_empty()
            || (!query && !(value.is_number() || value.is_string() || value.is_null()))
            || map.insert(key.into(), value).is_some()
        {
            return Err("expected distinct keys and string, number or null values".into());
        }
    }
    Ok(map)
}

fn prompt(label: &str) -> CliResult<String> {
    eprint!("{label} ");
    io::stderr().flush()?;
    let mut line = String::new();
    io::stdin().read_line(&mut line)?;
    Ok(line.trim().to_owned())
}

fn confirm(label: &str) -> CliResult<bool> {
    Ok(matches!(
        prompt(label)?.to_ascii_lowercase().as_str(),
        "y" | "yes"
    ))
}

fn number(label: &str, len: usize) -> CliResult<Option<usize>> {
    let value = prompt(label)?;
    if value.is_empty() {
        return Ok(None);
    }
    Ok(Some(
        value
            .parse::<usize>()?
            .checked_sub(1)
            .filter(|i| *i < len)
            .ok_or("invalid choice")?,
    ))
}

fn menu(mut options: Vec<String>, label: &str) -> CliResult<Option<String>> {
    options.sort();
    if options.is_empty() {
        return Err("No installed Executor apps found.".into());
    }
    for (i, name) in options.iter().enumerate() {
        println!("{}. {name}", i + 1);
    }
    Ok(number(label, options.len())?.map(|i| options.swap_remove(i)))
}

fn choose<'a>(
    interactive: bool,
    args: &Setup,
    plans: &'a [ExecutorPlan],
) -> CliResult<Option<&'a ExecutorPlan>> {
    if let Some(digest) = &args.approve {
        return plans
            .iter()
            .find(|p| p.approval() == digest)
            .map(Some)
            .ok_or_else(|| {
                "Approval does not match this app and selection. Preview again.".into()
            });
    }
    if !interactive {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({"choices":plans}))?
        );
        return Ok(None);
    }
    for (i, p) in plans.iter().enumerate() {
        let m = p.mapping();
        let target = match m["table"].as_str() {
            Some(table) => table.to_owned(),
            None => format!(
                "{} {}",
                m["tool"].as_str().unwrap_or_default(),
                m["items"].as_str().unwrap_or_default()
            ),
        };
        let fields = m["fields"]
            .as_array()
            .expect("mapping fields")
            .iter()
            .filter_map(Value::as_str)
            .map(|f| f.trim_start_matches('/'))
            .collect::<Vec<_>>()
            .join(", ");
        println!("{}. {} · {} · ID {}", i + 1, target.trim(), fields, m["id"]);
    }
    let index = if plans.len() == 1 {
        0
    } else {
        let Some(i) = number(
            "Which number should be indexed? [Enter to cancel]",
            plans.len(),
        )?
        else {
            return Ok(None);
        };
        i
    };
    let plan = &plans[index];
    let m = plan.mapping();
    if let Some(tool) = m.get("document_tool") {
        println!("Read supported document contents using {tool}. Other items use names only.");
    }
    if m.get("tool").is_some() {
        if let Some(input) = m.get("input") {
            println!("Use query inputs {input}");
        }
        if let Some(cursor) = m.get("cursor") {
            println!("Follow {} using {}", cursor["next"], cursor["param"]);
        } else {
            println!("One response per sync. No pagination detected.");
        }
        if let Some(total) = m.get("total") {
            println!("Check completeness against {total}");
        } else {
            println!("Missing items will stay searchable because no total was detected.");
        }
    } else if let Some(filter) = m.get("filter") {
        println!("Only rows matching {filter}");
    } else {
        println!(
            "All rows in the selected table will be indexed, possibly across multiple accounts."
        );
    }
    let answer = confirm(&format!(
        "Save the mapping and sync '{}' now? [y/N]",
        plan.name()
    ))?;
    Ok(answer.then_some(plan))
}

pub(super) fn run(cli: &Cli, args: &Setup) -> CliResult {
    let interactive = !cli.json
        && args.approve.is_none()
        && io::stdin().is_terminal()
        && io::stdout().is_terminal();
    let app = match &args.app {
        Some(app) => app.clone(),
        None if interactive => {
            let apps = serde_json::from_value(discover_executor(None, false)?)?;
            let Some(app) = menu(apps, "Choose an app by number [Enter to cancel]")? else {
                return Ok(());
            };
            app
        }
        None => {
            return Err(
                "Supply APP from eidx executor discover when running without prompts.".into(),
            );
        }
    };
    let mut setup = ExecutorSetup {
        app,
        name: args.name.clone(),
        tool: args.tool.clone(),
        sample: args.sample,
        document_tool: args.document_tool.clone(),
        input: values(&args.input, true)?,
        tables: args.tables,
        table: args.table.clone(),
        filter: values(&args.filter, false)?,
    };
    let plans = loop {
        match setup.preview(args.approve.as_deref()) {
            Ok(ExecutorPreview::Choices(plans)) => break plans,
            Ok(ExecutorPreview::Sample { tools, hints }) => {
                let extra = if hints.is_empty() {
                    String::new()
                } else {
                    format!(" Other tools: {}.", hints.join(". "))
                };
                if !interactive {
                    return Err(format!(
                        "No collection schema. To inspect one response, add --tool TOOL --sample. Available tools include {}.{}",
                        tools.join(", "),
                        extra
                    )
                    .into());
                }
                if !hints.is_empty() {
                    eprintln!("Tools that require --input: {}", hints.join(". "));
                }
                let operation = if tools.len() == 1 {
                    tools[0].clone()
                } else {
                    let Some(op) = menu(tools, "Choose a read tool by number [Enter to cancel]")?
                    else {
                        return Ok(());
                    };
                    op
                };
                if !confirm(&format!(
                    "Read one response from {}.{operation} to infer fields locally? [y/N]",
                    setup.app
                ))? {
                    return Ok(());
                }
                setup.tool = Some(operation);
                setup.sample = true;
            }
            Err(e)
                if interactive
                    && !setup.tables
                    && setup.table.is_none()
                    && setup.tool.is_none()
                    && setup.filter.is_empty()
                    && setup.input.is_empty() =>
            {
                eprintln!("{e}");
                if !confirm(
                    "Inspect table and column names using app management permissions? [y/N]",
                )? {
                    return Ok(());
                }
                setup.tables = true;
            }
            Err(e) => return Err(e.into()),
        }
    };
    let Some(plan) = choose(interactive, args, &plans)? else {
        return Ok(());
    };
    let mut catalog = Catalog::open(cli.catalog_path())?;
    let registered = catalog.register_executor_plan(plan)?;
    source::run_sync(cli, &mut catalog, Some(&registered.name), None, false)
}
