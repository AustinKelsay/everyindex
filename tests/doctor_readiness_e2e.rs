#![cfg(unix)]
use serde_json::{Value, json};
use std::{fs, net::TcpListener, os::unix::fs::PermissionsExt, path::Path, process::Command};

fn report(home: &Path) -> Value {
    let out = Command::new(env!("CARGO_BIN_EXE_eidx"))
        .env("HOME", home)
        .env("PATH", home)
        .env("EIDX_TAILSCALE_BIN", home.join("tailscale"))
        .arg("--catalog")
        .arg(home.join("confidential.sqlite"))
        .args(["--ollama-url", "http://127.0.0.1:1", "doctor", "--json"])
        .output()
        .unwrap();
    assert!(out.status.success());
    for output in [&out.stdout, &out.stderr] {
        let text = String::from_utf8_lossy(output);
        for private in [
            "confidential",
            "http://",
            "100.86.42.1",
            "private-key",
            "private-name",
            home.to_str().unwrap(),
        ] {
            assert!(!text.contains(private), "disclosed {private}");
        }
    }
    let json: Value = serde_json::from_slice(&out.stdout).unwrap();
    json["checks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| (c["name"].as_str().unwrap().to_owned(), c.clone()))
        .collect()
}

#[test]
fn readiness_is_local_redacted_and_read_only() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    let blank = report(home);
    assert_eq!(home.read_dir().unwrap().count(), 0);
    assert!(
        blank["tailnet_peers"]["detail"]
            .as_str()
            .unwrap()
            .contains("unavailable")
    );
    for name in [
        "apple_notes_fda",
        "apple_voice_memos",
        "apple_messages_fda",
        "apple_mail_fda",
    ] {
        assert_eq!(blank[name]["status"], "ok");
        assert!(
            blank[name]["detail"]
                .as_str()
                .unwrap()
                .contains(if cfg!(target_os = "macos") {
                    "not present"
                } else {
                    "skipped"
                })
        );
    }
    assert_eq!(blank["browser_profiles"]["status"], "ok");
    assert!(
        blank["browser_profiles"]["detail"]
            .as_str()
            .unwrap()
            .contains("not present")
    );
    let socket = TcpListener::bind("127.0.0.1:0").unwrap();
    socket.set_nonblocking(true).unwrap();
    let registry = json!([
        {"name":"private-name","url":format!("http://{}",socket.local_addr().unwrap()),"enabled":true,"token":"private-key"},
        {"name":"disabled","url":"http://100.86.42.1","enabled":false}
    ]);
    fs::write(home.join("peers.json"), registry.to_string()).unwrap();
    let ts = home.join("tailscale");
    fs::write(&ts, "#!/bin/sh\necho 100.86.42.1\necho private-name >&2\n").unwrap();
    fs::set_permissions(&ts, fs::Permissions::from_mode(0o700)).unwrap();
    let job = home.join(if cfg!(target_os = "macos") {
        "Library/LaunchAgents/com.everyindex.peer.plist"
    } else {
        ".config/systemd/user/everyindex-peer.service"
    });
    fs::create_dir_all(job.parent().unwrap()).unwrap();
    fs::write(&job, "").unwrap();
    let ready = report(home);
    let detail = ready["tailnet_peers"]["detail"].as_str().unwrap();
    assert!(
        detail.contains("connected")
            && detail.contains("1 enabled")
            && detail.contains("service installed"),
        "{detail}"
    );
    assert_eq!(
        socket.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    assert!(!home.join("peers.json.lock").exists());
    assert!(!home.join("confidential.sqlite").exists());
    fs::write(home.join("peers.json"), "private-key").unwrap();
    assert_eq!(report(home)["tailnet_peers"]["status"], "warn");
}

#[test]
#[cfg(target_os = "macos")]
fn native_stores_are_checked_independently_without_reading_their_contents() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    let library = home.join("Library");
    for path in [
        "Group Containers/group.com.apple.notes/NoteStore.sqlite",
        "Messages/chat.db",
        "Application Support/Ardia/Default/History",
        "Safari/History.db",
        "Mail/confidential.emlx",
        "Group Containers/group.com.apple.VoiceMemos.shared/Recordings/CloudRecordings.db",
    ] {
        let file = library.join(path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, "confidential").unwrap();
    }
    let safari = library.join("Safari/History.db");
    fs::set_permissions(&safari, fs::Permissions::from_mode(0o000)).unwrap();
    let checks = report(home);
    for name in [
        "apple_notes_fda",
        "apple_voice_memos",
        "apple_messages_fda",
        "apple_mail_fda",
    ] {
        assert_eq!(checks[name]["status"], "ok");
        assert!(
            checks[name]["detail"]
                .as_str()
                .unwrap()
                .contains("readable")
        );
    }
    if fs::File::open(&safari).is_err() {
        let browser = &checks["browser_profiles"];
        assert_eq!(browser["status"], "warn");
        let detail = browser["detail"].as_str().unwrap();
        assert!(
            detail.contains("Ardia/Chromium readable")
                && detail.contains("Safari permission denied")
        );
        assert!(
            browser["hint"]
                .as_str()
                .unwrap()
                .contains("System Settings -> Privacy & Security -> Full Disk Access")
        );
    }
    fs::set_permissions(&safari, fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(report(home)["browser_profiles"]["status"], "ok");
}

#[test]
fn doctor_discovers_multi_profile_chrome_firefox_and_zen_with_redacted_labels() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    let files = if cfg!(target_os = "macos") {
        vec![
            home.join("Library/Application Support/Google/Chrome/Default/History"),
            home.join("Library/Application Support/Google/Chrome/Profile 2/Bookmarks"),
            home.join("Library/Application Support/Firefox/Profiles/private-name.default-release/places.sqlite"),
            home.join("Library/Application Support/zen/Profiles/confidential.default/places.sqlite"),
        ]
    } else {
        vec![
            home.join(".config/google-chrome/Default/History"),
            home.join(".config/google-chrome/Profile 2/Bookmarks"),
            home.join(".mozilla/firefox/private-name.default-release/places.sqlite"),
            home.join(".zen/confidential.default/places.sqlite"),
        ]
    };
    for file in files {
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, "synthetic").unwrap();
    }
    let checks = report(home);
    let browser = &checks["browser_profiles"];
    assert_eq!(browser["status"], "ok");
    let detail = browser["detail"].as_str().unwrap();
    for expected in [
        "Chrome readable",
        "Chrome (profile 2) readable",
        "Firefox readable",
        "Zen readable",
    ] {
        assert!(
            detail.contains(expected),
            "missing '{expected}' in {detail}"
        );
    }
}
