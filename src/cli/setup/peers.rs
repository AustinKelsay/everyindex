//! Only the interactive opt-in reaches Tailscale or reads the peer registry.
use super::{Adapter, Cli, CliResult};
use everyindex::peer::{
    RegistrationPlan, Registry,
    discover::{discover, token_variable},
};

pub(super) fn choose(cli: &Cli, ui: &mut dyn Adapter) -> CliResult<Option<RegistrationPlan>> {
    let catalog = cli.catalog_path();
    if catalog == catalog.with_file_name("peers.json") {
        return Err("Catalog and peer registry must have distinct paths".into());
    }
    let mut plan = Registry::beside(&catalog).plan()?;
    let existing = plan.existing();
    for peer in &existing {
        let state = if peer.enabled { "enabled" } else { "disabled" };
        ui.show(&format!("Keeping {} ({state}) at {}", peer.name, peer.url))?;
    }
    let candidates = match discover(&existing, 7742) {
        Ok(rows) => rows,
        Err(err) => {
            ui.show(&format!("{err} You can enter a URL manually."))?;
            vec![]
        }
    };
    let choices: Vec<_> = candidates
        .iter()
        .filter(|p| p.online && p.registered_as.is_none())
        .collect();
    if choices.is_empty() {
        ui.show("No new online Tailnet machines found.")?;
    } else {
        ui.show("Online Tailnet machines (Everyindex availability unchecked)")?;
        for (i, p) in choices.iter().enumerate() {
            ui.show(&format!(
                "  {}. {:?} [{:?}] {}",
                i + 1,
                p.host_name,
                p.os,
                p.url
            ))?;
        }
    }
    loop {
        let answer =
            ui.ask("Add a machine by number, m for a manual URL, or Enter to continue: ")?;
        if answer.is_empty() {
            return Ok((!plan.is_empty()).then_some(plan));
        }
        let (url, default) = if answer.eq_ignore_ascii_case("m") {
            (
                ui.ask("Peer URL (HTTP(S) origin without credentials): ")?,
                "",
            )
        } else if let Some(peer) = answer
            .parse::<usize>()
            .ok()
            .and_then(|n| n.checked_sub(1))
            .and_then(|i| choices.get(i))
        {
            (peer.url.clone(), peer.suggested_name.as_str())
        } else {
            ui.show("Choose a listed number or m.")?;
            continue;
        };
        let mut name = if default.is_empty() {
            ui.ask("Peer name: ")?
        } else {
            ui.ask(&format!("Peer name [{default}]: "))?
        };
        if name.is_empty() {
            name = default.to_owned();
        }
        let suggested = token_variable(&name);
        let mut key = ui.ask(&format!(
            "Token environment variable name (never paste the token) [{suggested}]: "
        ))?;
        if key.is_empty() {
            key = suggested;
        }
        match plan.add(name, url, key, &candidates) {
            Ok(()) => ui.show("Selected peer.")?,
            Err(err) => ui.show(&err.to_string())?,
        }
    }
}
