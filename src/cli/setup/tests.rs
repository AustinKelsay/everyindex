use super::*;
use clap::Parser;
use std::{collections::VecDeque, fs, path::Path};
use tempfile::tempdir;

#[derive(Default)]
struct Script {
    answers: VecDeque<String>,
    transcript: String,
}

impl Adapter for Script {
    fn show(&mut self, text: &str) -> io::Result<()> {
        self.transcript.push_str(text);
        self.transcript.push('\n');
        Ok(())
    }
    fn prompt(&mut self, text: &str) -> io::Result<Option<String>> {
        self.show(text)?;
        Ok(self.answers.pop_front())
    }
}

impl Script {
    fn new(answers: &[&str]) -> Self {
        Self {
            answers: answers.iter().map(|s| s.to_string()).collect(),
            ..Self::default()
        }
    }
}

fn options(home: &Path) -> Cli {
    Cli::parse_from([
        "eidx",
        "--catalog",
        home.join("data/index.sqlite").to_str().unwrap(),
        "--no-semantic",
        "--no-rerank",
        "setup",
    ])
}

// Run in a fresh process so HOME and fake managers never affect other tests.
fn isolated(name: &str) -> bool {
    if std::env::var("SETUP_TEST").as_deref() == Ok(name) {
        return false;
    }
    let home = tempdir().unwrap();
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .env_clear()
        .env("HOME", home.path())
        .env("PATH", home.path())
        .env("EIDX_TAILSCALE_BIN", home.path().join("tailscale"))
        .env("SETUP_TEST", name)
        .args([
            "--exact",
            &format!("cli::setup::tests::{name}"),
            "--nocapture",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success() && String::from_utf8_lossy(&out.stdout).contains("1 passed"),
        "{} {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    true
}

#[test]
fn cancel_and_eof_at_every_prompt_leave_no_state() {
    if isolated("cancel_and_eof_at_every_prompt_leave_no_state") {
        return;
    }
    let tmp = tempdir().unwrap();
    let cli = options(tmp.path());
    let answers = vec![
        "1",
        tmp.path().to_str().unwrap(),
        "demo",
        "",
        "yes",
        "yes",
        "yes",
        "",
        "yes",
        "no",
    ];
    for end in 0..=answers.len() {
        let mut script = Script::new(&answers[..end]);
        wizard(&cli, &mut script).unwrap();
        assert!(script.answers.is_empty());
        assert!(
            script.transcript.contains("Cancelled"),
            "{}",
            script.transcript
        );
        if end == answers.len() {
            assert!(script.transcript.contains("Apply"));
        }
        assert_eq!(tmp.path().read_dir().unwrap().count(), 0);
        assert_eq!(
            fs::read_dir(std::env::var_os("HOME").unwrap())
                .unwrap()
                .count(),
            0
        );
    }
}

#[test]
#[cfg(unix)]
fn conflicts_are_explained_before_confirmation() {
    if isolated("conflicts_are_explained_before_confirmation") {
        return;
    }
    let home = tempdir().unwrap();
    let cli = options(home.path());
    let alias = home.path().join("alias");
    let other = home.path().join("other");
    fs::create_dir(&other).unwrap();
    std::os::unix::fs::symlink(home.path(), &alias).unwrap();
    Catalog::open(cli.catalog_path())
        .unwrap()
        .register_local_source(home.path(), Some("docs"))
        .unwrap();
    let mut script = Script::new(&[
        "2",
        alias.to_str().unwrap(),
        "1",
        other.to_str().unwrap(),
        "docs",
        "1",
        other.to_str().unwrap(),
        "second",
        "2",
        other.to_str().unwrap(),
        "3",
        "demo:folder",
        "second",
        ":q",
    ]);
    wizard(&cli, &mut script).unwrap();
    let text = script.transcript;
    assert_eq!(text.matches("Root conflict").count(), 2, "{text}");
    assert_eq!(text.matches("Name conflict").count(), 2, "{text}");
    assert!(text.contains("local_folder") && text.contains("contacts"));
    assert!(!text.contains("Apply"));
    assert_eq!(
        Catalog::open_readonly(cli.catalog_path())
            .unwrap()
            .list_sources()
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn confirmed_sync_indexes_only_chosen_sources_and_prints_config() {
    if isolated("confirmed_sync_indexes_only_chosen_sources_and_prints_config") {
        return;
    }
    let home = tempdir().unwrap();
    let cli = options(home.path());
    let folder = home.path().join("notes");
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join("memo.txt"), "springtime").unwrap();
    let answers = vec![
        "1",
        folder.to_str().unwrap(),
        "docs",
        "",
        "yes",
        "",
        "",
        "",
        "y",
        "yes",
    ];
    let mut script = Script::new(&answers);
    wizard(&cli, &mut script).unwrap();
    let text = script.transcript;
    assert!(
        text.contains("mcpServers") && text.contains(everyindex::mcp::privacy_boundary_notice()),
        "{text}"
    );
    assert!(!text.contains("--query-log"));
    let catalog = Catalog::open_readonly(cli.catalog_path()).unwrap();
    assert_eq!(catalog.list_sources().unwrap().len(), 1);
    assert_eq!(catalog.stats().unwrap().active_items, 1);
    assert!(!cli.catalog_path().with_file_name("peer.token").exists());
}

#[cfg(unix)]
fn fake_services(home: &Path) {
    use std::os::unix::fs::PermissionsExt;
    for (name, body) in [
        ("id", "echo 123"),
        (
            "launchctl",
            r#"case "$1" in
print) test -f "$HOME/loaded" ;;
bootstrap) echo "$*" >> "$HOME/calls"; test ! -f "$HOME/fail" && echo loaded > "$HOME/loaded" ;;
bootout) exit 0 ;;
*) exit 1 ;;
esac"#,
        ),
        (
            "systemctl",
            r#"case "$2" in
is-active) test -f "$HOME/loaded-$3" || exit 3 ;;
enable) echo "$*" >> "$HOME/calls"; test ! -f "$HOME/fail" && echo loaded > "$HOME/loaded-$4" ;;
daemon-reload|restart) echo "$*" >> "$HOME/calls" ;;
*) exit 1 ;;
esac"#,
        ),
    ] {
        let path = home.join(name);
        fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    }
}

