use super::{Adapter, Cli, CliResult, MANAGER};
use crate::cli::{peer, service::Job};
use everyindex::peer::service;
use std::{
    fs, io,
    path::{Path, PathBuf},
};

pub(super) struct PlannedJob {
    path: PathBuf,
    job: Job,
    previous: Option<Vec<u8>>,
    token: Option<(PathBuf, bool)>,
}

fn contents(path: &Path) -> io::Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

impl PlannedJob {
    pub fn peer(cli: &Cli) -> CliResult<Self> {
        let (path, job, token) = peer::service::default_job(cli)?;
        let create = !token.try_exists()?;
        if !create {
            service::validate_token_file(&token).map_err(|_| "The existing peer token is invalid or unreadable. Repair it before enabling the service. Setup never rotates tokens.")?;
        }
        Ok(Self {
            previous: contents(&path)?,
            path,
            job,
            token: Some((token, create)),
        })
    }

    #[cfg(target_os = "macos")]
    pub fn background<'a>(
        cli: &Cli,
        sources: impl Iterator<Item = (everyindex::connector::SourceKind, &'a str)>,
    ) -> CliResult<Self> {
        use crate::cli::{LaunchdSyncArgs, source};
        use everyindex::launchd;
        let args = LaunchdSyncArgs {
            source: None,
            interval_secs: launchd::DEFAULT_LAUNCHD_INTERVAL_SECS,
            label: None,
            segment_window_secs: None,
            no_watch_paths: false,
        };
        // Resolve existing ancestors even before creation (e.g. /var -> /private/var)
        // so the first preview matches subsequent installs.
        let catalog = std::path::absolute(cli.catalog_path())?;
        let resolved = catalog
            .ancestors()
            .find_map(|base| {
                Some(
                    base.canonicalize()
                        .ok()?
                        .join(catalog.strip_prefix(base).ok()?),
                )
            })
            .unwrap_or(catalog);
        let config = source::launchd_config(cli, &resolved, &args, sources)?;
        let path = launchd::default_plist_path(&config.label);
        if std::path::absolute(&path)? == std::path::absolute(cli.catalog_path())? {
            return Err("Catalog and service file must have distinct paths".into());
        }
        Ok(Self {
            previous: contents(&path)?,
            path,
            job: Job::Launchd(Box::new(config)),
            token: None,
        })
    }

    pub fn is_background(&self) -> bool {
        self.token.is_none()
    }

    fn unchanged(&self) -> bool {
        self.previous.as_deref() == Some(self.job.render().as_bytes())
    }

    pub fn preview(&self, ui: &mut dyn Adapter) -> CliResult {
        let action = if self.unchanged() {
            "file unchanged, ensure loaded"
        } else if self.previous.is_some() {
            "replace existing file and reload with default settings"
        } else {
            "install and start at login"
        };
        ui.show(&format!(
            "{} ({MANAGER}) — {action} at {:?}",
            if self.is_background() {
                "Background Sync"
            } else {
                "Tailnet peer"
            },
            self.path
        ))?;
        if let Some((token, create)) = &self.token {
            ui.show(
                "Serve read-only search and Peek on the Tailscale address at startup (port 7742).",
            )?;
            let action = if *create {
                "Create private peer token (0600)"
            } else {
                "Reuse valid peer token without rotation"
            };
            ui.show(&format!("{action} at {token:?}"))?;
        } else {
            ui.show("Sync all Sources on local and iCloud folder changes and every 5 minutes.")?;
        }
        Ok(())
    }

    pub fn apply(&self) -> CliResult {
        if contents(&self.path)? != self.previous {
            return Err("Service file changed after preview. Review it again.".into());
        }
        if let Some((token, create)) = &self.token {
            if *create {
                service::generate_token(token, false)?;
            } else {
                service::validate_token_file(token)?;
            }
        }
        if self.unchanged() {
            self.job
                .ensure_loaded(&self.path, matches!(self.token, Some((_, true))))
        } else {
            self.job.install(&self.path, true)
        }
    }
}
