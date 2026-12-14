//! A rendered job shared by the service commands and setup's preview.
use super::CliResult;
use everyindex::{
    launchd::{self, LaunchdConfig},
    peer::service,
};
use std::path::Path;

pub(super) enum Job {
    Launchd(Box<LaunchdConfig>),
    Systemd { unit: String, content: String },
}

impl Job {
    pub fn render(&self) -> String {
        match self {
            Self::Launchd(config) => launchd::render_launchd_plist(config),
            Self::Systemd { content, .. } => content.clone(),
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
        }
        Ok(())
    }
}