#[test]
#[cfg(unix)]
fn services_resume_after_partial_failure_and_rerun_without_rewriting() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    if isolated("services_resume_after_partial_failure_and_rerun_without_rewriting") {
        return;
    }
    let home = std::path::PathBuf::from(std::env::var_os("HOME").unwrap());
    fake_services(&home);
    let cli = options(&home);
    let docs = home.join("docs");
    fs::create_dir(&docs).unwrap();
    fs::write(docs.join("memo.txt"), "first sync").unwrap();
    let cards = home.join("people.vcf");
    fs::write(
        &cards,
        "BEGIN:VCARD\nVERSION:3.0\nFN:Example\nEMAIL:example@example.com\nEND:VCARD\n",
    )
    .unwrap();
    let first = vec![
        "1",
        docs.to_str().unwrap(),
        "docs",
        "2",
        cards.to_str().unwrap(),
        "friends",
        "",
        "y",
        "y",
        "y",
        "",
        "y",
        "yes",
    ];
    let again = vec![
        "1",
        docs.to_str().unwrap(),
        "2",
        cards.to_str().unwrap(),
        "",
        "y",
        "y",
        "y",
        "",
        "y",
        "yes",
    ];
    let fail = home.join("fail");
    fs::write(&fail, "").unwrap();
    let mut script = Script::new(&first);
    let err = wizard(&cli, &mut script).unwrap_err().to_string();
    assert!(err.contains("resume"), "{err}");
    let preview = script.transcript.split("Apply").next().unwrap();
    for hint in ["0600", "Contacts", "Tailnet", MANAGER] {
        assert!(preview.contains(hint), "{preview}");
    }
    #[cfg(target_os = "macos")]
    assert!(preview.contains("Full Disk Access") && preview.contains("eidx binary"));
    fs::remove_file(fail).unwrap();
    let mut resumed = Script::new(&again);
    wizard(&cli, &mut resumed).unwrap();
    assert!(resumed.transcript.contains("mcpServers"));
    let token = cli.catalog_path().with_file_name("peer.token");
    let peer = home.join(if cfg!(target_os = "macos") {
        "Library/LaunchAgents/com.everyindex.peer.plist"
    } else {
        ".config/systemd/user/everyindex-peer.service"
    });
    let secret = fs::read_to_string(&token).unwrap();
    assert_eq!(
        token.metadata().unwrap().permissions().mode() & 0o777,
        0o600
    );
    let contents = fs::read_to_string(&peer).unwrap();
    assert!(!contents.contains(secret.trim()) && contents.contains("--token-file"));
    let snapshot = || {
        #[cfg(not(target_os = "macos"))]
        let sync_service = home.join(".config/systemd/user/everyindex-sync.service");
        #[cfg(not(target_os = "macos"))]
        let sync_timer = home.join(".config/systemd/user/everyindex-sync.timer");
        #[cfg(not(target_os = "macos"))]
        {
            let svc_body = fs::read_to_string(&sync_service).unwrap();
            assert!(
                svc_body.contains("ExecStart=") && svc_body.contains("--catalog"),
                "{svc_body}"
            );
            let timer_body = fs::read_to_string(&sync_timer).unwrap();
            assert!(
                timer_body.contains("OnUnitInactiveSec=300s")
                    && timer_body.contains("Unit=everyindex-sync.service"),
                "{timer_body}"
            );
        }
        #[cfg(not(target_os = "macos"))]
        let files = [&token, &peer, &sync_service, &sync_timer];
        #[cfg(target_os = "macos")]
        let sync = home.join("Library/LaunchAgents/com.everyindex.sync.plist");
        #[cfg(target_os = "macos")]
        {
            assert!(
                fs::read_to_string(&sync)
                    .unwrap()
                    .contains(docs.canonicalize().unwrap().to_str().unwrap())
            );
        }
        #[cfg(target_os = "macos")]
        let files = [&token, &peer, &sync];
        files
            .iter()
            .map(|p| (p.metadata().unwrap().ino(), fs::read(p).unwrap()))
            .collect::<Vec<_>>()
    };
    let before = snapshot();
    let calls = fs::read(home.join("calls")).unwrap();
    let mut rerun = Script::new(&again);
    wizard(&cli, &mut rerun).unwrap();
    assert!(rerun.transcript.contains("unchanged") && !rerun.transcript.contains(secret.trim()));
    assert_eq!(snapshot(), before);
    assert_eq!(fs::read(home.join("calls")).unwrap(), calls);
    let catalog = Catalog::open_readonly(cli.catalog_path()).unwrap();
    assert_eq!(catalog.list_sources().unwrap().len(), 2);
    assert_eq!(catalog.stats().unwrap().active_items, 2);
}

