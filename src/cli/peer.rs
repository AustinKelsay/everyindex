use super::{Cli, CliResult};
use clap::Subcommand;
use everyindex::peer::{PeerServer, Registry, is_tailnet_or_loopback};
use std::{
    net::{Ipv4Addr, SocketAddr, ToSocketAddrs},
    path::PathBuf,
    sync::atomic::{AtomicBool, Ordering},
};

#[derive(Debug, Subcommand)]
pub enum PeerCommands {
    /// Serve this Catalog read-only (default: tailscale ip -4, port 7742)
    Serve {
        #[arg(long)]
        bind: Option<String>,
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
        PeerCommands::Serve {
            bind,
            name,
            token,
            token_file,
            no_auth,
            allow_non_tailnet,
        } => {
            let addr = bind_addr(bind.as_deref(), *allow_non_tailnet)?;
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

static STOP: AtomicBool = AtomicBool::new(false);
#[cfg(unix)]
extern "C" fn stop(_: libc::c_int) {
    STOP.store(true, Ordering::Relaxed);
}

fn bind_addr(raw: Option<&str>, allow: bool) -> CliResult<SocketAddr> {
    let Some(raw) = raw else {
        let ip = std::process::Command::new("tailscale")
            .args(["ip", "-4"])
            .output()
            .ok()
            .filter(|o| o.status.success())
            .and_then(|o| String::from_utf8(o.stdout).ok())
            .and_then(|s| s.lines().next()?.trim().parse::<Ipv4Addr>().ok())
            .filter(|ip| !ip.is_loopback() && is_tailnet_or_loopback(&ip.to_string()))
            .ok_or("cannot detect Tailscale IPv4; connect Tailscale or pass --bind <ip>:7742")?;
        return Ok(SocketAddr::from((ip, 7742)));
    };
    if let Ok(addr) = raw.parse::<SocketAddr>() {
        return Ok(addr);
    }
    let (host, port) = raw.rsplit_once(':').ok_or("expected --bind <ip>:7742")?;
    if !allow && !is_tailnet_or_loopback(host) {
        return Err(
            "expected a Tailnet or loopback host (override with --allow-non-tailnet)".into(),
        );
    }
    (host, port.parse::<u16>()?)
        .to_socket_addrs()?
        .next()
        .ok_or_else(|| "cannot resolve bind address".into())
}
