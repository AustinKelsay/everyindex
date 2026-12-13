#![cfg(unix)]
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::Path,
    process::{Command, Output},
};
use tempfile::tempdir;

fn service(home: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_eidx"))
        .env("HOME", home)
        .env("PATH", home)
        .env("EIDX_PEER_TOKEN", "never-in-service")
        .arg("--catalog")
        .arg(home.join("data/catalog.sqlite"))
        .args(["peer", "service"])
        .args(args)
        .output()
        .unwrap()
}

fn success(out: Output) -> String {
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn launch_agent_uses_only_a_private_token_file_and_keeps_it_on_uninstall() {
    let tmp = tempdir().unwrap();
    let home = tmp.path();
    let args = [
        "install",
        "--label",
        "com.everyindex.peer",
        "--name",
        "desk & mac",
        "--generate-token",
        "--no-load",
        "--json",
    ];
    let report = success(service(home, &args));
    let token = home.join("data/peer.token");
    let secret = fs::read_to_string(&token).unwrap();
    assert_eq!(
        token.metadata().unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(secret.trim().len(), 64);
    assert!(secret.trim().bytes().all(|b| b.is_ascii_hexdigit()));
    let plist = home.join("Library/LaunchAgents/com.everyindex.peer.plist");
    let xml = fs::read_to_string(&plist).unwrap();
    for text in [&xml, &report] {
        assert!(!text.contains(secret.trim()) && !text.contains("never-in-service"));
    }
    let value = plist::Value::from_reader_xml(xml.as_bytes()).unwrap();
    let job = value.as_dictionary().unwrap();
    assert_eq!(job["KeepAlive"].as_boolean(), Some(true));
    assert_eq!(job["RunAtLoad"].as_boolean(), Some(true));
    assert!(!job.contains_key("StartInterval"));
    assert!(xml.contains("desk &amp; mac") && xml.contains("--token-file"));
    assert!(xml.contains("/Applications/Tailscale.app/Contents/MacOS"));
    assert!(xml.contains(token.to_str().unwrap()));
    assert!(home.join("data/logs").is_dir());
    assert!(!service(home, &args).status.success());
    assert_eq!(fs::read_to_string(&token).unwrap(), secret);
    success(service(home, &[&args[..], &["--force"]].concat()));
    assert_ne!(fs::read_to_string(&token).unwrap(), secret);
    success(service(
        home,
        &["uninstall", "--label", "com.everyindex.peer", "--no-load"],
    ));
    assert!(!plist.exists() && token.exists());
    assert!(!home.join("data/catalog.sqlite").exists());
}

#[test]
fn systemd_uses_literal_arguments_and_manages_only_the_selected_unit() {
    let tmp = tempdir().unwrap();
    let home = tmp.path();
    let unit = home.join(".config/systemd/user/desk.service");
    let manager = home.join("systemctl");
    fs::write(
        &manager,
        "#!/bin/sh\necho \"$*\" >> \"$HOME/calls\"\ntest ! -e \"$HOME/fail\"\n",
    )
    .unwrap();
    fs::set_permissions(&manager, fs::Permissions::from_mode(0o700)).unwrap();
    let options = [
        "--unit",
        "desk.service",
        "--port",
        "9999",
        "--name",
        "a $HOME %h \"quoted\"",
    ];
    let preview = success(service(home, &[&["print"][..], &options].concat()));
    assert!(preview.contains("Restart=on-failure\nRestartSec=5"));
    assert!(preview.contains("WantedBy=default.target"));
    assert!(preview.contains("/usr/local/bin:/usr/bin"));
    assert!(preview.contains("\"--port\" \"9999\""));
    assert!(preview.contains(r#"a $$HOME %%h \"quoted\""#));
    assert!(!preview.contains("--bind"));
    assert!(!unit.exists() && !home.join("data").exists());
    assert!(
        !service(home, &[&["install"][..], &options].concat())
            .status
            .success()
    );
    success(service(
        home,
        &[&["install", "--generate-token"][..], &options].concat(),
    ));
    assert_eq!(fs::read_to_string(&unit).unwrap(), preview);
    assert!(!preview.contains("never-in-service"));
    let status = success(service(
        home,
        &["status", "--unit", "desk.service", "--json"],
    ));
    let status: serde_json::Value = serde_json::from_str(&status).unwrap();
    assert_eq!(status["installed"], true);
    assert_eq!(status["active"], true);
    let uninstall = ["uninstall", "--unit", "desk.service"];
    fs::write(home.join("fail"), "").unwrap();
    assert!(!service(home, &uninstall).status.success());
    assert!(unit.exists());
    fs::remove_file(home.join("fail")).unwrap();
    success(service(home, &uninstall));
    assert!(!unit.exists());
    let calls = fs::read_to_string(home.join("calls")).unwrap();
    assert!(calls.starts_with("--user daemon-reload\n--user enable --now desk.service\n"));
    assert!(calls.ends_with("--user disable --now desk.service\n--user daemon-reload\n"));
}

#[test]
fn install_rejects_unsafe_configuration_before_writing_anything() {
    let tmp = tempdir().unwrap();
    let home = tmp.path();
    for options in [
        &["--no-auth"][..],
        &["--bind", "100.70.1.1", "--no-auth"],
        &["--bind", "0.0.0.0:7742", "--generate-token"],
        &["--bind", "192.0.2.1", "--allow-non-tailnet", "--no-auth"],
        &["--name", "demo\nExecStart=other", "--generate-token"],
        &["--unit", "../other.service", "--generate-token"],
        &["--label", "../other", "--generate-token"],
        &["--token", "private-key"],
    ] {
        let out = service(home, &[&["install", "--no-load"][..], options].concat());
        assert!(!out.status.success(), "{options:?}");
        assert_eq!(home.read_dir().unwrap().count(), 0);
    }
    success(service(
        home,
        &[
            "install",
            "--no-load",
            "--no-auth",
            "--bind",
            "::1",
            "--port",
            "9876",
        ],
    ));
    let file = home.join(if cfg!(target_os = "macos") {
        "Library/LaunchAgents/com.everyindex.peer.plist"
    } else {
        ".config/systemd/user/everyindex-peer.service"
    });
    let job = fs::read_to_string(file).unwrap();
    assert!(job.contains("[::1]:9876") && job.contains("--no-auth") && !job.contains("--token"));
    let custom = home.join("file with spaces");
    let install = [
        "install",
        "--no-load",
        "--bind",
        "192.0.2.1",
        "--allow-non-tailnet",
        "--token-file",
        custom.to_str().unwrap(),
    ];
    fs::write(&custom, "invalid token").unwrap();
    assert!(!service(home, &install).status.success());
    fs::write(&custom, "private-key").unwrap();
    assert!(!success(service(home, &install)).contains("private-key"));
}

#[test]
fn status_still_reports_unit_installation_without_a_user_bus() {
    let tmp = tempdir().unwrap();
    let home = tmp.path();
    let file = home.join("example.service");
    let args = ["--unit-path", file.to_str().unwrap()];
    success(service(
        home,
        &[&["install", "--no-load", "--generate-token"][..], &args].concat(),
    ));
    let output = success(service(home, &[&["status", "--json"][..], &args].concat()));
    let status: serde_json::Value = serde_json::from_str(&output).unwrap();
    assert_eq!(status["installed"], true);
    assert!(status["active"].is_null());
    assert!(status["detail"].as_str().unwrap().contains("unavailable"));
}

#[test]
fn launchctl_bootstraps_and_unloads_the_custom_label() {
    let tmp = tempdir().unwrap();
    let home = tmp.path();
    for (tool, script) in [
        ("id", "echo 123"),
        ("launchctl", "echo \"$*\" >> \"$HOME/calls\""),
    ] {
        let path = home.join(tool);
        fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let file = home.join("custom.plist");
    let args = [
        "--label",
        "com.example.desk",
        "--plist-path",
        file.to_str().unwrap(),
    ];
    success(service(
        home,
        &[&["install", "--generate-token"][..], &args].concat(),
    ));
    assert!(file.is_file());
    let output = success(service(home, &[&["status", "--json"][..], &args].concat()));
    let status: serde_json::Value = serde_json::from_str(&output).unwrap();
    assert_eq!(status["installed"], true);
    assert_eq!(status["loaded"], true);
    success(service(home, &[&["uninstall"][..], &args].concat()));
    assert!(!file.exists());
    let calls = fs::read_to_string(home.join("calls")).unwrap();
    assert!(calls.contains(&format!("bootstrap gui/123 {}", file.display())));
    assert!(calls.ends_with("print gui/123/com.example.desk\nbootout gui/123/com.example.desk\n"));
}
