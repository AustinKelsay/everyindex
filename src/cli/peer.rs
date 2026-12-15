pub(super) mod service;
use super::{Cli, CliResult};
use clap::Subcommand;
use everyindex::peer::discover::{Candidate, token_variable};
use everyindex::peer::{PeerServer, Registry, is_tailnet_or_loopback};
use std::{
    net::{IpAddr, SocketAddr, ToSocketAddrs},
    path::PathBuf,
    sync::atomic::{AtomicBool, Ordering},
};

#[derive(Debug, Subcommand)]
pub enum PeerCommands {
    /// List Tailnet machines from local Tailscale status (no probes by default)
    Discover {
        #[arg(long)]
        online_only: bool,
        /// Probe online machines with GET /v1/health
        #[arg(long)]
        check: bool,
        #[arg(long, default_value_t = 7742, value_parser = clap::value_parser!(u16).range(1..))]
        port: u16,
    },
    /// Run a persistent read-only peer at login (launchd or systemd --user)
    Service {
        #[command(subcommand)]
        command: service::ServiceCommand,
    },
    /// Serve this Catalog read-only (default: tailscale ip -4, port 7742)
    Serve {
        #[arg(long)]
        bind: Option<String>,
        /// Port when omitted from --bind (default 7742)
        #[arg(long)]
        port: Option<u16>,
        #[arg(long)]
        name: Option<String>,
        #[arg(long, conflicts_with_all=["token_file","no_auth"])]
        token: Option<String>,
        #[arg(long, conflicts_with = "no_auth")]
        token_file: Option<PathBuf>,
        /// Explicitly accept unauthenticated requests
        #[arg(long)]
        no_auth: bool,
        #[arg(long)]
        allow_non_tailnet: bool,
    },
    /// Include a machine's Catalog in searches
    Add {
        name: String,
        url: String,
        /// Store a bearer token in peers.json (prefer --token-env)
        #[arg(long, conflicts_with = "token_env")]
        token: Option<String>,
        /// Read the bearer token from this variable on every request
        #[arg(long)]
        token_env: Option<String>,
        #[arg(long)]
        allow_non_tailnet: bool,
    },
    /// Probe enabled peers in parallel
    Status,
    /// Show registered peers without credentials
    List,
    /// Forget a registered machine
    Remove { name: String },
}

pub fn run(cli: &Cli, cmd: &PeerCommands) -> CliResult {
    let registry = Registry::beside(&cli.catalog_path());
    match cmd {
        PeerCommands::Discover {
            online_only,
            port,
            check,
        } => {
            let mut peers = registry.discover(*port, *check)?;
            peers.retain(|p| !online_only || p.online);
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&peers)?);
                return Ok(());
            }
            print_candidates(&peers, *check);
        }
        PeerCommands::Service { command } => return service::run(cli, command),
        PeerCommands::Serve {
            bind,
            port,
            name,
            token,
            token_file,
            no_auth,
            allow_non_tailnet,
        } => {
            let addr = bind_addr(bind.as_deref(), *port, *allow_non_tailnet)?;
            let token = match (token, token_file) {
                (Some(t), _) => Some(t.clone()),
                (_, Some(path)) => Some(std::fs::read_to_string(path)?.trim().to_owned()),
                _ if *no_auth => None,
                _ => std::env::var("EIDX_PEER_TOKEN").ok(),
            };
            let name = name
                .clone()
                .or_else(|| std::env::var("HOSTNAME").ok())
                .unwrap_or_else(|| "everyindex".into());
            let server = PeerServer::start(
                cli.catalog_path(),
                addr,
                name,
                token,
                *no_auth,
                *allow_non_tailnet,
            )?;
            #[cfg(unix)]
            // SAFETY: this single-process CLI handler only stores a lock-free atomic flag.
            unsafe {
                if libc::signal(libc::SIGINT, stop as *const () as libc::sighandler_t)
                    == libc::SIG_ERR
                {
                    return Err(std::io::Error::last_os_error().into());
                }
            }
            eprintln!(
                "Serving read-only on {} (Ctrl-C to stop)",
                server.local_addr()
            );
            while !STOP.load(Ordering::Relaxed) {
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            server.shutdown();
        }
        PeerCommands::Add {
            name,
            url,
            token,
            token_env,
            allow_non_tailnet,
        } => registry.add(
            name,
            url,
            token.clone(),
            token_env.clone(),
            *allow_non_tailnet,
        )?,
        PeerCommands::Remove { name } => registry.remove(name)?,
        PeerCommands::Status => {
            let probes = registry.status()?;
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&probes)?);
            } else {
                println!("NAME\tSTATUS\tSOURCES\tACTIVE ITEMS");
                for p in probes {
                    if let Some(status) = p.status {
                        println!(
                            "{}\tok\t{}\t{}",
                            p.name, status.sources, status.active_items
                        );
                    } else {
                        println!("{}\t{}", p.name, p.error.unwrap_or("unreachable"));
                    }
                }
            }
        }
        PeerCommands::List => {
            let peers = registry.list()?;
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&peers)?);
            } else {
                println!("NAME\tENABLED\tURL\tTOKEN");
                for p in peers {
                    let auth = if p.token_stored {
                        "stored"
                    } else {
                        p.token_env
                            .as_deref()
                            .unwrap_or("EIDX_PEER_TOKEN (optional)")
                    };
                    println!("{}\t{}\t{}\t{}", p.name, p.enabled, p.url, auth);
                }
            }
        }
    }
    Ok(())
}