#[test]
#[cfg(unix)]
fn peer_preflight_preserves_existing_credentials_and_requires_confirmation() {
    if isolated("peer_preflight_preserves_existing_credentials_and_requires_confirmation") {
        return;
    }
    let home = std::path::PathBuf::from(std::env::var_os("HOME").unwrap());
    fake_services(&home);
    let cli = options(&home);
    let token = cli.catalog_path().with_file_name("peer.token");
    fs::create_dir_all(token.parent().unwrap()).unwrap();
    fs::write(&token, "invalid credential").unwrap();
    let err = wizard(&cli, &mut Script::new(&["", "y"])).unwrap_err();
    assert!(err.to_string().contains("invalid or unreadable"));
    assert_eq!(fs::read_to_string(&token).unwrap(), "invalid credential");
    assert!(!cli.catalog_path().exists() && !service::installed());
    fs::write(&token, "existing-credential").unwrap();
    for answer in ["no", "yes"] {
        let mut script = Script::new(&["", "y", "", "", answer]);
        wizard(&cli, &mut script).unwrap();
        assert!(script.transcript.contains("Reuse valid peer token"));
        assert!(!script.transcript.contains("existing-credential"));
        assert_eq!(cli.catalog_path().exists(), answer == "yes");
        assert_eq!(service::installed(), answer == "yes");
        assert_eq!(fs::read_to_string(&token).unwrap(), "existing-credential");
    }
}

