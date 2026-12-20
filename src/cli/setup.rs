//! Guided setup. Discovery and planning never acquire a writable Catalog.
mod peers;
mod services;
mod sources;
#[cfg(test)]
mod tests;

use super::{
    Cli, CliResult,
    doctor::{Readiness, Store},
};
use everyindex::{
    catalog::Catalog,
    connector::{Source, SourceKind, calendar, reminders},
    peer::{RegistrationPlan, service},
};
use serde_json::json;
use services::PlannedJob;
use sources::Addition;
use std::io::{self, IsTerminal, Write};

#[cfg(target_os = "macos")]
const MANAGER: &str = "launchd";
#[cfg(not(target_os = "macos"))]
const MANAGER: &str = "systemd --user";

struct Discovery {
    catalog_exists: bool,
    existing: Vec<Source>,
    choices: Vec<Store>,
    peer_installed: bool,
    background_installed: Option<bool>,
}

fn discover(cli: &Cli) -> CliResult<Discovery> {
    let path = cli.catalog_path();
    let catalog_exists = path
        .try_exists()
        .map_err(|_| "Cannot check Catalog access")?;
    let existing = if catalog_exists {
        Catalog::inspect_sources(&path).map_err(|_| "Cannot inspect the existing Catalog safely. Check access and integrity before setup.")?
    } else {
        vec![]
    };
    let explicit = |kind, label: &'static str| Store {
        kind,
        label: std::borrow::Cow::Borrowed(label),
        root: None,
        readiness: Readiness::Explicit,
    };
    let mut choices = vec![
        explicit(SourceKind::LocalFolder, "Local folder"),
        explicit(SourceKind::Contacts, "Contacts (.vcf export)"),
        explicit(SourceKind::Rclone, "rclone (remote:path)"),
        explicit(SourceKind::Calendar, "Calendar (.ics file or directory)"),
        explicit(SourceKind::Reminders, "Reminders (.ics file or directory)"),
        explicit(
            SourceKind::AppleMail,
            "Mail (Thunderbird, Maildir, or .mbox)",
        ),
        explicit(
            SourceKind::AppleMessages,
            "Chat exports (WhatsApp, Telegram, Slack, Signal)",
        ),
        explicit(
            SourceKind::AppleNotes,
            "Reading highlights (Apple Books, Kindle)",
        ),
        explicit(SourceKind::AppleNotes, "Notion export (folder or .zip)"),
        explicit(
            SourceKind::Browser,
            "Bookmark exports (HTML, Raindrop, Pocket, Instapaper)",
        ),
    ];
    choices.extend(super::doctor::thunderbird_stores());
    choices.extend(super::doctor::reminders_authorization().map(Store::apple_reminders));
    choices.extend(super::doctor::calendar_authorization().map(Store::apple_calendar));
    choices.extend(super::doctor::contacts_authorization().map(Store::apple_contacts));
    #[cfg(target_os = "macos")]
    {
        choices.push(Store::inspect(
            SourceKind::IcloudDrive,
            "iCloud Drive",
            everyindex::connector::IcloudDriveConnector::default_root(),
            &[],
            false,
        ));
        choices.extend(
            super::doctor::native_stores()
                .into_iter()
                .flat_map(|(_, stores)| stores),
        );
    }
    #[cfg(not(target_os = "macos"))]
    {
        choices.extend(super::doctor::browser_stores());
    }
    Ok(Discovery {
        catalog_exists,
        existing,
        choices,
        peer_installed: service::installed(),
        #[cfg(target_os = "macos")]
        background_installed: Some(
            everyindex::launchd::default_plist_path(everyindex::launchd::DEFAULT_LAUNCHD_LABEL)
                .is_file(),
        ),
        #[cfg(not(target_os = "macos"))]
        background_installed: Some(everyindex::systemd::default_sync_installed()),
    })
}

