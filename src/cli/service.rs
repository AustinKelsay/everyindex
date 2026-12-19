//! A rendered job shared by the service commands and setup's preview.
use super::CliResult;
use everyindex::{
    launchd::{self, LaunchdConfig},
    peer::service,
    systemd::{self, SystemdSyncConfig},
};
use std::path::{Path, PathBuf};

pub(super) enum Job {
    Launchd(Box<LaunchdConfig>),
    Systemd {
        unit: String,
        content: String,
    },
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    SystemdTimer {
        config: Box<SystemdSyncConfig>,
        unit_dir: PathBuf,
        service_content: String,
        timer_content: String,
    },
}

impl Job {
    pub fn render(&self) -> String {
        match self {
            Self::Launchd(config) => launchd::render_launchd_plist(config),
            Self::Systemd { content, .. } => content.clone(),
            Self::SystemdTimer { timer_content, .. } => timer_content.clone(),
        }
    }

    pub fn render_secondary(&self) -> Option<&str> {
        match self {
            Self::SystemdTimer {
                service_content, ..
            } => Some(service_content.as_str()),
            _ => None,
        }
    }

    pub fn install(&self, path: &Path, load: bool) -> CliResult {
        match self {
            Self::Launchd(config) => {
                launchd::write_launchd_plist(path, config)?;
                if load {
                    launchd::launchd_load(path, &config.label)?;
                }
            }
            Self::Systemd { unit, content } => service::install_unit(unit, path, content, load)?,
            Self::SystemdTimer {
                config, unit_dir, ..
            } => {
                systemd::install_sync_units(unit_dir, config, load)?;
            }
        }
        Ok(())
    }

    /// A previous install may have written the file but failed to load the job.
    pub fn ensure_loaded(&self, path: &Path, reload: bool) -> CliResult {
        match self {
            Self::Launchd(config) => {
                if reload || !launchd::launchd_status(path, &config.label).loaded {
                    launchd::launchd_load(path, &config.label)?;
                }
            }
            Self::Systemd { unit, .. } => {
                if reload || !service::unit_active(unit)? {
                    service::load_unit(unit, path, reload)?;
                }
            }
            Self::SystemdTimer {
                config, unit_dir, ..
            } => {
                let timer_unit = config.timer_unit_name();
                if reload || !systemd::unit_active(&timer_unit)? {
                    systemd::load_sync_timer(unit_dir, &config.unit_prefix, reload)?;
                }
            }
        }
        Ok(())
    }
}