#[test]
fn mcp_only_prints_a_snippet_without_creating_any_files() {
    if isolated("mcp_only_prints_a_snippet_without_creating_any_files") {
        return;
    }
    let tmp = tempdir().unwrap();
    let mut script = Script::new(&["", "", "", "y", "y"]);
    wizard(&options(tmp.path()), &mut script).unwrap();
    assert!(script.transcript.contains("mcpServers"));
    assert_eq!(tmp.path().read_dir().unwrap().count(), 0);
    assert_eq!(
        fs::read_dir(std::env::var_os("HOME").unwrap())
            .unwrap()
            .count(),
        0
    );
}

#[test]
fn sync_side_effects_are_visible_before_confirmation() {
    if isolated("sync_side_effects_are_visible_before_confirmation") {
        return;
    }
    let tmp = tempdir().unwrap();
    let mut cli = options(tmp.path());
    cli.no_rerank = false;
    cli.no_semantic = false;
    cli.visual = true;
    let answers = vec!["3", "demo:folder", "", "", "yes", "", "", "", "", "no"];
    let mut script = Script::new(&answers);
    wizard(&cli, &mut script).unwrap();
    let (review, _) = script.transcript.split_once("Apply").unwrap();
    assert!(review.contains("visual") && review.contains("download") && review.contains("Ollama"));
    if everyindex::interpreter::helper_platform_supported(
        std::env::consts::OS,
        std::env::consts::ARCH,
    ) {
        assert!(review.contains("reranker"));
    }
    assert!(!cli.catalog_path().exists());
}

#[test]
fn http_visual_sync_review_mentions_local_http_server_without_mlx_download() {
    if isolated("http_visual_sync_review_mentions_local_http_server_without_mlx_download") {
        return;
    }
    let tmp = tempdir().unwrap();
    let mut cli = options(tmp.path());
    cli.visual_url = Some("http://127.0.0.1:8082".into());
    cli.visual_model = Some("secret-vis-model".into());
    let answers = vec!["3", "demo:folder", "", "", "yes", "", "", "", "", "no"];
    let mut script = Script::new(&answers);
    wizard(&cli, &mut script).unwrap();
    let (review, _) = script.transcript.split_once("Apply").unwrap();
    assert!(
        review.contains("local HTTP visual embedding server"),
        "{review}"
    );
    assert!(!review.contains("download helper dependencies"), "{review}");
    assert!(!review.contains("127.0.0.1:8082"), "{review}");
    assert!(!review.contains("secret-vis-model"), "{review}");
    assert!(!cli.catalog_path().exists());
}

#[test]
fn http_speech_sync_review_mentions_local_http_server_without_leaking_url() {
    if isolated("http_speech_sync_review_mentions_local_http_server_without_leaking_url") {
        return;
    }
    let tmp = tempdir().unwrap();
    let mut cli = options(tmp.path());
    cli.speech_url = Some("http://127.0.0.1:8083".into());
    cli.speech_model = Some("secret-stt-model".into());
    let answers = vec!["3", "demo:folder", "", "", "yes", "", "", "", "", "no"];
    let mut script = Script::new(&answers);
    wizard(&cli, &mut script).unwrap();
    let (review, _) = script.transcript.split_once("Apply").unwrap();
    assert!(
        review.contains("local HTTP transcription server"),
        "{review}"
    );
    assert!(!review.contains("127.0.0.1:8083"), "{review}");
    assert!(!review.contains("secret-stt-model"), "{review}");
    assert!(!cli.catalog_path().exists());
}

