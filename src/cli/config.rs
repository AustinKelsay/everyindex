//! `eidx config` — inspect and manage the local owner-only configuration file (ADR 0035).

use super::{Cli, CliResult, ConfigCommands};
use everyindex::config::{ConfigFile, ConfigKey, default_config_path, supported_keys};
use std::path::PathBuf;

fn resolve_target_path(cli: &Cli) -> CliResult<PathBuf> {
    if let Some(ref explicit) = cli.config_target_path {
        return Ok(explicit.clone());
    }
    default_config_path().ok_or_else(|| {
        "cannot determine default config path (HOME is not set); pass --config <PATH>".into()
    })
}

fn require_config_enabled(cli: &Cli) -> CliResult {
    if cli.config_explicit_disabled {
        return Err(
            "config file is disabled by --no-config / EIDX_NO_CONFIG; remove it or pass --config <PATH>"
                .into(),
        );
    }
    Ok(())
}

fn parse_key_or_err(raw: &str) -> CliResult<ConfigKey> {
    ConfigKey::parse_key(raw).ok_or_else(|| {
        format!("unknown config key '{raw}' (run `eidx config keys` to list supported keys)").into()
    })
}

pub(crate) fn run(cli: &Cli, command: &ConfigCommands) -> CliResult {
    match command {
        ConfigCommands::Path => {
            let path = resolve_target_path(cli)?;
            let exists = path.exists();
            if cli.json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "path": path,
                        "exists": exists,
                        "disabled": cli.config_explicit_disabled,
                    }))?
                );
            } else {
                println!("{}", path.display());
            }
            Ok(())
        }
        ConfigCommands::Keys => {
            let keys = supported_keys();
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&keys)?);
            } else {
                for info in keys {
                    println!("{:<18} {}", info.key, info.value_type);
                }
            }
            Ok(())
        }
        ConfigCommands::Show => {
            require_config_enabled(cli)?;
            let path = resolve_target_path(cli)?;
            let loaded = ConfigFile::load_optional(&path)?;
            let exists = loaded.is_some();
            let cfg = loaded.unwrap_or_default();
            if cli.json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "path": path,
                        "exists": exists,
                        "values": cfg.to_json_map(),
                    }))?
                );
            } else if cfg.is_empty() {
                println!("# No settings configured ({})", path.display());
            } else {
                print!("{}", cfg.to_toml());
            }
            Ok(())
        }
        ConfigCommands::Get { key } => {
            require_config_enabled(cli)?;
            let parsed_key = parse_key_or_err(key)?;
            let path = resolve_target_path(cli)?;
            let cfg = ConfigFile::load_optional(&path)?.unwrap_or_default();
            let Some(value) = cfg.get(parsed_key) else {
                return Err(format!("config key '{parsed_key}' is not set").into());
            };
            if cli.json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "key": parsed_key.as_str(),
                        "value": value.to_json_value(),
                    }))?
                );
            } else {
                println!("{}", value.to_plain_string());
            }
            Ok(())
        }
        ConfigCommands::Set { key, value } => {
            require_config_enabled(cli)?;
            let parsed_key = parse_key_or_err(key)?;
            let path = resolve_target_path(cli)?;
            let stored = ConfigFile::update_at_path(&path, true, |cfg| {
                cfg.set_from_cli_str(parsed_key, value)
            })?;
            if cli.json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "path": path,
                        "key": parsed_key.as_str(),
                        "value": stored.to_json_value(),
                    }))?
                );
            } else {
                println!("Set {} = {}", parsed_key, stored.to_plain_string());
            }
            Ok(())
        }
        ConfigCommands::Unset { key } => {
            require_config_enabled(cli)?;
            let parsed_key = parse_key_or_err(key)?;
            let path = resolve_target_path(cli)?;
            let removed =
                ConfigFile::update_at_path(&path, false, |cfg| Ok(cfg.unset(parsed_key)))?;
            if cli.json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "path": path,
                        "key": parsed_key.as_str(),
                        "removed": removed,
                    }))?
                );
            } else if removed {
                println!("Unset {parsed_key}");
            } else {
                println!("{parsed_key} was not set");
            }
            Ok(())
        }
    }
}
