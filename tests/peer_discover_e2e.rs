#![cfg(unix)]
use serde_json::{Value, json};
use std::{fs, os::unix::fs::PermissionsExt, path::Path, process::Command};

fn discover(home: &Path, status: &str) -> Command {
    let binary = home.join("fake tailscale");
    fs::write(
        &binary,
        r#"#!/bin/sh
[ "$*" = "status --json" ] || exit 1
echo private-diagnostic >&2
printf '%s' "$FIXTURE"
"#,
    )
    .unwrap();
    fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_eidx"));
    cmd.env_clear()
        .env("HOME", home)
        .env("EIDX_TAILSCALE_BIN", binary)
        .env("FIXTURE", status)
        .arg("--catalog")
        .arg(home.join("index.sqlite"))
        .args(["peer", "discover"]);
    cmd
}

fn run(cmd: &mut Command) -> String {
    let out = cmd.output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(out.stderr.is_empty());
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn local_status_yields_only_tailnet_peers_and_safe_registration_commands() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let fixture = json!({
        "BackendState":"Running", "Self":{"ID":"me","TailscaleIPs":["100.64.0.1"]},
        "Peer":{
            "self":{"ID":"me","TailscaleIPs":["100.64.1.2"]},
            "alias":{"TailscaleIPs":["100.64.0.1"]},
            "unsafe":{"DNSName":"bad.ts.net.","TailscaleIPs":["192.168.1.1","::1","100.128.0.1","fd7a:115c:a1e1::1"]},
            "b":{"HostName":"Desk Mac!", "DNSName":"desk.demo.ts.net.","OS":"macOS","Online":true,
                "TailscaleIPs":["192.168.0.2","100.64.0.2","fd7a:115c:a1e0::2"]},
            "a":{"HostName":"Alpha","Online":true,"TailscaleIPs":["100.127.0.3"]},
            "c":{"HostName":"local","DNSName":"unsafe.example.","TailscaleIPs":["fd7a:115c:a1e0::4"]}
        }
    }).to_string();
    fs::write(home.join("peers.json"),r#"[{"name":"old","url":"http://100.127.0.3:7742","enabled":false,"token":"private-secret"}]"#).unwrap();
    let output = run(discover(home, &fixture).arg("--json"));
    assert!(
        !output.contains("private") && !output.contains("192.168") && !output.contains("unsafe")
    );
    let peers: Value = serde_json::from_str(&output).unwrap();
    assert_eq!(peers.as_array().unwrap().len(), 3);
    assert_eq!(peers[0]["host_name"], "Desk Mac!");
    assert_eq!(peers[0]["os"], "macOS");
    assert_eq!(peers[0]["dns_name"], "desk.demo.ts.net");
    assert_eq!(peers[0]["ipv4"], "100.64.0.2");
    assert_eq!(peers[0]["ipv6"], "fd7a:115c:a1e0::2");
    assert_eq!(peers[0]["suggested_name"], "desk-mac");
    assert_eq!(peers[1]["registered_as"], "old");
    assert_eq!(peers[1]["enabled"], false);
    assert_eq!(peers[2]["url"], "http://[fd7a:115c:a1e0::4]:7742");
    assert_ne!(peers[2]["suggested_name"], "local");
    let text = run(discover(home, &fixture).arg("--online-only"));
    assert!(
        text.contains(
            "eidx peer add desk-mac http://desk.demo.ts.net:7742 --token-env EIDX_PEER_DESK_MAC_TOKEN"
        ),
        "{text}"
    );
    assert_eq!(text.matches("eidx peer add").count(), 1);
    assert!(!text.contains("fd7a:") && !text.contains("private"));
    assert!(!home.join("index.sqlite").exists() && !home.join("peers.json.lock").exists());
}

#[test]
fn status_errors_explain_recovery_without_dumping_output() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    for (fixture, hint) in [
        (r#"{"BackendState":"Stopped","Peer":null}"#, "stopped"),
        (r#"{"BackendState":"NeedsLogin","Self":null}"#, "login"),
        ("{private-invalid-json", "JSON"),
        ("{}", "JSON"),
        ("missing", "EIDX_TAILSCALE_BIN"),
    ] {
        let mut cmd = discover(home, fixture);
        if fixture == "missing" {
            cmd.env("EIDX_TAILSCALE_BIN", home.join("private-missing"));
        }
        let out = cmd.arg("--json").output().unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success() && out.stdout.is_empty());
        assert!(err.contains(hint) && !err.contains("private"), "{err}");
    }
}

#[cfg(debug_assertions)]
fn loopback(home: &Path, port: u16) -> Command {
    let mut cmd = discover(
        home,
        r#"{"BackendState":"Running","Peer":{
        "one":{"HostName":"test","TailscaleIPs":["127.0.0.1"],"Online":true},
        "two":{"HostName":"offline","TailscaleIPs":["::1"],"Online":false}
    }}"#,
    );
    cmd.env("EIDX_ALLOW_LOOPBACK_PEERS", "1")
        .env("EIDX_PEER_TOKEN", "ambient-secret")
        .args(["--json", "--port", &port.to_string()]);
    cmd
}