impl Discovery {
    fn summary(&self, interactive: bool) -> String {
        use std::fmt::Write;
        let mut text = format!(
            "Catalog {}\nRegistered Sources (kept) — {}\n",
            if self.catalog_exists {
                "found"
            } else {
                "absent"
            },
            self.existing.len()
        );
        for s in &self.existing {
            if interactive {
                writeln!(text, "  {:?} [{}] {:?}", s.name, s.kind, s.root_locator).unwrap();
            } else {
                writeln!(text, "  {}", s.kind).unwrap();
            }
        }
        text.push_str("Available Sources\n");
        for (i, store) in self.choices.iter().enumerate() {
            writeln!(
                text,
                "  {}. [ ] {} — {}",
                i + 1,
                store.label,
                store.readiness.description()
            )
            .unwrap();
        }
        if self
            .choices
            .iter()
            .any(|s| matches!(s.readiness, Readiness::AppleContacts(_)))
        {
            writeln!(text, "Apple Contacts never prompts. {} Background Sync under launchd may have different Contacts access.", everyindex::connector::contacts::ACCESS_HINT).unwrap();
        }
        if self
            .choices
            .iter()
            .any(|s| matches!(s.readiness, Readiness::AppleCalendar(_)))
        {
            writeln!(text, "Apple Calendar never prompts. {} Background Sync under launchd may have different Calendar access.", calendar::ACCESS_HINT).unwrap();
        }
        if self
            .choices
            .iter()
            .any(|s| matches!(s.readiness, Readiness::AppleReminders(_)))
        {
            writeln!(text, "Apple Reminders never prompts. {} Background Sync under launchd may have different Reminders access.", reminders::ACCESS_HINT).unwrap();
        }
        let installed = |yes| if yes { "installed" } else { "absent" };
        if let Some(background) = self.background_installed {
            writeln!(
                text,
                "Background Sync ({MANAGER}) — {}",
                installed(background)
            )
            .unwrap();
        }
        writeln!(
            text,
            "Tailnet peer ({MANAGER}) — {}",
            installed(self.peer_installed)
        )
        .unwrap();
        text
    }

    fn dry_run(&self, json: bool) -> CliResult {
        if !json {
            println!(
                "{}No changes planned. Sync, services and MCP configuration are opt-in.",
                self.summary(false)
            );
            return Ok(());
        }
        // Only static labels, kinds and state cross the diagnostics boundary.
        let choices: Vec<_> = self
            .choices
            .iter()
            .map(|store| {
                let mut choice = json!(store);
                choice["selected"] = false.into();
                choice
            })
            .collect();
        let mut report = json!({
            "dry_run":true, "catalog_exists":self.catalog_exists,
            "existing_sources":self.existing.iter().map(|s| s.kind).collect::<Vec<_>>(),
            "choices":choices, "peer_manager":MANAGER, "peer_installed":self.peer_installed,
            "plan":{"add_sources":[], "sync":false,"peer_service":false,"mcp_config":false},
        });
        if let Some(background) = self.background_installed {
            report["plan"]["background_sync"] = false.into();
            report["background_installed"] = background.into();
        }
        println!("{}", serde_json::to_string_pretty(&report)?);
        Ok(())
    }
}

pub(super) fn run(cli: &Cli, dry_run: bool) -> CliResult {
    if dry_run {
        return discover(cli)?.dry_run(cli.json);
    }
    if !io::stdin().is_terminal() || cli.json {
        return Err("eidx setup needs an interactive terminal. For scripts use eidx setup --dry-run --json, eidx source add, eidx sync, eidx peer service install or eidx mcp config.".into());
    }
    wizard(cli, &mut Terminal)
}

trait Adapter {
    fn show(&mut self, text: &str) -> io::Result<()>;
    fn prompt(&mut self, text: &str) -> io::Result<Option<String>>;

    fn ask(&mut self, text: &str) -> CliResult<String> {
        match self.prompt(text)? {
            Some(value) if value.trim() != ":q" => Ok(value.trim().to_owned()),
            _ => Err(Cancelled.into()),
        }
    }

    fn confirm(&mut self, text: &str) -> CliResult<bool> {
        loop {
            match self.ask(&format!("{text} [y/N] "))?.to_lowercase().as_str() {
                "y" | "yes" => return Ok(true),
                "" | "n" | "no" => return Ok(false),
                _ => self.show("Enter yes or no.")?,
            }
        }
    }
}

#[derive(Debug, thiserror::Error)]
#[error("Cancelled")]
struct Cancelled;

struct Terminal;
impl Adapter for Terminal {
    fn show(&mut self, text: &str) -> io::Result<()> {
        writeln!(io::stdout(), "{text}")
    }
    fn prompt(&mut self, text: &str) -> io::Result<Option<String>> {
        write!(io::stdout(), "{text}")?;
        io::stdout().flush()?;
        let mut line = String::new();
        Ok((io::stdin().read_line(&mut line)? > 0).then_some(line))
    }
}

