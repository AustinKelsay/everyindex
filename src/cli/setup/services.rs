use super::{Adapter, Cli, CliResult, MANAGER};
use crate::cli::{peer, service::Job};
use everyindex::peer::service;
use std::{
    fs, io,
    path::{Path, PathBuf},
};

pub(super) struct PlannedJob {
    path: PathBuf,
    secondary_path: Option<PathBuf>,
    job: Job,
    previous: Option<Vec<u8>>,
    previous_secondary: Option<Vec<u8>>,
    token: Option<(PathBuf, bool)>,
}

fn contents(path: &Path) -> io::Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn resolve_catalog_for_service(catalog_path: &Path) -> CliResult<PathBuf> {
    // Resolve existing ancestors even before creation (e.g. /var -> /private/var)
    // so the first preview matches subsequent installs.
    let catalog = std::path::absolute(catalog_path)?;
    Ok(catalog
        .ancestors()
        .find_map(|base| {
            Some(
                base.canonicalize()
                    .ok()?
                    .join(catalog.strip_prefix(base).ok()?),
            )
        })
        .unwrap_or(catalog))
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
            previous_secondary: None,
            path,
            secondary_path: None,
            job,
            token: Some((token, create)),
        })
    }

    pub fn background<'a>(
        cli: &Cli,
        sources: impl Iterator<Item = (everyindex::connector::SourceKind, &'a str)>,
    ) -> CliResult<Self> {
        let resolved = resolve_catalog_for_service(&cli.catalog_path())?;
        #[cfg(target_os = "macos")]
        {
            use crate::cli::{LaunchdSyncArgs, source};
            use everyindex::launchd;
            let args = LaunchdSyncArgs {
                source: None,
                interval_secs: launchd::DEFAULT_LAUNCHD_INTERVAL_SECS,
                label: None,
                segment_window_secs: None,
                no_watch_paths: false,
            };
            let config = source::launchd_config(cli, &resolved, &args, sources)?;
            let path = launchd::default_plist_path(&config.label);
            if std::path::absolute(&path)? == std::path::absolute(cli.catalog_path())? {
                return Err("Catalog and service file must have distinct paths".into());
            }
            Ok(Self {
                previous: contents(&path)?,
                previous_secondary: None,
                path,
                secondary_path: None,
                job: Job::Launchd(Box::new(config)),
                token: None,
            })
        }
        #[cfg(not(target_os = "macos"))]
        {
            use crate::cli::{SystemdSyncArgs, source};
            use everyindex::systemd;
            let _ = sources;
            let args = SystemdSyncArgs {
                source: None,
                interval_secs: systemd::DEFAULT_SYSTEMD_INTERVAL_SECS,
                segment_window_secs: None,
                unit_prefix: None,
            };
            let config = source::systemd_sync_config(cli, &resolved, &args)?;
            let unit_dir = systemd::default_unit_dir()?;
            let (service_path, timer_path) = systemd::unit_paths(&unit_dir, &config.unit_prefix)?;
            let abs_catalog = std::path::absolute(cli.catalog_path())?;
            if std::path::absolute(&service_path)? == abs_catalog
                || std::path::absolute(&timer_path)? == abs_catalog
            {
                return Err("Catalog and service file must have distinct paths".into());
            }
            let service_content = systemd::render_sync_service(&config)?;
            let timer_content = systemd::render_sync_timer(&config)?;
            Ok(Self {
                previous: contents(&timer_path)?,
                previous_secondary: contents(&service_path)?,
                path: timer_path,
                secondary_path: Some(service_path),
                job: Job::SystemdTimer {
                    config: Box::new(config),
                    unit_dir,
                    service_content,
                    timer_content,
                },
                token: None,
            })
        }
    }

    pub fn is_background(&self) -> bool {
        self.token.is_none()
    }

    fn unchanged(&self) -> bool {
        let primary_ok = self.previous.as_deref() == Some(self.job.render().as_bytes());
        let secondary_ok = match self.job.render_secondary() {
            Some(sec) => self.previous_secondary.as_deref() == Some(sec.as_bytes()),
            None => true,
        };
        primary_ok && secondary_ok
    }

    pub fn preview(&self, ui: &mut dyn Adapter) -> CliResult {
        let had_existing = self.previous.is_some() || self.previous_secondary.is_some();
        let noun = if self.secondary_path.is_some() {
            "files"
        } else {
            "file"
        };
        let action = if self.unchanged() {
            format!("{noun} unchanged, ensure loaded")
        } else if had_existing {
            format!("replace existing {noun} and reload with default settings")
        } else {
            "install and start at login".to_string()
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
        if let Some(sec) = &self.secondary_path {
            ui.show(&format!("Background Sync service unit at {sec:?}"))?;
        }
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
        } else if cfg!(target_os = "macos") {
            ui.show("Sync all Sources on local and iCloud folder changes and every 5 minutes.")?;
        } else {
            ui.show("Sync all Sources periodically every 5 minutes via systemd user timer.")?;
        }
        Ok(())
    }

    pub fn apply(&self) -> CliResult {
        if contents(&self.path)? != self.previous {
            return Err("Service file changed after preview. Review it again.".into());
        }
        if let Some(sec) = &self.secondary_path
            && contents(sec)? != self.previous_secondary
        {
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
