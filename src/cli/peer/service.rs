use super::super::service::Job;
use super::{Cli, CliResult, bind_addr};
use clap::{Args, Subcommand};
use everyindex::{
    launchd,
    peer::{PeerServer, service},
};
use serde_json::json;
use std::path::{Path, PathBuf};

#[derive(Debug, Subcommand)]
pub enum ServiceCommand {
    /// Write the service and start it unless --no-load is set
    Install {
        #[command(flatten)]
        config: Config,
        /// Create a new private bearer token beside the Catalog or at --token-file
        #[arg(long, conflicts_with = "no_auth")]
        generate_token: bool,
        /// Rotate an existing token
        #[arg(long, requires = "generate_token")]
        force: bool,
        #[arg(long)]
        no_load: bool,
    },
    /// Show installation and service manager state
    Status(Target),
    /// Remove the service, retaining the token and Catalog
    Uninstall {
        #[command(flatten)]
        target: Target,
        /// Remove only the file, without contacting the service manager
        #[arg(long)]
        no_load: bool,
    },
    /// Preview the configuration without writing files
    Print(Config),
}

#[derive(Debug, Default, Args)]
pub struct Config {
    #[command(flatten)]
    target: Target,
    #[arg(long)]
    name: Option<String>,
    /// Address, optionally including a port (default: tailscale ip -4 at startup)
    #[arg(long)]
    bind: Option<String>,
    #[arg(long)]
    port: Option<u16>,
    /// Defaults to peer.token beside the Catalog
    #[arg(long, conflicts_with = "no_auth")]
    token_file: Option<PathBuf>,
    /// Only valid with an explicit loopback bind
    #[arg(long)]
    no_auth: bool,
    #[arg(long)]
    allow_non_tailnet: bool,
}

#[derive(Debug, Default, Args)]
pub struct Target {
    #[arg(long, conflicts_with_all = ["unit","unit_path"])]
    label: Option<String>,
    #[arg(long, conflicts_with_all = ["unit","unit_path"])]
    plist_path: Option<PathBuf>,
    #[arg(long)]
    unit: Option<String>,
    #[arg(long)]
    unit_path: Option<PathBuf>,
}

fn path_arg(path: &Path) -> CliResult<String> {
    Ok(path
        .to_str()
        .ok_or("service paths must be UTF-8")?
        .to_owned())
}

impl Config {
    fn arguments(&self, cli: &Cli, catalog: &Path) -> CliResult<(Vec<String>, Option<PathBuf>)> {
        let mut args = vec![path_arg(&std::env::current_exe()?)?];
        cli.append_config_args(&mut args);
        args.extend([
            "--catalog".into(),
            path_arg(catalog)?,
            "peer".into(),
            "serve".into(),
        ]);
        let mut loopback = false;
        if let Some(raw) = &self.bind {
            let addr = bind_addr(Some(raw), self.port, self.allow_non_tailnet)?;
            PeerServer::validate_bind(addr, self.allow_non_tailnet)?;
            loopback = addr.ip().is_loopback();
            args.extend(["--bind".into(), addr.to_string()]);
        } else if let Some(port) = self.port {
            args.extend(["--port".into(), port.to_string()]);
        }
        if self.allow_non_tailnet {
            args.push("--allow-non-tailnet".into());
        }
        if let Some(name) = &self.name {
            args.extend(["--name".into(), name.clone()]);
        }
        let token = if self.no_auth {
            if !loopback {
                return Err("--no-auth requires an explicit loopback bind".into());
            }
            args.push("--no-auth".into());
            None
        } else {
            let path = match &self.token_file {
                Some(path) => std::path::absolute(path)?,
                None => catalog.with_file_name("peer.token"),
            };
            args.extend(["--token-file".into(), path_arg(&path)?]);
            Some(path)
        };
        if args.iter().any(|arg| arg.contains(char::is_control)) {
            return Err("control characters are not allowed in service arguments".into());
        }
        Ok((args, token))
    }
}

struct Destination<'a> {
    linux: bool,
    label: &'a str,
    path: PathBuf,
}

