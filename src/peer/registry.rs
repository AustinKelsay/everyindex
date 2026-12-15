use super::{check_token, is_tailnet_or_loopback, valid_name};
use serde::{Deserialize, Serialize};
use std::{
    fs, io,
    path::{Path, PathBuf},
};
use url::{Host, Url};

#[derive(Serialize, Deserialize, PartialEq)]
pub(super) struct Peer {
    pub name: String,
    pub url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token_env: Option<String>,
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub allow_non_tailnet: bool,
}

/// Safe for both CLI output formats. Credentials never leave the private registry type.
#[derive(Serialize)]
pub struct PeerInfo {
    pub name: String,
    pub url: String,
    pub enabled: bool,
    pub token_env: Option<String>,
    pub token_stored: bool,
}

impl Peer {
    pub(super) fn info(&self) -> PeerInfo {
        PeerInfo {
            name: self.name.clone(),
            url: self.url.clone(),
            enabled: self.enabled,
            token_env: self.token_env.clone(),
            token_stored: self.token.is_some(),
        }
    }

    fn validate(&mut self) -> io::Result<()> {
        if !valid_name(&self.name) {
            return Err(io::Error::other(
                "peer name must match [a-z0-9][a-z0-9_-]{0,62} and cannot be local",
            ));
        }
        let url = Url::parse(&self.url).map_err(|_| io::Error::other("invalid peer URL"))?;
        if !matches!(url.scheme(), "http" | "https")
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
            || url.path() != "/"
            || url.host().is_none()
        {
            return Err(io::Error::other(
                "expected an HTTP(S) origin without credentials, path, query or fragment",
            ));
        }
        let safe = match url.host() {
            Some(Host::Domain(host)) => is_tailnet_or_loopback(host),
            Some(Host::Ipv4(ip)) => super::safe_ip(ip.into()),
            Some(Host::Ipv6(ip)) => super::safe_ip(ip.into()),
            None => false,
        };
        if !safe && !self.allow_non_tailnet {
            return Err(io::Error::other(
                "peer must use Tailnet or loopback (override with --allow-non-tailnet)",
            ));
        }
        self.url = url.origin().ascii_serialization();
        if let Some(token) = &self.token {
            check_token(token).map_err(io::Error::other)?;
        }
        if let Some(key) = &self.token_env
            && (self.token.is_some()
                || key.is_empty()
                || !key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
        {
            return Err(io::Error::other(
                "invalid peer token environment configuration",
            ));
        }
        Ok(())
    }
}

pub struct Registry(PathBuf);

impl Registry {
    pub fn beside(catalog: &Path) -> Self {
        Self(catalog.with_file_name("peers.json"))
    }

    pub(super) fn load(&self) -> io::Result<Vec<Peer>> {
        let data = match fs::read(&self.0) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            other => other?,
        };
        let mut peers: Vec<Peer> =
            serde_json::from_slice(&data).map_err(|_| io::Error::other("invalid peers.json"))?;
        for peer in &mut peers {
            peer.validate()?;
        }
        Ok(peers)
    }

    pub fn list(&self) -> io::Result<Vec<PeerInfo>> {
        Ok(self.load()?.iter().map(Peer::info).collect())
    }

    /// Snapshot registrations without acquiring a write lock or creating files.
    pub fn plan(self) -> io::Result<RegistrationPlan> {
        Ok(RegistrationPlan {
            existing: self.load()?,
            registry: self,
            additions: Vec::new(),
        })
    }

    pub fn add(
        &self,
        name: &str,
        url: &str,
        token: Option<String>,
        token_env: Option<String>,
        allow_non_tailnet: bool,
    ) -> io::Result<()> {
        let mut peer = Peer {
            name: name.into(),
            url: url.into(),
            token,
            token_env,
            enabled: true,
            allow_non_tailnet,
        };
        peer.validate()?;
        self.update(|peers| {
            if peers.iter().any(|p| p.name == name) {
                return Err(io::Error::other("peer already registered; remove it first"));
            }
            peers.push(peer);
            Ok(())
        })
    }

    pub fn remove(&self, name: &str) -> io::Result<()> {
        self.update(|peers| {
            let i = peers
                .iter()
                .position(|p| p.name == name)
                .ok_or_else(|| io::Error::other("unknown peer"))?;
            peers.remove(i);
            Ok(())
        })
    }

    fn update(&self, edit: impl FnOnce(&mut Vec<Peer>) -> io::Result<()>) -> io::Result<()> {
        let dir = self
            .0
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        fs::create_dir_all(dir)?;
        let lock = fs::File::options()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(dir.join("peers.json.lock"))?;
        lock.lock()?;
        let mut peers = self.load()?;
        edit(&mut peers)?;
        let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            tmp.as_file()
                .set_permissions(fs::Permissions::from_mode(0o600))?;
        }
        serde_json::to_writer_pretty(&mut tmp, &peers)?;
        tmp.as_file().sync_all()?;
        tmp.persist(&self.0)?;
        Ok(())
    }
}

/// Stage environment-only additions. The snapshot and any stored tokens stay private.
pub struct RegistrationPlan {
    registry: Registry,
    existing: Vec<Peer>,
    additions: Vec<Peer>,
}

impl RegistrationPlan {
    pub fn existing(&self) -> Vec<PeerInfo> {
        self.existing.iter().map(Peer::info).collect()
    }

    pub fn add(
        &mut self,
        name: String,
        url: String,
        token_env: String,
        candidates: &[super::discover::Candidate],
    ) -> io::Result<()> {
        // A generated peer.token can look like an environment variable identifier.
        if token_env.starts_with(|c: char| c.is_ascii_digit())
            || (token_env.len() == 64 && token_env.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            return Err(io::Error::other(
                "Enter the environment variable name only, never the token.",
            ));
        }
        let mut peer = Peer {
            name,
            url,
            token_env: Some(token_env),
            token: None,
            enabled: true,
            allow_non_tailnet: false,
        };
        peer.validate()?;
        let machine = candidates.iter().find(|row| row.matches_url(&peer.url));
        for other in self.existing.iter().chain(&self.additions) {
            if other.url == peer.url || machine.is_some_and(|row| row.matches_url(&other.url)) {
                return Err(io::Error::other(format!(
                    "Already included as {}. Keeping this peer.",
                    other.name
                )));
            }
            if other.name == peer.name {
                return Err(io::Error::other(
                    "Name conflict. Choose a different peer name.",
                ));
            }
        }
        self.additions.push(peer);
        Ok(())
    }

    pub fn is_empty(&self) -> bool {
        self.additions.is_empty()
    }

    pub fn preview(&self) -> io::Result<String> {
        Ok(serde_json::to_string_pretty(&self.additions)?)
    }

    /// All additions share one locked comparison and one atomic replacement.
    pub fn apply(self) -> io::Result<()> {
        if self.is_empty() {
            return Ok(());
        }
        self.registry.update(|peers| {
            if *peers != self.existing {
                return Err(io::Error::other(
                    "Registered peers changed during setup. Review them again.",
                ));
            }
            peers.extend(self.additions);
            Ok(())
        })
    }
}