#[derive(Default)]
struct SetupPlan {
    additions: Vec<Addition>,
    sync: bool,
    jobs: Vec<PlannedJob>,
    peers: Option<RegistrationPlan>,
    mcp: bool,
}

impl SetupPlan {
    fn plan(cli: &Cli, discovery: &Discovery, ui: &mut dyn Adapter) -> CliResult<Self> {
        let mut plan = Self::default();
        ui.show("Enter :q to cancel at any prompt. Nothing changes until you confirm.")?;
        ui.show(&discovery.summary(true))?;
        plan.choose_sources(discovery, ui)?;
        if !plan.additions.is_empty() || !discovery.existing.is_empty() {
            plan.sync = ui.confirm("Run Sync now for all Sources?")?;
            if ui.confirm(&format!("Set up background Sync with {MANAGER}?"))? {
                let job = PlannedJob::background(
                    cli,
                    plan.sources(discovery).map(|(kind, root, _)| (kind, root)),
                )?;
                plan.jobs.push(job);
            }
        }
        if ui.confirm(&format!(
            "Serve this Catalog on the Tailnet with {MANAGER}?"
        ))? {
            plan.jobs.push(PlannedJob::peer(cli)?);
        }
        if ui.confirm("Connect to other Tailnet machines for search?")? {
            plan.peers = peers::choose(cli, ui)?;
        }
        plan.mcp = ui.confirm("Print MCP config and the Privacy boundary notice?")?;
        if plan.additions.is_empty()
            && !plan.sync
            && plan.jobs.is_empty()
            && plan.peers.is_none()
            && !plan.mcp
        {
            ui.show("No changes planned.")?;
            return Ok(plan);
        }
        plan.review(cli, discovery, ui)?;
        if !ui.confirm("Apply these changes?")? {
            return Err(Cancelled.into());
        }
        Ok(plan)
    }

    fn review(&self, cli: &Cli, discovery: &Discovery, ui: &mut dyn Adapter) -> CliResult {
        ui.show(&format!("Review setup for {:?}", cli.catalog_path()))?;
        for addition in &self.additions {
            ui.show(&format!(
                "Add {:?} [{}] at {:?}",
                addition.name, addition.kind, addition.root
            ))?;
        }
        if !discovery.catalog_exists && (!self.additions.is_empty() || !self.jobs.is_empty()) {
            ui.show("Create the local Catalog.")?;
        }
        if self.sync {
            ui.show("Run Sync now on all registered and new Sources.")?;
        }
        for job in &self.jobs {
            job.preview(ui)?;
        }
        if let Some(peers) = &self.peers {
            ui.show("Search sends queries, filters and optional embeddings to these peers. Set each token variable securely before searching.")?;
            ui.show(&format!(
                "Add to {:?}\n{}",
                cli.catalog_path().with_file_name("peers.json"),
                peers.preview()?
            ))?;
        }
        if self
            .sources(discovery)
            .any(|(kind, _, _)| kind == SourceKind::Calendar)
        {
            ui.show(calendar::PRIVACY_NOTE)?;
        }
        if self
            .sources(discovery)
            .any(|(kind, _, _)| kind == SourceKind::Reminders)
        {
            ui.show(reminders::PRIVACY_NOTE)?;
        }
        if self
            .sources(discovery)
            .any(|(kind, _, _)| kind == SourceKind::Contacts)
            || !self.jobs.is_empty()
        {
            ui.show("Serving this Catalog exposes every searchable Source, including Contacts, to trusted Tailnet peers. Contacts also resolve names in Mail, Messages and Calendar.")?;
        }
        #[cfg(target_os = "macos")]
        ui.show(
            "Terminal readability does not prove the installed eidx binary has Full Disk Access for background jobs.",
        )?;
        if self.sync
            || self.jobs.iter().any(PlannedJob::is_background)
            || !self.additions.is_empty()
        {
            Self::review_models(cli, ui)?;
        }
        if self.mcp {
            ui.show("Print MCP config and the Privacy boundary notice only. No client files will change.")?;
            if cli.triage_url().is_some() {
                ui.show("MCP triage sends bounded text and keyframes to the configured local HTTP decision server.")?;
            }
            if cli.query_log_enabled() {
                ui.show(
                    "Your existing Query log opt-in will also be included in the MCP snippet.",
                )?;
            }
        }
        Ok(())
    }