#[test]
fn http_triage_mcp_review_mentions_local_http_server_without_leaking_url() {
    if isolated("http_triage_mcp_review_mentions_local_http_server_without_leaking_url") {
        return;
    }
    let tmp = tempdir().unwrap();
    let mut cli = options(tmp.path());
    cli.triage_url = Some("http://127.0.0.1:8084".into());
    cli.triage_model = Some("secret-triage-model".into());
    let answers = vec!["3", "demo:folder", "", "", "yes", "", "", "", "yes", "no"];
    let mut script = Script::new(&answers);
    wizard(&cli, &mut script).unwrap();
    let (review, _) = script.transcript.split_once("Apply").unwrap();
    assert!(review.contains("local HTTP decision server"), "{review}");
    assert!(!review.contains("127.0.0.1:8084"), "{review}");
    assert!(!review.contains("secret-triage-model"), "{review}");
    assert!(!cli.catalog_path().exists());
}

#[test]
fn accepting_the_defaults_keeps_even_readable_stores_unselected() {
    if isolated("accepting_the_defaults_keeps_even_readable_stores_unselected") {
        return;
    }
    let home = std::path::PathBuf::from(std::env::var_os("HOME").unwrap());
    let messages = home.join("Library/Messages");
    fs::create_dir_all(&messages).unwrap();
    fs::write(messages.join("chat.db"), "synthetic").unwrap();
    let mut script = Script::new(&["", "", "", ""]);
    let cli = options(&home);
    wizard(&cli, &mut script).unwrap();
    assert!(
        script.transcript.contains("No changes planned"),
        "{}",
        script.transcript
    );
    assert!(!script.transcript.contains("Apply"));
    assert!(!cli.catalog_path().exists());
    assert!(!service::installed());
}

#[test]
#[cfg(unix)]
fn connect_peers_previews_exact_additions_and_reruns_without_duplicates() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    if isolated("connect_peers_previews_exact_additions_and_reruns_without_duplicates") {
        return;
    }
    let home = std::path::PathBuf::from(std::env::var_os("HOME").unwrap());
    let cli = options(&home);
    let fake = home.join("tailscale");
    fs::write(
        &fake,
        r#"#!/bin/sh
echo '{"BackendState":"Running","Peer":{
"one":{"HostName":"Desk","DNSName":"desk.demo.ts.net.","Online":true,"TailscaleIPs":["100.64.1.8"]},
"two":{"HostName":"Laptop","Online":true,"TailscaleIPs":["fd7a:115c:a1e0::2"]},
"three":{"HostName":"sleeping","Online":false,"TailscaleIPs":["100.64.2.8"]}
}}'
"#,
    )
    .unwrap();
    fs::set_permissions(&fake, fs::Permissions::from_mode(0o700)).unwrap();
    let answers = [
        "", "n", "y", "1", "", "DESK_KEY", "2", "travel", "", "", "n", "y",
    ];
    for end in 0..answers.len() {
        for stop in [None, Some(":q")] {
            let mut script = Script::new(&answers[..end]);
            if let Some(stop) = stop {
                script.answers.push_back(stop.into());
            }
            wizard(&cli, &mut script).unwrap();
            assert!(
                script.transcript.contains("Cancelled"),
                "{}",
                script.transcript
            );
            assert!(!home.join("data").exists());
        }
    }
    let mut declined = Script::new(&answers[..answers.len() - 1]);
    declined.answers.push_back("n".into());
    wizard(&cli, &mut declined).unwrap();
    assert!(!home.join("data").exists());
    let mut script = Script::new(&answers);
    wizard(&cli, &mut script).unwrap();
    let file = cli.catalog_path().with_file_name("peers.json");
    let saved = fs::read_to_string(&file).unwrap();
    let preview = script.transcript.split_once("Apply").unwrap().0;
    assert!(
        preview.contains(&saved) && !preview.contains("sleeping"),
        "{preview}"
    );
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&saved).unwrap(),
        json!([
            {"name":"desk","url":"http://desk.demo.ts.net:7742","token_env":"DESK_KEY","enabled":true},
            {"name":"travel","url":"http://[fd7a:115c:a1e0::2]:7742","token_env":"EIDX_PEER_TRAVEL_TOKEN","enabled":true}
        ])
    );
    assert!(!cli.catalog_path().exists());
    let inode = file.metadata().unwrap().ino();
    let mut rerun = Script::new(&[
        "",
        "n",
        "y",
        "m",
        "http://100.64.1.8:7742",
        "alias",
        "ALIAS_KEY",
        "",
        "n",
    ]);
    wizard(&cli, &mut rerun).unwrap();
    assert!(
        rerun.transcript.contains("Already included")
            && rerun.transcript.contains("No changes planned"),
        "{}",
        rerun.transcript
    );
    assert!(
        rerun.transcript.contains("travel")
            && rerun.transcript.contains("No new online Tailnet machines")
    );
    assert_eq!(file.metadata().unwrap().ino(), inode);
    assert_eq!(fs::read_to_string(file).unwrap(), saved);
}