fn print_candidates(peers: &[Candidate], check: bool) {
    let mut table =
        vec![["HOST", "OS", "TAILSCALE", "REGISTERED", "URL", "EVERYINDEX"].map(String::from)];
    for p in peers {
        let mut registration = p.registered_as.as_deref().unwrap_or("-").to_owned();
        if p.enabled == Some(false) {
            registration.push_str(" (disabled)");
        }
        let health = match &p.check {
            Some(h) if h.everyindex_ready => format!(
                "ready {} (read-only)",
                h.version.as_deref().unwrap_or_default().escape_debug()
            ),
            Some(h) => h.error.unwrap_or("not ready").into(),
            None => "-".into(),
        };
        table.push([
            p.host_name.escape_debug().to_string(),
            p.os.escape_debug().to_string(),
            if p.online { "online" } else { "offline" }.into(),
            registration,
            p.url.clone(),
            health,
        ]);
    }
    let widths = table[0].each_ref().map(|s| s.len());
    let widths = table.iter().fold(widths, |w, row| {
        std::array::from_fn(|i| w[i].max(row[i].chars().count()))
    });
    let last = if check { 5 } else { 4 };
    for row in table {
        for (cell, width) in row.iter().zip(widths).take(last) {
            print!("{cell:<width$}  ");
        }
        println!("{}", row[last]);
    }
    let mut new = peers
        .iter()
        .filter(|p| p.online && p.registered_as.is_none())
        .peekable();
    if new.peek().is_some() {
        println!("\nTo register a trusted machine, use its token environment variable name.");
    }
    for p in new {
        let name = &p.suggested_name;
        // Shells such as zsh treat unquoted IPv6 brackets as a glob.
        let quote = if p.url.contains('[') { "'" } else { "" };
        println!(
            "eidx peer add {name} {quote}{}{quote} --token-env {}",
            p.url,
            token_variable(name)
        );
    }
}

static STOP: AtomicBool = AtomicBool::new(false);
#[cfg(unix)]
extern "C" fn stop(_: libc::c_int) {
    STOP.store(true, Ordering::Relaxed);
}

fn bind_addr(raw: Option<&str>, port: Option<u16>, allow: bool) -> CliResult<SocketAddr> {
    let default_port = port.unwrap_or(7742);
    let Some(raw) = raw else {
        let ip = everyindex::peer::service::tailscale_ipv4()
            .ok()
            .flatten()
            .ok_or("cannot detect Tailscale IPv4; connect Tailscale or pass --bind <ip>:7742")?;
        return Ok(SocketAddr::from((ip, default_port)));
    };
    if let Ok(ip) = raw.parse::<IpAddr>() {
        return Ok(SocketAddr::new(ip, default_port));
    }
    if port.is_some() && raw.contains(':') {
        return Err("specify the port once, in --bind or --port".into());
    }
    if let Ok(addr) = raw.parse::<SocketAddr>() {
        return Ok(addr);
    }
    let (host, port) = match raw.rsplit_once(':') {
        Some((host, port)) => (host, port.parse::<u16>()?),
        None => (raw, default_port),
    };
    if !allow && !is_tailnet_or_loopback(host) {
        return Err(
            "expected a Tailnet or loopback host (override with --allow-non-tailnet)".into(),
        );
    }
    (host, port)
        .to_socket_addrs()?
        .next()
        .ok_or_else(|| "cannot resolve bind address".into())
}