#[test]
#[cfg(debug_assertions)]
fn only_check_connects_and_reads_live_health_only_for_online_peers() {
    use everyindex::{catalog::Catalog, peer::PeerServer};
    use std::net::TcpListener;
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    let rows: Value = serde_json::from_str(&run(&mut loopback(home, port))).unwrap();
    assert_eq!(rows[0]["url"], format!("http://127.0.0.1:{port}"));
    assert!(rows[0].get("everyindex_ready").is_none());
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );

    let db = home.join("remote.sqlite");
    drop(Catalog::open(&db).unwrap());
    let server = PeerServer::start(
        db,
        "127.0.0.1:0".parse().unwrap(),
        "remote".into(),
        Some("configured-secret".into()),
        false,
        false,
    )
    .unwrap();
    let addr = server.local_addr();
    let check = || {
        let text = run(loopback(home, addr.port())
            .env("TEST_TOKEN", "configured-secret")
            .arg("--check"));
        assert!(!text.contains("secret"));
        serde_json::from_str::<Value>(&text).unwrap()
    };
    let unknown = check();
    assert_eq!(unknown[0]["everyindex_ready"], false);
    assert_eq!(unknown[0]["error"], "unauthorized");
    fs::write(home.join("peers.json"),json!([{"name":"test","url":format!("http://{addr}"),"enabled":true,"token_env":"TEST_TOKEN"}]).to_string()).unwrap();
    let rows = check();
    assert_eq!(rows[0]["everyindex_ready"], true, "{rows}");
    assert_eq!(rows[0]["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(rows[0]["read_only"], true);
    assert!(rows[1].get("everyindex_ready").is_none());
    assert!(!home.join("index.sqlite").exists());
}

#[test]
#[cfg(debug_assertions)]
fn unknown_peers_get_only_anonymous_health_and_redirects_are_never_followed() {
    use std::{
        io::{BufRead, BufReader, Write},
        net::TcpListener,
        thread,
    };
    let dir = tempfile::tempdir().unwrap();
    let first = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = first.local_addr().unwrap().port();
    let trap = TcpListener::bind("127.0.0.1:0").unwrap();
    trap.set_nonblocking(true).unwrap();
    let addr = trap.local_addr().unwrap();
    first.set_nonblocking(true).unwrap();
    let handle = thread::spawn(move || {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut conn = loop {
            match first.accept() {
                Ok((conn, _)) => break conn,
                Err(e)
                    if e.kind() == std::io::ErrorKind::WouldBlock
                        && std::time::Instant::now() < deadline =>
                {
                    thread::sleep(std::time::Duration::from_millis(10));
                }
                Err(e) => panic!("no health request: {e}"),
            }
        };
        conn.set_nonblocking(false).unwrap();
        let headers = BufReader::new(&conn)
            .lines()
            .map(Result::unwrap)
            .take_while(|l| !l.is_empty())
            .collect::<Vec<_>>();
        write!(
            conn,
            "HTTP/1.1 302 Found\r\nLocation: http://{addr}/v1/health\r\nContent-Length: 0\r\n\r\n"
        )
        .unwrap();
        headers
    });
    let text = run(loopback(dir.path(), port)
        .env("HTTP_PROXY", format!("http://{addr}"))
        .arg("--check"));
    let rows: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(rows[0]["everyindex_ready"], false);
    let headers = handle.join().unwrap();
    assert_eq!(headers[0], "GET /v1/health HTTP/1.1");
    assert!(
        !headers
            .join(" ")
            .to_ascii_lowercase()
            .contains("authorization")
    );
    assert_eq!(
        trap.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

#[test]
fn a_stale_setup_preview_cannot_overwrite_other_registrations() {
    use everyindex::peer::Registry;
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("index.sqlite");
    let mut plan = Registry::beside(&db).plan().unwrap();
    let secret = "a".repeat(64);
    assert!(
        plan.add(
            "desk".into(),
            "http://100.64.0.3".into(),
            secret.clone(),
            &[]
        )
        .is_err()
    );
    plan.add(
        "desk".into(),
        "http://100.64.0.3".into(),
        "DESK_KEY".into(),
        &[],
    )
    .unwrap();
    let registry = Registry::beside(&db);
    registry
        .add(
            "laptop",
            "http://100.64.0.4",
            Some(secret.clone()),
            None,
            false,
        )
        .unwrap();
    let before = fs::read(dir.path().join("peers.json")).unwrap();
    assert!(!plan.preview().unwrap().contains(&secret));
    assert!(plan.apply().unwrap_err().to_string().contains("changed"));
    assert_eq!(fs::read(dir.path().join("peers.json")).unwrap(), before);
}

#[test]
fn a_hung_tailscale_process_is_stopped_with_a_redacted_error() {
    let dir = tempfile::tempdir().unwrap();
    let mut cmd = discover(dir.path(), "");
    fs::write(
        dir.path().join("fake tailscale"),
        "#!/bin/sh\necho private-output\nexec /bin/sleep 30\n",
    )
    .unwrap();
    let start = std::time::Instant::now();
    let out = cmd.output().unwrap();
    assert!(start.elapsed() < std::time::Duration::from_secs(10));
    assert!(!out.status.success() && out.stdout.is_empty());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains("timed out") && !err.contains("private-output"),
        "{err}"
    );
}

#[test]
#[cfg(debug_assertions)]
fn check_recognizes_an_unregistered_foreground_service() {
    use std::{
        io::{BufRead, BufReader},
        net::SocketAddr,
        process::Stdio,
    };
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("remote.sqlite");
    drop(everyindex::catalog::Catalog::open(&db).unwrap());
    let mut server = Command::new(env!("CARGO_BIN_EXE_eidx"))
        .env_clear()
        .env("HOME", dir.path())
        .arg("--catalog")
        .arg(db)
        .args(["peer", "serve", "--bind", "127.0.0.1:0", "--no-auth"])
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(server.stderr.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let addr: SocketAddr = line
        .split_whitespace()
        .find_map(|s| s.parse().ok())
        .expect("listening address");
    let result = loopback(dir.path(), addr.port())
        .args(["--online-only", "--check"])
        .output();
    // SAFETY: signal only the foreground child owned by this test.
    unsafe {
        libc::kill(server.id() as libc::pid_t, libc::SIGINT);
    }
    assert!(server.wait().unwrap().success());
    let out = result.unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let rows: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(rows.as_array().unwrap().len(), 1);
    assert_eq!(rows[0]["everyindex_ready"], true);
    assert_eq!(rows[0]["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(rows[0]["read_only"], true);
    assert!(rows[0]["registered_as"].is_null());
    assert!(!dir.path().join("peers.json").exists());
}