#[test]
fn manual_peer_registration_checks_conflicts_and_preserves_credentials() {
    if isolated("manual_peer_registration_checks_conflicts_and_preserves_credentials") {
        return;
    }
    let tmp = tempdir().unwrap();
    let cli = options(tmp.path());
    let registry = everyindex::peer::Registry::beside(&cli.catalog_path());
    registry
        .add(
            "kept",
            "http://100.64.0.1:7742",
            Some("existing-secret".into()),
            None,
            false,
        )
        .unwrap();
    let mut script = Script::new(&[
        "",
        "n",
        "y",
        "m",
        "http://192.168.1.1",
        "outside",
        "KEY",
        "m",
        "http://100.64.0.2:7742",
        "kept",
        "KEY",
        "m",
        "http://100.64.0.2:7742",
        "added",
        "KEY=pasted-secret",
        "m",
        "http://100.64.0.2:7742",
        "added",
        "ADDED_KEY",
        "",
        "n",
        "y",
    ]);
    wizard(&cli, &mut script).unwrap();
    let text = script.transcript;
    assert!(
        text.contains("Cannot run Tailscale")
            && text.contains("Name conflict")
            && text.contains("environment"),
        "{text}"
    );
    assert!(!text.contains("secret"));
    let saved = fs::read_to_string(cli.catalog_path().with_file_name("peers.json")).unwrap();
    assert!(
        saved.contains("existing-secret")
            && !saved.contains("pasted-secret")
            && saved.contains("ADDED_KEY")
    );
    assert_eq!(registry.list().unwrap().len(), 2);
}

#[test]
fn apple_contacts_is_opt_in_and_only_selectable_with_access() {
    use everyindex::connector::contacts::{Authorization::*, LIVE_ROOT};
    for status in [Authorized, Limited, NotDetermined, Denied, Restricted] {
        let discovery = Discovery {
            catalog_exists: false,
            existing: vec![],
            choices: vec![Store::apple_contacts(status)],
            peer_installed: false,
            background_installed: None,
        };
        let summary = discovery.summary(false);
        assert!(
            summary.contains("[ ] Apple Contacts (live macOS)")
                && summary.contains(status.as_str())
        );
        assert!(!summary.contains(LIVE_ROOT));
        let mut script = Script::new(&["1", "", ""]);
        let mut plan = SetupPlan::default();
        plan.choose_sources(&discovery, &mut script).unwrap();
        if matches!(status, Authorized | Limited) {
            assert_eq!(plan.additions.len(), 1);
            assert_eq!(plan.additions[0].root, LIVE_ROOT);
        } else {
            assert!(plan.additions.is_empty());
            assert!(
                script
                    .transcript
                    .contains("System Settings -> Privacy & Security -> Contacts")
            );
        }
    }
}

