use super::{Adapter, CliResult, Discovery, Readiness, SetupPlan, SourceKind};
use everyindex::connector::{RcloneConnector, calendar, contacts, reminders};
use std::{fs, path::Path};

pub(super) struct Addition {
    pub kind: SourceKind,
    pub root: String,
    pub name: String,
}

fn canonical_root(kind: SourceKind, label: &str, root: &str) -> CliResult<String> {
    if kind == SourceKind::Rclone {
        return Ok(RcloneConnector::normalize_root(root)?);
    }
    if kind == SourceKind::Calendar && root == calendar::LIVE_ROOT {
        return Err("Select Apple Calendar (live macOS) separately or enter an .ics path".into());
    }
    if kind == SourceKind::Reminders && root == reminders::LIVE_ROOT {
        return Err("Select Apple Reminders (live macOS) separately or enter an .ics path".into());
    }
    if kind == SourceKind::Contacts && root == contacts::LIVE_ROOT {
        return Err("Select Apple Contacts (live macOS) separately or enter a .vcf path".into());
    }
    let path = if let Some(rest) = root.strip_prefix("~/") {
        Path::new(&std::env::var_os("HOME").ok_or("HOME is unset")?).join(rest)
    } else {
        root.into()
    };
    let path = fs::canonicalize(path)?;
    let meta = fs::symlink_metadata(&path)?;
    if everyindex::connector::IcloudDriveConnector::is_dataless_metadata(&meta) {
        return Err("Source path is an evicted iCloud placeholder; download it first".into());
    }
    if path.is_dir() {
        fs::read_dir(&path)?;
        if kind == SourceKind::AppleMessages
            && !path.join("chat.db").is_file()
            && !everyindex::connector::chat_exports::is_chat_export_root(&path)
        {
            return Err(
                "Expected a Messages directory (chat.db) or supported chat export (WhatsApp, Telegram, Slack, Signal)"
                    .into(),
            );
        }
        if kind == SourceKind::AppleNotes {
            let wants_notion = label.starts_with("Notion");
            let wants_reading = label.starts_with("Reading");
            if wants_notion {
                if !everyindex::connector::notion::is_notion_export_root(&path) {
                    return Err("Expected a Notion workspace export folder or .zip archive".into());
                }
            } else if wants_reading {
                if !everyindex::connector::reading::is_reading_root(&path) {
                    return Err("Expected Apple Books or Kindle reading highlights".into());
                }
            } else if !path.join("NoteStore.sqlite").is_file()
                && !everyindex::connector::reading::is_reading_root(&path)
                && !everyindex::connector::notion::is_notion_export_root(&path)
            {
                return Err(
                    "Expected a Notes container (NoteStore.sqlite), Notion export, or reading highlights (Apple Books, Kindle)"
                        .into(),
                );
            }
        }
        if kind == SourceKind::Browser
            && !everyindex::connector::reading::is_bookmark_export_root(&path)
            && ![
                "History",
                "History.db",
                "Bookmarks",
                "AccountBookmarks",
                "Bookmarks.plist",
                "places.sqlite",
            ]
            .iter()
            .any(|f| path.join(f).is_file())
        {
            return Err(
                "Expected a browser profile directory or bookmark export (.html, .csv)".into(),
            );
        }
    } else {
        let valid_ext = match kind {
            SourceKind::Contacts => path
                .extension()
                .is_some_and(|s| s.eq_ignore_ascii_case("vcf")),
            SourceKind::Calendar | SourceKind::Reminders => path
                .extension()
                .is_some_and(|s| s.eq_ignore_ascii_case("ics")),
            SourceKind::AppleMail => path
                .extension()
                .is_some_and(|s| s.eq_ignore_ascii_case("mbox")),
            SourceKind::AppleMessages => {
                everyindex::connector::chat_exports::is_chat_export_root(&path)
            }
            SourceKind::AppleNotes => {
                if label.starts_with("Notion") {
                    everyindex::connector::notion::is_notion_export_root(&path)
                } else if label.starts_with("Reading") {
                    everyindex::connector::reading::is_reading_root(&path)
                } else {
                    everyindex::connector::reading::is_reading_root(&path)
                        || everyindex::connector::notion::is_notion_export_root(&path)
                }
            }
            SourceKind::Browser => everyindex::connector::reading::is_bookmark_export_root(&path),
            _ => return Err("Expected a directory".into()),
        };
        if !path.is_file() || !valid_ext {
            let reason = match kind {
                SourceKind::Contacts => "Expected a directory or a .vcf file for Contacts",
                SourceKind::Calendar => "Expected a directory or an .ics file for Calendar",
                SourceKind::Reminders => "Expected a directory or an .ics file for Reminders",
                SourceKind::AppleMail => {
                    "Expected a directory (Mail, Thunderbird, Maildir) or an .mbox file for Mail"
                }
                SourceKind::AppleMessages => {
                    "Expected a supported chat export directory or file (WhatsApp, Telegram, Slack, Signal)"
                }
                SourceKind::AppleNotes => {
                    if label.starts_with("Notion") {
                        "Expected a Notion export .zip archive or folder"
                    } else if label.starts_with("Reading") {
                        "Expected Apple Books highlights or a Kindle My Clippings.txt file"
                    } else {
                        "Expected Apple Books highlights, a Kindle My Clippings.txt file, or a Notion export (.zip or folder)"
                    }
                }
                SourceKind::Browser => {
                    "Expected a Netscape HTML or Raindrop/Pocket/Instapaper CSV bookmark export"
                }
                _ => "Expected a directory",
            };
            return Err(reason.into());
        }
        let mut opts = fs::OpenOptions::new();
        opts.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        }
        opts.open(&path)?;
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
            let root = match store.readiness {
                Readiness::AppleCalendar(access) => {
                    if !access.readable() {
                        ui.show(calendar::ACCESS_HINT)?;
                        continue;
                    }
                    Ok(calendar::LIVE_ROOT.to_owned())
                }
                Readiness::AppleReminders(access) => {
                    if !access.readable() {
                        ui.show(reminders::ACCESS_HINT)?;
                        continue;
                    }
                    Ok(reminders::LIVE_ROOT.to_owned())
                }
                Readiness::AppleContacts(access) => {
                    if !access.readable() {
                        ui.show(contacts::ACCESS_HINT)?;
                        continue;
                    }
                    Ok(contacts::LIVE_ROOT.to_owned())
                }
                Readiness::Explicit => {
                    let raw = ui.ask(&format!("{} root: ", store.label))?;
                    if raw.is_empty() {
                        continue;
                    }
                    canonical_root(kind, &store.label, &raw)
                }
                Readiness::Readable => canonical_root(
                    kind,
                    &store.label,
                    store
                        .root
                        .as_deref()
                        .and_then(Path::to_str)
                        .ok_or("Missing UTF-8 store root")?,
                ),
                _ => {
                    ui.show(&format!(
                        "{} is {}. Check local access and rerun setup.",
                        store.label,
                        store.readiness.description()
                    ))?;
                    continue;
                }
            };
            let root = match root {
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
            } else if store.readiness != Readiness::Explicit {
                store.label.as_ref().to_owned()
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