impl Target {
    fn resolve(&self) -> CliResult<Destination<'_>> {
        let linux = self.unit.is_some()
            || self.unit_path.is_some()
            || (cfg!(target_os = "linux") && self.label.is_none() && self.plist_path.is_none());
        let (label, path) = if linux {
            let unit = self
                .unit
                .as_deref()
                .or_else(|| self.unit_path.as_ref()?.file_name()?.to_str())
                .unwrap_or(service::UNIT);
            let stem = unit
                .strip_suffix(".service")
                .ok_or("--unit must end in .service")?;
            if stem.starts_with('-') || launchd::validate_launchd_label(stem).is_err() {
                return Err("invalid systemd unit name".into());
            }
            let path = match &self.unit_path {
                Some(p) if p.file_name() == Some(unit.as_ref()) => p.clone(),
                Some(_) => return Err("--unit must match the filename in --unit-path".into()),
                None => service::unit_path(unit)?,
            };
            (unit, path)
        } else {
            let label = self.label.as_deref().unwrap_or(service::LABEL);
            launchd::validate_launchd_label(label)?;
            (
                label,
                self.plist_path
                    .clone()
                    .unwrap_or_else(|| launchd::default_plist_path(label)),
            )
        };
        let path = std::path::absolute(path)?;
        Ok(Destination { linux, label, path })
    }
}

fn status(cli: &Cli, linux: bool, label: &str, path: &Path) {
    let (state, active) = if linux {
        ("active", service::unit_active(label).ok())
    } else {
        let status = launchd::launchd_status(path, label);
        let known = status.loaded || status.launchctl_detail.is_none();
        ("loaded", known.then_some(status.loaded))
    };
    let installed = path.is_file();
    if cli.json {
        let mut report = json!({"name":label, "path":path, "installed":installed, (state):active});
        if active.is_none() {
            report["detail"] = "service manager unavailable".into();
        }
        println!("{report}");
    } else {
        let value = active
            .map(|v| v.to_string())
            .unwrap_or_else(|| "unknown (service manager unavailable)".into());
        println!(
            "{label} installed={installed} {state}={value} ({})",
            path.display()
        );
    }
}

impl Config {
    fn prepare(&self, cli: &Cli, target: &Destination<'_>) -> CliResult<(Job, Option<PathBuf>)> {
        let catalog = std::path::absolute(cli.catalog_path())?;
        let (args, token) = self.arguments(cli, &catalog)?;
        if target.path == catalog
            || token
                .as_ref()
                .is_some_and(|file| file == &catalog || file == &target.path)
        {
            return Err("Catalog, service and token files must have distinct paths".into());
        }
        let job = if target.linux {
            Job::Systemd {
                unit: target.label.to_owned(),
                content: service::render_unit(&args),
            }
        } else {
            Job::Launchd(Box::new(service::launch_agent(
                target.label,
                &catalog,
                args,
            )))
        };
        Ok((job, token))
    }
}

pub(in crate::cli) fn default_job(cli: &Cli) -> CliResult<(PathBuf, Job, PathBuf)> {
    let config = Config::default();
    let target = config.target.resolve()?;
    let (job, token) = config.prepare(cli, &target)?;
    Ok((target.path, job, token.ok_or("Missing peer token path")?))
}

pub fn run(cli: &Cli, cmd: &ServiceCommand) -> CliResult {
    let target = match cmd {
        ServiceCommand::Install { config, .. } | ServiceCommand::Print(config) => &config.target,
        ServiceCommand::Status(target) | ServiceCommand::Uninstall { target, .. } => target,
    };
    let destination = target.resolve()?;
    let Destination {
        linux,
        label,
        ref path,
    } = destination;
    let mut token = None;
    let action = match cmd {
        ServiceCommand::Status(_) => {
            status(cli, linux, label, path);
            return Ok(());
        }
        ServiceCommand::Uninstall { no_load, .. } => {
            if linux {
                service::uninstall_unit(label, path, !no_load)?;
            } else {
                if !no_load {
                    launchd::launchd_unload(label)?;
                }
                launchd::remove_launchd_plist(path)?;
            }
            "uninstalled"
        }
        ServiceCommand::Install { config, .. } | ServiceCommand::Print(config) => {
            let (job, file) = config.prepare(cli, &destination)?;
            token = file;
            let ServiceCommand::Install {
                generate_token,
                force,
                no_load,
                ..
            } = cmd
            else {
                let content = job.render();
                if cli.json {
                    println!("{}", json!({"path":path,"content":content}));
                } else {
                    print!("{content}");
                }
                return Ok(());
            };
            if let Some(file) = &token {
                if *generate_token {
                    service::generate_token(file, *force)?;
                } else {
                    service::validate_token_file(file)?;
                }
            }
            job.install(path, !no_load)?;
            "installed"
        }
    };
    if cli.json {
        println!(
            "{}",
            json!({"action":action,"path":path,"token_file":token})
        );
    } else {
        println!("{action} {}", path.display());
        if let Some(file) = token {
            println!("Token file: {} (keep private, mode 0600)", file.display());
        }
    }
    Ok(())
}