    fn review_models(cli: &Cli, ui: &mut dyn Adapter) -> CliResult {
        if cli.semantic_enabled() {
            if cli.semantic_url().is_some() {
                ui.show("Semantic Sync sends stored text to the configured local HTTP embedding server. Default Sync skips unavailable embeddings.")?;
            } else {
                ui.show("Semantic Sync uses the configured Ollama embedding model. Pull it separately if missing. Default Sync skips unavailable embeddings.")?;
            }
        }
        if cli.rerank_enabled()
            && cli.rerank_url().is_none()
            && !std::env::var_os("EIDX_RERANK_CMD").is_some_and(|v| !v.is_empty())
            && everyindex::interpreter::helper_platform_supported(
                std::env::consts::OS,
                std::env::consts::ARCH,
            )
        {
            ui.show(&format!(
                "First Sync can download the reranker model ({} MB) if uncached.",
                everyindex::interpreter::RERANK_MODEL_DOWNLOAD_MB
            ))?;
        }
        if !cli.no_visual {
            if cli.visual_url().is_some() {
                ui.show("Visual Sync sends bounded images and video frames to the configured local HTTP visual embedding server.")?;
            } else if cli.visual || cli.clipstral_cmd.is_some() || cli.clipstral_helper.is_some() {
                ui.show("First visual Sync may download helper dependencies and model weights.")?;
            }
        }
        if cli.speech_url().is_some() {
            ui.show("Speech Sync sends extracted 16 kHz WAV audio to the configured local HTTP transcription server.")?;
        }
        Ok(())
    }

    fn apply(self, cli: &Cli, discovery: &Discovery, ui: &mut dyn Adapter) -> CliResult {
        if !self.additions.is_empty() || self.sync || !self.jobs.is_empty() {
            let path = cli.catalog_path();
            if path.try_exists()? != discovery.catalog_exists {
                return Err("Catalog changed during setup. Review it again.".into());
            }
            let current = if discovery.catalog_exists {
                Catalog::inspect_sources(&path)?
            } else {
                vec![]
            };
            if !current
                .iter()
                .map(|s| (&s.name, s.kind, &s.root_locator))
                .eq(discovery
                    .existing
                    .iter()
                    .map(|s| (&s.name, s.kind, &s.root_locator)))
            {
                return Err("Registered Sources changed during setup. Review them again.".into());
            }
        }
        if let Some(peers) = self.peers {
            peers.apply()?;
            ui.show("Tailnet peers registered.")?;
        }
        if !self.additions.is_empty()
            || self.sync
            || (!self.jobs.is_empty() && !discovery.catalog_exists)
        {
            let mut catalog = Catalog::open(cli.catalog_path())?;
            catalog.set_rclone_bin(cli.rclone_bin.clone());
            for addition in self.additions {
                let source = super::source::add_source(
                    &catalog,
                    addition.kind,
                    Some(&addition.root),
                    Some(&addition.name),
                )?;
                if source.kind != addition.kind
                    || source.root_locator != addition.root
                    || source.name != addition.name
                {
                    return Err("Source changed during setup. Review registered Sources.".into());
                }
                ui.show(&format!("Registered {:?}", source.name))?;
            }
            if self.sync {
                super::source::run_sync(cli, &mut catalog, None, None, false)?;
            }
        }
        for job in self.jobs {
            job.apply()?;
            ui.show(if job.is_background() {
                "Background Sync configured."
            } else {
                "Tailnet peer service configured."
            })?;
        }
        if self.mcp {
            ui.show(&super::mcp::setup_output(cli)?)?;
        }
        Ok(())
    }
}

fn wizard(cli: &Cli, ui: &mut dyn Adapter) -> CliResult {
    let discovery = discover(cli)?;
    match SetupPlan::plan(cli, &discovery, ui) {
        Err(error) if error.is::<Cancelled>() => Ok(ui.show("Cancelled. No changes made.")?),
        Err(error) => Err(error),
        Ok(plan) => plan.apply(cli, &discovery, ui).map_err(|err| {
            format!(
                "Setup stopped. {err} Completed steps are retained. Rerun eidx setup to resume."
            )
            .into()
        }),
    }
}
