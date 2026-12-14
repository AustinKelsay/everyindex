use super::{Adapter, CliResult, Discovery, Readiness, SetupPlan, SourceKind};
use everyindex::connector::RcloneConnector;
use std::{fs, path::Path};

pub(super) struct Addition {
    pub kind: SourceKind,
    pub root: String,
    pub name: String,
}

fn canonical_root(kind: SourceKind, root: &str) -> CliResult<String> {
    if kind == SourceKind::Rclone {
        return Ok(RcloneConnector::normalize_root(root)?);
    }
    let path = if let Some(rest) = root.strip_prefix("~/") {
        Path::new(&std::env::var_os("HOME").ok_or("HOME is unset")?).join(rest)
    } else {
        root.into()
    };
    let path = fs::canonicalize(path)?;
    if path.is_dir() {
        fs::read_dir(&path)?;
    } else if kind == SourceKind::Contacts
        && path.is_file()
        && path
            .extension()
            .is_some_and(|s| s.eq_ignore_ascii_case("vcf"))
    {
        fs::File::open(&path)?;
    } else {
        return Err("Expected a directory or a .vcf file for Contacts".into());
    }
    Ok(path
        .into_os_string()
        .into_string()
        .map_err(|_| "Source path must be UTF-8")?)
}

impl SetupPlan {
    pub(super) fn sources<'a>(
        &'a self,
        discovery: &'a Discovery,
    ) -> impl Iterator<Item = (SourceKind, &'a str, &'a str)> {
        discovery
            .existing
            .iter()
            .map(|s| (s.kind, s.root_locator.as_str(), s.name.as_str()))
            .chain(
                self.additions
                    .iter()
                    .map(|s| (s.kind, s.root.as_str(), s.name.as_str())),
            )
    }

    pub(super) fn choose_sources(
        &mut self,
        discovery: &Discovery,
        ui: &mut dyn Adapter,
    ) -> CliResult {
        loop {
            let choice = ui.ask("Add a Source by number, or press Enter to continue: ")?;
            if choice.is_empty() {
                return Ok(());
            }
            let Some(store) = choice
                .parse::<usize>()
                .ok()
                .and_then(|n| n.checked_sub(1))
                .and_then(|i| discovery.choices.get(i))
            else {
                ui.show("Choose a number from the list.")?;
                continue;
            };
            let kind = store.kind;
            let raw = match store.readiness {
                Readiness::Explicit => ui.ask(&format!("{} root: ", store.label))?,
                Readiness::Readable => store
                    .root
                    .as_deref()
                    .and_then(Path::to_str)
                    .ok_or("Missing UTF-8 store root")?
                    .to_owned(),
                _ => {
                    ui.show(&format!(
                        "{} is {}. Check local access and rerun setup.",
                        store.label,
                        store.readiness.description()
                    ))?;
                    continue;
                }
            };
            if raw.is_empty() {
                continue;
            }
            let root = match canonical_root(kind, &raw) {
                Ok(root) => root,
                Err(err) => {
                    ui.show(&format!("Cannot use this root. {err}"))?;
                    continue;
                }
            };
            if let Some((other, _, name)) = self.sources(discovery).find(|(_, r, _)| *r == root) {
                if other == kind {
                    ui.show(&format!(
                        "Already included as {name:?}. Keeping this Source."
                    ))?;
                } else {
                    ui.show(&format!("Root conflict. This root belongs to {name:?} ({other}) and cannot also be added as {kind}."))?;
                }
                continue;
            }
            let default = if kind == SourceKind::Rclone {
                RcloneConnector::default_source_name(&root)
            } else if store.readiness == Readiness::Readable {
                store.label.to_owned()
            } else {
                Path::new(&root)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or(kind.as_str())
                    .to_owned()
            };
            let answer = ui.ask(&format!("Source name [{default:?}]: "))?;
            let name = if answer.is_empty() {
                default.trim().to_owned()
            } else {
                answer
            };
            if name.is_empty() {
                ui.show("Choose a non-empty Source name.")?;
                continue;
            }
            if self.sources(discovery).any(|(_, _, other)| other == name) {
                ui.show(&format!("Name conflict. {name:?} belongs to another root. Select the Source again with a different name."))?;
                continue;
            }
            ui.show(&format!("Selected {name:?} [{kind}]"))?;
            self.additions.push(Addition { kind, root, name });
        }
    }
}
