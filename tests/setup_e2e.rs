//! Setup discovery is safe to run from a script, including on a new machine.
use std::{fs, path::Path, process::Command};
use tempfile::tempdir;

fn eidx(home: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_eidx"));
    cmd.env_clear()
        .env("HOME", home)
        .env("PATH", home)
        .arg("--catalog")
        .arg(home.join("private-data/index.sqlite"));
    cmd
}

#[test]
fn piped_stdin_cannot_consent_to_setup() {
    let tmp = tempdir().unwrap();
    let out = eidx(tmp.path()).arg("setup").output().unwrap();
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    for hint in [
        "eidx setup --dry-run --json",
        "eidx source add",
        "eidx sync",
        "eidx peer service install",
        "eidx mcp config",
    ] {
        assert!(err.contains(hint), "{err}");
    }
    assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 0);
    assert!(
        eidx(tmp.path())
            .args(["mcp", "config"])
            .output()
            .unwrap()
            .status
            .success()
    );
    assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 0);
}

#[test]
fn dry_run_is_offline_redacted_and_read_only_with_or_without_a_catalog() {
    use everyindex::catalog::Catalog;
    use serde_json::Value;

    let tmp = tempdir().unwrap();
    let home = tmp.path();
    let socket = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    socket.set_nonblocking(true).unwrap();
    let preview = |json: bool| {
        let mut cmd = eidx(home);
        cmd.env(
            "EIDX_OLLAMA_URL",
            format!("http://{}", socket.local_addr().unwrap()),
        )
        .env("EIDX_PEER_TOKEN", "private-env")
        .args(["setup", "--dry-run"]);
        if json {
            cmd.arg("--json");
        }
        let out = cmd.output().unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(out.stderr.is_empty());
        let text = String::from_utf8(out.stdout).unwrap();
        for secret in [
            "private-",
            home.to_str().unwrap(),
            "index.sqlite",
            "chat.db",
            "secret.vcf",
        ] {
            assert!(!text.contains(secret), "{text}");
        }
        text
    };
    let blank: Value = serde_json::from_str(&preview(true)).unwrap();
    assert_eq!(blank["catalog_exists"], false);
    assert_eq!(blank["plan"]["sync"], false);
    assert_eq!(blank["plan"]["peer_service"], false);
    assert_eq!(blank["plan"]["mcp_config"], false);
    let choices = blank["choices"].as_array().unwrap();
    assert!(choices.iter().all(|c| c["selected"] == false));
    for kind in ["local_folder", "contacts", "rclone"] {
        assert!(choices.iter().any(|c| c["kind"] == kind));
    }
    if cfg!(target_os = "macos") {
        assert!(
            choices
                .iter()
                .any(|c| c["kind"] == "apple_photos" && c["readiness"] == "missing")
        );
        assert_eq!(blank["peer_manager"], "launchd");
    } else {
        assert_eq!(choices.len(), 10);
        assert!(choices.iter().any(|c| c["kind"] == "apple_mail"));
        assert!(choices.iter().any(|c| c["kind"] == "apple_messages"));
        assert!(choices.iter().any(|c| c["kind"] == "apple_notes"));
        assert!(choices.iter().any(|c| c["kind"] == "browser"));
        assert_eq!(blank["peer_manager"], "systemd --user");
        assert_eq!(blank["plan"]["background_sync"], false);
        assert_eq!(blank["background_installed"], false);
    }
    assert!(preview(false).contains("No changes"));
    assert_eq!(home.read_dir().unwrap().count(), 0);
    let db = home.join("private-data/index.sqlite");
    let cards = home.join("secret.vcf");
    fs::write(&cards, "private-content").unwrap();
    let catalog = Catalog::open(&db).unwrap();
    catalog
        .register_source(
            everyindex::connector::SourceKind::Contacts,
            cards.to_str().unwrap(),
            Some("private-name"),
        )
        .unwrap();
    catalog
        .register_rclone_source("private-account:private-dir", None)
        .unwrap();
    drop(catalog);
    fs::write(db.with_file_name("peer.token"), "private-token").unwrap();
    let before = fs::read(&db).unwrap();
    let report: Value = serde_json::from_str(&preview(true)).unwrap();
    assert_eq!(
        report["existing_sources"],
        serde_json::json!(["contacts", "rclone"])
    );
    assert!(preview(false).contains("contacts"));
    assert_eq!(fs::read(&db).unwrap(), before);
    assert_eq!(db.parent().unwrap().read_dir().unwrap().count(), 2);
    assert_eq!(
        socket.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

#[test]
fn dry_run_sees_live_sources_and_preserves_sqlite_files() {
    let tmp = tempdir().unwrap();
    let home = tmp.path();
    let db = home.join("private-data/index.sqlite");
    let catalog = everyindex::catalog::Catalog::open(&db).unwrap();
    catalog
        .register_local_source(home, Some("private-source"))
        .unwrap();
    let snapshot = || {
        db.parent()
            .unwrap()
            .read_dir()
            .unwrap()
            .map(|file| {
                let path = file.unwrap().path();
                (
                    path.file_name().unwrap().to_owned(),
                    fs::read(&path).unwrap(),
                )
            })
            .collect::<std::collections::BTreeMap<_, _>>()
    };
    let before = snapshot();
    let out = eidx(home)
        .args(["setup", "--dry-run", "--json"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        report["existing_sources"],
        serde_json::json!(["local_folder"])
    );
    let after = snapshot();
    for (name, bytes) in before {
        assert!(after[&name] == bytes, "changed {name:?}");
    }
}

#[test]
#[cfg(target_os = "macos")]
fn fixed_stores_are_independent_and_unchecked() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempdir().unwrap();
    let home = tmp.path();
    let messages = home.join("Library/Messages/chat.db");
    let safari = home.join("Library/Safari/History.db");
    for file in [&messages, &safari] {
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, "private-content").unwrap();
    }
    fs::set_permissions(&safari, fs::Permissions::from_mode(0o000)).unwrap();
    let out = eidx(home)
        .args(["setup", "--dry-run", "--json"])
        .output()
        .unwrap();
    assert!(out.status.success());
    let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let choices = report["choices"].as_array().unwrap();
    let state = |label: &str| {
        choices.iter().find(|c| c["label"] == label).unwrap()["readiness"]
            .as_str()
            .unwrap()
    };
    assert_eq!(state("Messages"), "readable");
    assert_eq!(state("Mail"), "missing");
    if fs::File::open(&safari).is_err() {
        assert_eq!(state("Safari"), "denied");
    }
    assert!(choices.iter().all(|c| c["selected"] == false));
    assert!(!home.join("private-data").exists());
    assert_eq!(messages.parent().unwrap().read_dir().unwrap().count(), 1);
    assert!(!String::from_utf8(out.stdout).unwrap().contains("private-"));
}

#[test]
fn damaged_catalog_is_reported_without_disclosing_its_path_or_repairing_it() {
    let tmp = tempdir().unwrap();
    let home = tmp.path();
    let db = home.join("private-data/index.sqlite");
    fs::create_dir_all(db.parent().unwrap()).unwrap();
    fs::write(&db, "private-content").unwrap();
    let out = eidx(home)
        .args(["setup", "--dry-run", "--json"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    for bytes in [out.stdout, out.stderr] {
        assert!(!String::from_utf8_lossy(&bytes).contains("private-"));
    }
    assert_eq!(fs::read_to_string(db).unwrap(), "private-content");
}

#[cfg(unix)]
#[test]
fn neither_dry_run_format_invokes_tailscale_or_reports_peers() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempdir().unwrap();
    let home = dir.path();
    let binary = home.join("tailscale");
    fs::write(&binary,r#"#!/bin/sh
echo called > "$HOME/called"
echo '{"BackendState":"Running","Peer":{"key":{"HostName":"confidential","DNSName":"hidden.demo.ts.net.","TailscaleIPs":["100.71.1.2","fd7a:115c:a1e0::9"],"Online":true}}}'
"#).unwrap();
    fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();
    fs::create_dir(home.join("private-data")).unwrap();
    let registry = home.join("private-data/peers.json");
    let saved = r#"[{"name":"sensitive","url":"http://hidden.demo.ts.net:7742","enabled":true,"token_env":"SECRET_KEY"}]"#;
    fs::write(&registry, saved).unwrap();
    for args in [
        vec!["setup", "--dry-run"],
        vec!["setup", "--dry-run", "--json"],
    ] {
        let out = eidx(home)
            .env("EIDX_TAILSCALE_BIN", &binary)
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success() && out.stderr.is_empty());
        let text = String::from_utf8(out.stdout).unwrap();
        for secret in [
            "confidential",
            "demo.ts.net",
            "100.71.1.2",
            "fd7a:",
            "sensitive",
            "SECRET_KEY",
        ] {
            assert!(!text.contains(secret), "{text}");
        }
        assert!(!home.join("called").exists());
        assert_eq!(fs::read_to_string(&registry).unwrap(), saved);
    }
}

#[test]
fn dry_run_discovers_multi_profile_browsers_with_redacted_labels() {
    use serde_json::Value;

    let tmp = tempdir().unwrap();
    let home = tmp.path();
    let files = if cfg!(target_os = "macos") {
        vec![
            home.join("Library/Application Support/Google/Chrome/Default/History"),
            home.join("Library/Application Support/Google/Chrome/Profile 3/Bookmarks"),
            home.join(
                "Library/Application Support/Firefox/Profiles/secret42.default-release/places.sqlite",
            ),
            home.join("Library/Application Support/zen/Profiles/hidden99.default/places.sqlite"),
        ]
    } else {
        vec![
            home.join(".config/google-chrome/Default/History"),
            home.join(".config/google-chrome/Profile 3/Bookmarks"),
            home.join(".mozilla/firefox/secret42.default-release/places.sqlite"),
            home.join(".zen/hidden99.default/places.sqlite"),
        ]
    };
    for file in files {
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, "synthetic").unwrap();
    }

    let out = eidx(home)
        .args(["setup", "--dry-run", "--json"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8(out.stdout).unwrap();
    for secret in ["secret42", "hidden99", "Profile 3", home.to_str().unwrap()] {
        assert!(!text.contains(secret), "leaked {secret}: {text}");
    }
    let json: Value = serde_json::from_str(&text).unwrap();
    let choices = json["choices"].as_array().unwrap();
    for label in ["Chrome", "Chrome (profile 2)", "Firefox", "Zen"] {
        assert!(
            choices.iter().any(|c| c["kind"] == "browser"
                && c["label"] == label
                && c["readiness"] == "readable"),
            "missing browser choice '{label}': {choices:?}"
        );
    }
}