#[test]
fn calendar_setup_keeps_export_and_live_choices_separate() {
    use everyindex::connector::calendar::{Authorization::*, LIVE_ROOT};
    let temp = tempdir().unwrap();
    let path = temp.path().join("export.ics");
    fs::write(&path, "").unwrap();
    for status in [FullAccess, WriteOnly, Denied, Restricted, NotDetermined] {
        let discovery = Discovery {
            catalog_exists: false,
            existing: vec![],
            peer_installed: false,
            background_installed: None,
            choices: vec![
                Store::apple_calendar(status),
                Store {
                    kind: SourceKind::Calendar,
                    label: std::borrow::Cow::Borrowed("Calendar (.ics file or directory)"),
                    root: None,
                    readiness: Readiness::Explicit,
                },
            ],
        };
        let summary = discovery.summary(false);
        assert!(
            summary.contains("[ ] Apple Calendar (live macOS)")
                && summary.contains("[ ] Calendar (.ics file or directory)")
                && !summary.contains(LIVE_ROOT)
        );
        let mut script =
            Script::new(&["2", LIVE_ROOT, "2", path.to_str().unwrap(), "", "1", "", ""]);
        let mut plan = SetupPlan::default();
        plan.choose_sources(&discovery, &mut script).unwrap();
        assert!(script.transcript.contains("separately"));
        assert_eq!(
            plan.additions[0].root,
            path.canonicalize().unwrap().to_str().unwrap()
        );
        if status == FullAccess {
            assert_eq!(plan.additions[1].root, LIVE_ROOT);
        } else {
            assert_eq!(plan.additions.len(), 1);
            assert!(
                script
                    .transcript
                    .contains("System Settings -> Privacy & Security -> Calendars")
            );
        }
    }
}

#[test]
fn reminders_setup_keeps_export_and_live_choices_separate() {
    use everyindex::connector::reminders::{Authorization::*, LIVE_ROOT};
    let temp = tempdir().unwrap();
    let path = temp.path().join("export.ics");
    fs::write(&path, "").unwrap();
    for status in [FullAccess, WriteOnly, Denied, Restricted, NotDetermined] {
        let discovery = Discovery {
            catalog_exists: false,
            existing: vec![],
            peer_installed: false,
            background_installed: None,
            choices: vec![
                Store::apple_reminders(status),
                Store {
                    kind: SourceKind::Reminders,
                    label: std::borrow::Cow::Borrowed("Reminders (.ics file or directory)"),
                    root: None,
                    readiness: Readiness::Explicit,
                },
            ],
        };
        let summary = discovery.summary(false);
        assert!(
            summary.contains("[ ] Apple Reminders (live macOS)")
                && summary.contains("[ ] Reminders (.ics file or directory)")
                && !summary.contains(LIVE_ROOT)
        );
        let mut script =
            Script::new(&["2", LIVE_ROOT, "2", path.to_str().unwrap(), "", "1", "", ""]);
        let mut plan = SetupPlan::default();
        plan.choose_sources(&discovery, &mut script).unwrap();
        assert!(script.transcript.contains("separately"));
        assert_eq!(
            plan.additions[0].root,
            path.canonicalize().unwrap().to_str().unwrap()
        );
        if status == FullAccess {
            assert_eq!(plan.additions[1].root, LIVE_ROOT);
        } else {
            assert_eq!(plan.additions.len(), 1);
            assert!(
                script
                    .transcript
                    .contains("System Settings -> Privacy & Security -> Reminders")
            );
        }
    }
}
