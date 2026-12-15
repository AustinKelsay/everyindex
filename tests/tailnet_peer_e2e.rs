use everyindex::{catalog::Catalog, interpreter::InterpreterSuite, peer::PeerServer};
use serde_json::{Value, json};
use std::{
    io::{Read, Write},
    net::{SocketAddr, TcpStream},
};

use everyindex::peer::{format_peer_locator, is_tailnet_or_loopback, parse_peer_locator};
use std::process::Command;
use tempfile::TempDir;

#[test]
fn tailnet_boundaries_and_lossless_locators() {
    for host in [
        "127.255.1.2",
        "localhost",
        "::1",
        "100.64.0.0",
        "100.127.255.255",
        "fd7a:115c:a1e0:ffff::1",
        "node-1.Tail.TS.NET",
    ] {
        assert!(is_tailnet_or_loopback(host), "{host}");
    }
    for host in [
        "0.0.0.0",
        "::",
        "100.63.255.255",
        "100.128.0.0",
        "fd7a:115c:a1e1::1",
        "ts.net",
        "-a.ts.net",
        "a..ts.net",
        "a.ts.net.example",
        "a_.ts.net",
    ] {
        assert!(!is_tailnet_or_loopback(host), "{host}");
    }
    for locator in [
        "/folder/a file.txt",
        "/clip.mp4#15000-30000",
        "photos://A/B",
        "notes://a",
        "messages://a",
        "mail://a",
        "browser://a",
        "voicememos://a",
        "rclone://a/b",
    ] {
        let nested = format_peer_locator("node-b", locator);
        assert_eq!(parse_peer_locator(&nested), Some(("node-b", locator)));
    }
    for bad in [
        "peer://local/path",
        "peer://x/",
        "peer:///x",
        "peer://bad.name/foo",
        "peer://x/peer://y/z",
    ] {
        assert_eq!(parse_peer_locator(bad), None);
    }
}

fn cli(dir: &TempDir) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_eidx"));
    cmd.arg("--catalog")
        .arg(dir.path().join("catalog.sqlite"))
        .args(["--no-semantic", "--no-rerank"])
        .env_remove("EIDX_PEER_TOKEN")
        .env_remove("EIDX_PEER_TIMEOUT_MS")
        .env_remove("EIDX_LOCAL_ONLY")
        .env_remove("EIDX_QUERY_LOG");
    cmd
}

fn run(dir: &TempDir, args: &[&str]) -> String {
    let out = cli(dir).args(args).output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn registry_is_private_and_rejects_unsafe_targets() {
    let dir = TempDir::new().unwrap();
    let url = "http://127.0.0.1:7742";
    for (name, addr) in [
        ("node", "http://192.168.1.2"),
        ("node", "https://example.org"),
        ("node", "http://user:secret@localhost/"),
        ("node", "http://localhost/?secret"),
        ("node", "file:///tmp"),
        ("local", url),
        ("_bad", url),
        ("Bad", url),
        ("a/b", url),
    ] {
        let out = cli(&dir)
            .args(["peer", "add", name, addr])
            .output()
            .unwrap();
        assert!(!out.status.success());
        assert!(!String::from_utf8_lossy(&out.stderr).contains("secret"));
    }
    assert!(!dir.path().join("peers.json").exists());
    run(
        &dir,
        &["peer", "add", "node-b", url, "--token", "super-secret"],
    );
    run(
        &dir,
        &[
            "peer",
            "add",
            "other",
            "http://192.168.1.2",
            "--allow-non-tailnet",
        ],
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(dir.path().join("peers.json"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
    }
    for args in [vec!["peer", "list"], vec!["peer", "list", "--json"]] {
        let list = run(&dir, &args);
        assert!(list.contains("node-b"));
        assert!(!list.contains("super-secret"));
    }
    run(&dir, &["peer", "remove", "node-b"]);
    assert!(!run(&dir, &["peer", "list"]).contains("node-b"));
    assert!(!dir.path().join("catalog.sqlite").exists());
}

fn node(name: &str) -> TempDir {
    let dir = TempDir::new().unwrap();
    let folder = dir.path().join("docs");
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(
        folder.join("example.txt"),
        format!("quasar {name} bounded preview"),
    )
    .unwrap();
    let mut cat = Catalog::open(dir.path().join("catalog.sqlite")).unwrap();
    cat.register_local_source(folder, Some(name)).unwrap();
    cat.sync_all_sources(&InterpreterSuite::native()).unwrap();
    dir
}

fn serve(dir: &TempDir) -> PeerServer {
    PeerServer::start(
        dir.path().join("catalog.sqlite"),
        "127.0.0.1:0".parse().unwrap(),
        "node-b".into(),
        Some("super-secret".into()),
        false,
        false,
    )
    .unwrap()
}

fn request(addr: SocketAddr, method: &str, path: &str, headers: &str, body: &str) -> String {
    let mut stream = TcpStream::connect(addr).unwrap();
    stream
        .set_read_timeout(Some(std::time::Duration::from_secs(5)))
        .unwrap();
    write!(
        stream,
        "{method} {path} HTTP/1.1\r\nHost: localhost\r\n{headers}\r\n{body}"
    )
    .unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    response
}

const AUTH: &str = "Authorization: Bearer super-secret\r\n";

#[test]
fn server_requires_auth_and_only_serves_bounded_read_only_requests() {
    let dir = node("remote");
    for args in [
        vec!["--bind", "0.0.0.0:0", "--no-auth"],
        vec!["--bind", "100.64.0.1:0"],
    ] {
        let out = cli(&dir)
            .args(["peer", "serve"])
            .args(&args)
            .output()
            .unwrap();
        assert!(!out.status.success());
        assert!(
            String::from_utf8_lossy(&out.stderr).contains(if args.len() == 3 {
                "--allow-non-tailnet"
            } else {
                "token"
            })
        );
    }
    let server = PeerServer::start(
        dir.path().join("catalog.sqlite"),
        "127.0.0.1:0".parse().unwrap(),
        "node-auth-shutdown".into(),
        Some("super-secret".into()),
        false,
        false,
    )
    .unwrap();
    let addr = server.local_addr();
    for (method, path, headers, code) in [
        ("GET", "/v1/health", "", "401"),
        (
            "GET",
            "/v1/health",
            "Authorization: Bearer wrong\r\n",
            "401",
        ),
        ("DELETE", "/v1/search", AUTH, "405"),
        ("POST", "/v1/sync", AUTH, "404"),
        ("GET", "/v1/status", AUTH, "200"),
        (
            "POST",
            "/v1/search",
            &format!("{AUTH}Content-Length: 65537\r\n"),
            "413",
        ),
    ] {
        let response = request(addr, method, path, headers, "");
        assert!(
            response.starts_with(&format!("HTTP/1.1 {code}")),
            "{response}"
        );
        assert!(!response.contains("super-secret"));
    }
    let health = request(addr, "GET", "/v1/health", AUTH, "");
    assert!(health.contains("\"read_only\":true"));
    let post = |path, body: Value| {
        let body = body.to_string();
        request(
            addr,
            "POST",
            path,
            &format!("{AUTH}Content-Length: {}\r\n", body.len()),
            &body,
        )
    };
    let response = post(
        "/v1/search",
        json!({"query":"quasar","limit":9999,"after":"2000","source":"remote","media_filter":{"kinds":["text"]}}),
    );
    assert!(response.contains("bounded preview"), "{response}");
    let denied = post("/v1/peek", json!({"locator":"/unindexed/private.txt"}));
    assert!(!denied.contains("private.txt"));
    assert!(!denied.starts_with("HTTP/1.1 200"));
    server.shutdown();
    // Parallel tests on macOS can immediately reuse an ephemeral port after close.
    // Confirm the port is either closed or no longer served by this PeerServer.
    if let Ok(mut stream) = TcpStream::connect(addr) {
        let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(2)));
        let _ = stream.write_all(
            format!(
                "GET /v1/health HTTP/1.1\r\nHost: 127.0.0.1\r\n{AUTH}Connection: close\r\n\r\n"
            )
            .as_bytes(),
        );
        let mut resp = String::new();
        let _ = stream.read_to_string(&mut resp);
        assert!(
            !resp.contains("\"node_name\":\"node-auth-shutdown\""),
            "shutdown server still answered: {resp}"
        );
    }
}

fn register(dir: &TempDir, server: &PeerServer) {
    run(
        dir,
        &[
            "peer",
            "add",
            "node-b",
            &format!("http://{}", server.local_addr()),
            "--token",
            "super-secret",
        ],
    );
}

fn output_json(dir: &TempDir, args: &[&str]) -> Value {
    let mut flags = vec!["--json"];
    flags.extend_from_slice(args);
    serde_json::from_str(&run(dir, &flags)).unwrap()
}

#[test]
fn cli_merges_targets_and_peeks_without_copying() {
    let a = node("local");
    let b = node("remote");
    let server = serve(&b);
    let local = run(&a, &["search", "quasar", "--json"]);
    register(&a, &server);
    let status = output_json(&a, &["peer", "status"]);
    assert_eq!(status[0]["status"]["active_items"], 1, "{status}");
    assert_eq!(status[0]["health"]["node_name"], "node-b");
    let merged = output_json(&a, &["search", "quasar"]);
    assert!(merged["confident"].as_bool().unwrap());
    assert!(merged.get("peer_warnings").is_none());
    let rows = merged["matches"].as_array().unwrap();
    assert_eq!(rows.len(), 2, "{merged}");
    assert!(
        rows.iter()
            .any(|m| m.get("peer").is_none() && m["source_name"] == "local")
    );
    let remote = rows.iter().find(|m| m["peer"] == "node-b").unwrap();
    let loc = remote["locator"].as_str().unwrap();
    assert!(loc.starts_with("peer://node-b//"));
    let peek = output_json(&a, &["peek", loc, "--max-chars", "6", "--offset", "7"]);
    assert_eq!(peek["locator"], loc);
    assert_eq!(peek["excerpts"][0]["text"], "remote");
    assert_eq!(
        local,
        run(&a, &["search", "quasar", "--json", "--local-only"])
    );
    let targeted = output_json(&a, &["search", "quasar", "--peer", "node-b"]);
    assert_eq!(targeted["matches"], json!([remote]));
    let filtered = output_json(
        &a,
        &[
            "search", "quasar", "--source", "remote", "--kind", "text", "--after", "2000",
        ],
    );
    assert_eq!(filtered["matches"], json!([remote]));
    assert_eq!(
        output_json(&a, &["search", "quasar", "--limit", "1"])["matches"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert!(
        !cli(&a)
            .args(["search", "quasar", "--peer", "missing"])
            .output()
            .unwrap()
            .status
            .success()
    );
    assert!(!a.path().join("query_log.jsonl").exists());
    assert!(!b.path().join("query_log.jsonl").exists());
}

fn mcp(dir: &TempDir, tool: &str, args: Value) -> Value {
    mcp_with_command(&mut cli(dir), tool, args)
}

fn mcp_with_command(cmd: &mut Command, tool: &str, args: Value) -> Value {
    use std::process::Stdio;
    let mut child = cmd
        .args(["mcp", "serve"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let msg = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":tool,"arguments":args}});
    writeln!(child.stdin.take().unwrap(), "{msg}").unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    let response: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_ne!(response["result"]["isError"], true, "{response}");
    response["result"]["content"][0]["text"].clone()
}

#[test]
fn mcp_federates_filters_and_peeks_with_the_same_three_tools() {
    let a = node("local");
    let b = node("remote");
    let server = serve(&b);
    register(&a, &server);
    let mut server_api =
        everyindex::mcp::McpServer::new(Catalog::open(a.path().join("catalog.sqlite")).unwrap());
    let response = server_api
        .handle_message(&json!({"jsonrpc":"2.0","method":"tools/list","id":1}))
        .unwrap();
    let tools = response["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 3);
    let props = &tools.iter().find(|t| t["name"] == "search").unwrap()["inputSchema"]["properties"];
    assert_eq!(props["local_only"]["type"], "boolean");
    assert_eq!(props["peer"]["type"], "string");
    let call =
        |tool, args| serde_json::from_str::<Value>(mcp(&a, tool, args).as_str().unwrap()).unwrap();
    let merged = call("search", json!({"query":"quasar"}));
    assert_eq!(merged["count"], 2, "{merged}");
    assert!(merged.get("peer_warnings").is_none());
    let remote = call("search", json!({"query":"quasar","peer":"node-b"}));
    assert_eq!(remote["count"], 1);
    assert_eq!(remote["matches"][0]["peer"], "node-b");
    let local = call("search", json!({"query":"quasar","local_only":true}));
    assert_eq!(local["count"], 1);
    assert!(local["matches"][0].get("peer").is_none());
    let locator = &remote["matches"][0]["locator"];
    let preview = call("peek", json!({"locator":locator,"max_chars":6,"offset":7}));
    assert_eq!(preview["locator"], *locator);
    assert_eq!(preview["excerpts"][0]["text"], "remote");
    server.shutdown();
    let partial = call("search", json!({"query":"quasar"}));
    assert_eq!(partial["peer_warnings"][0]["peer"], "node-b");
    assert_eq!(partial["count"], 1);
}

#[test]
fn no_peers_preserves_local_cli_and_mcp_bytes() {
    use everyindex::catalog::{PeekRequest, SearchQuery};
    let a = node("local");
    let cat = Catalog::open(a.path().join("catalog.sqlite")).unwrap();
    let result = cat.search_closest(&SearchQuery::new("quasar")).unwrap();
    let expected = format!(
        "{}\n",
        serde_json::to_string_pretty(&result.matches).unwrap()
    );
    assert!(!expected.contains("\"peer\""));
    assert_eq!(run(&a, &["search", "quasar", "--json"]), expected);
    let old = json!({"matches":result.matches,"count":1,"confident":true,"applied_limit":10,"applied_max_snippet_chars":180,"clamped":false});
    assert_eq!(
        mcp(&a, "search", json!({"query":"quasar"})),
        serde_json::to_string_pretty(&old).unwrap()
    );
    let loc = &result.matches[0].locator;
    let peek = cat.peek(&PeekRequest::new(loc)).unwrap();
    assert_eq!(
        run(&a, &["peek", loc, "--json"]),
        format!("{}\n", serde_json::to_string_pretty(&peek).unwrap())
    );
    let mut old_peek = serde_json::to_value(peek).unwrap();
    old_peek["applied_max_chars"] = json!(1000);
    old_peek["applied_keyframe_max_dim"] = json!(512);
    old_peek["clamped"] = json!(false);
    assert_eq!(
        mcp(&a, "peek", json!({"locator":loc})),
        serde_json::to_string_pretty(&old_peek).unwrap()
    );
    assert!(!a.path().join("peers.json").exists());
}

#[test]
fn accepts_split_requests_before_deadline() {
    let dir = node("remote");
    let server = serve(&dir);
    let mut stream = TcpStream::connect(server.local_addr()).unwrap();
    let body = r#"{"query":"quasar"}"#;
    write!(
        stream,
        "POST /v1/search HTTP/1.1\r\nHost: localhost\r\n{AUTH}Content-Length: {}\r\n\r\n",
        body.len()
    )
    .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(100));
    write!(stream, "{body}").unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
}

#[test]
fn offline_unauthorized_and_sleeping_peers_leave_local_and_live_matches() {
    use std::net::TcpListener;
    let a = node("local");
    let b = node("remote");
    let server = serve(&b);
    let url = format!("http://{}", server.local_addr());
    run(
        &a,
        &[
            "peer",
            "add",
            "node-b",
            &url,
            "--token-env",
            "TEST_EIDX_NODE_B",
        ],
    );
    run(
        &a,
        &["peer", "add", "wrong", &url, "--token", "wrong-secret"],
    );
    let asleep = TcpListener::bind("127.0.0.1:0").unwrap();
    let offline = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    for (name, addr) in [
        ("sleeping", asleep.local_addr().unwrap()),
        ("offline", offline),
    ] {
        run(&a, &["peer", "add", name, &format!("http://{addr}")]);
    }
    let registry = std::fs::read_to_string(a.path().join("peers.json")).unwrap();
    assert!(!registry.contains("super-secret"));
    let out = cli(&a)
        .env("TEST_EIDX_NODE_B", "super-secret")
        .env("EIDX_PEER_TIMEOUT_MS", "350")
        .args(["--json", "search", "quasar"])
        .output()
        .unwrap();
    assert!(out.status.success());
    for bytes in [&out.stdout, &out.stderr] {
        assert!(!String::from_utf8_lossy(bytes).contains("secret"));
    }
    let data: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(data["matches"].as_array().unwrap().len(), 2, "{data}");
    assert_eq!(data["matches"][1]["peer"], "node-b");
    let warnings = data["peer_warnings"].as_array().unwrap();
    assert_eq!(warnings.len(), 3, "{data}");
    assert_eq!(
        warnings[0],
        json!({"peer":"wrong","message":"unauthorized"})
    );
    assert_eq!(warnings[1]["peer"], "sleeping");
    assert_eq!(warnings[2]["peer"], "offline");
    let env_local = cli(&a)
        .env("EIDX_LOCAL_ONLY", "1")
        .args(["--json", "search", "quasar"])
        .output()
        .unwrap();
    assert_eq!(
        env_local.stdout,
        run(&a, &["--json", "search", "quasar", "--local-only"]).as_bytes()
    );
    assert!(env_local.status.success());
}

#[cfg(unix)]
#[test]
fn cli_token_file_global_token_and_clean_interrupt() {
    use std::{
        io::{BufRead, BufReader},
        process::Stdio,
    };
    let a = node("local");
    let b = node("remote");
    let token = b.path().join("private-token");
    std::fs::write(&token, "super-secret\n").unwrap();
    let mut child = cli(&b)
        .args([
            "peer",
            "serve",
            "--bind",
            "127.0.0.1:0",
            "--name",
            "node-b",
            "--token-file",
        ])
        .arg(token)
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(child.stderr.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    assert!(!line.contains("super-secret"));
    let addr: SocketAddr = line
        .split_whitespace()
        .find_map(|s| s.parse().ok())
        .unwrap();
    run(&a, &["peer", "add", "node-b", &format!("http://{addr}")]);
    let out = cli(&a)
        .env("EIDX_PEER_TOKEN", "super-secret")
        .args(["peer", "status", "--json"])
        .output()
        .unwrap();
    // SAFETY: signal only the running child started by this test.
    assert_eq!(
        unsafe { libc::kill(child.id() as libc::pid_t, libc::SIGINT) },
        0
    );
    assert!(child.wait().unwrap().success());
    assert!(out.status.success());
    assert!(!String::from_utf8_lossy(&out.stdout).contains("super-secret"));
    assert_eq!(
        serde_json::from_slice::<Value>(&out.stdout).unwrap()[0]["status"]["active_items"],
        1
    );
    assert!(TcpStream::connect(addr).is_err());
}

#[test]
fn segment_peek_returns_bounded_video_frame_and_transcript() {
    use everyindex::interpreter::{InterpreterError, SpeechInterpreter, TranscriptSpan};
    struct Speech;
    impl SpeechInterpreter for Speech {
        fn name(&self) -> &str {
            "fixture"
        }
        fn version(&self) -> &str {
            "1"
        }
        fn transcribe_audio(
            &self,
            _: &std::path::Path,
        ) -> Result<Vec<TranscriptSpan>, InterpreterError> {
            Ok(vec![TranscriptSpan {
                start_ms: 0,
                end_ms: 850,
                text: "aurora workshop".into(),
            }])
        }
    }
    let a = node("local");
    let b = node("remote");
    let video = b.path().join("docs/session.mp4");
    assert!(
        Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=c=navy:s=160x120:r=8:d=1",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:duration=1",
                "-c:a",
                "aac"
            ])
            .arg(&video)
            .status()
            .unwrap()
            .success()
    );
    let original = std::fs::read(&video).unwrap();
    let mut catalog = Catalog::open(b.path().join("catalog.sqlite")).unwrap();
    catalog
        .sync_source(
            "remote",
            &InterpreterSuite::native().with_speech(Box::new(Speech)),
        )
        .unwrap();
    drop(catalog);
    let before = std::fs::read(b.path().join("catalog.sqlite")).unwrap();
    let server = serve(&b);
    register(&a, &server);
    let matches = output_json(&a, &["search", "aurora", "--peer", "node-b"]);
    let locator = matches["matches"][0]["locator"].as_str().unwrap();
    assert!(locator.contains("session.mp4#"), "{matches}");
    let result = output_json(
        &a,
        &[
            "peek",
            locator,
            "--keyframe",
            "--keyframe-max-dim",
            "80",
            "--transcript",
            "--max-chars",
            "6",
        ],
    );
    assert_eq!(result["segment"]["timestamp_locator"], locator);
    assert_eq!(result["transcript"]["text"], "aurora");
    assert_eq!(result["keyframe"]["width"], 80);
    assert!(
        result["keyframe"]["data_base64"]
            .as_str()
            .unwrap()
            .starts_with("/9j/")
    );
    assert_eq!(std::fs::read(&video).unwrap(), original);
    assert_eq!(
        std::fs::read(b.path().join("catalog.sqlite")).unwrap(),
        before
    );
    assert!(!a.path().join("docs/session.mp4").exists());
}

#[test]
fn search_and_peek_clamp_untrusted_limits_and_do_not_forward() {
    let b = node("remote");
    let text = "quasar ".repeat(900);
    for i in 0..51 {
        std::fs::write(b.path().join(format!("docs/{i}.txt")), &text).unwrap();
    }
    let mut cat = Catalog::open(b.path().join("catalog.sqlite")).unwrap();
    cat.sync_all_sources(&InterpreterSuite::native()).unwrap();
    drop(cat);
    let downstream = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    downstream.set_nonblocking(true).unwrap();
    run(
        &b,
        &[
            "peer",
            "add",
            "another",
            &format!("http://{}", downstream.local_addr().unwrap()),
        ],
    );
    let server = serve(&b);
    let post = |path, body: Value| {
        let body = body.to_string();
        let reply = request(
            server.local_addr(),
            "POST",
            path,
            &format!("{AUTH}Content-Length: {}\r\n", body.len()),
            &body,
        );
        assert!(reply.starts_with("HTTP/1.1 200"), "{reply}");
        serde_json::from_str::<Value>(reply.split_once("\r\n\r\n").unwrap().1).unwrap()
    };
    let result = post(
        "/v1/search",
        json!({"query":"quasar","limit":99999,"max_snippet_chars":99999}),
    );
    let matches = result["matches"].as_array().unwrap();
    assert_eq!(matches.len(), 50);
    assert!(
        matches
            .iter()
            .all(|m| m["snippet"].as_str().unwrap().chars().count() <= 400)
    );
    let loc = matches
        .iter()
        .find(|m| m["relative_path"] != "example.txt")
        .unwrap()["locator"]
        .clone();
    let peek = post("/v1/peek", json!({"locator":loc,"max_chars":99999}));
    assert_eq!(
        peek["excerpts"][0]["text"]
            .as_str()
            .unwrap()
            .chars()
            .count(),
        4000
    );
    assert_eq!(
        downstream.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

#[test]
fn targeting_and_local_only_do_not_contact_excluded_peers() {
    let a = node("local");
    let b = node("remote");
    let server = serve(&b);
    register(&a, &server);
    let other = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    other.set_nonblocking(true).unwrap();
    run(
        &a,
        &[
            "peer",
            "add",
            "excluded",
            &format!("http://{}", other.local_addr().unwrap()),
        ],
    );
    run(&a, &["search", "quasar", "--local-only"]);
    run(&a, &["search", "quasar", "--peer", "node-b"]);
    mcp(&a, "search", json!({"query":"quasar","peer":"node-b"}));
    mcp(&a, "search", json!({"query":"quasar","local_only":true}));
    // The eval relies on the process environment even for unqualified warmup requests.
    let local = mcp_with_command(
        cli(&a)
            .env("EIDX_LOCAL_ONLY", "1")
            .env("EIDX_QUERY_LOG", "0"),
        "search",
        json!({"query":"quasar"}),
    );
    let payload: Value = serde_json::from_str(local.as_str().unwrap()).unwrap();
    assert_eq!(payload["count"], 1);
    assert!(payload.get("peer_warnings").is_none());
    assert!(!a.path().join("query_log.jsonl").exists());
    assert_eq!(
        other.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

#[test]
fn source_kinds_scope_federated_cli_mcp_and_filter_only_peer_requests() {
    let a = node("local");
    let b = node("remote");
    let mail = b.path().join("inbox");
    std::fs::create_dir(&mail).unwrap();
    std::fs::write(mail.join("one.eml"), "Subject: Travel\r\n\r\nquasar").unwrap();
    let mut cat = Catalog::open(b.path().join("catalog.sqlite")).unwrap();
    cat.register_source(
        everyindex::connector::SourceKind::AppleMail,
        mail.to_str().unwrap(),
        Some("inbox"),
    )
    .unwrap();
    cat.sync_source("inbox", &InterpreterSuite::native())
        .unwrap();
    let server = serve(&b);
    register(&a, &server);
    for args in [
        vec!["search", "quasar", "--source-kind", "mail"],
        vec!["search", "--source-kind", "apple_mail"],
    ] {
        let result = output_json(&a, &args);
        assert!(result.get("peer_warnings").is_none(), "{result}");
        assert_eq!(result["matches"].as_array().unwrap().len(), 1);
        assert_eq!(result["matches"][0]["peer"], "node-b");
        assert_eq!(result["matches"][0]["source_name"], "inbox");
    }
    assert_eq!(
        output_json(&a, &["search", "--local-only", "--source-kind", "mail"]),
        json!([])
    );
    let response = mcp(
        &a,
        "search",
        json!({"source_kinds":["mail"],"peer":"node-b"}),
    );
    let payload: Value = serde_json::from_str(response.as_str().unwrap()).unwrap();
    assert_eq!(payload["count"], 1, "{payload}");
    assert_eq!(payload["matches"][0]["source_name"], "inbox");
    for (kind, code) in [("mail", 200), ("apple-mail", 200), ("invalid", 400)] {
        let body = json!({"source_kinds":[kind]}).to_string();
        let response = request(
            server.local_addr(),
            "POST",
            "/v1/search",
            &format!("{AUTH}Content-Length: {}\r\n", body.len()),
            &body,
        );
        assert!(
            response.starts_with(&format!("HTTP/1.1 {code}")),
            "{response}"
        );
        if code == 200 {
            assert!(
                response.contains("mail://") && !response.contains("example.txt"),
                "{response}"
            );
        }
    }
}

#[test]
fn people_filters_cross_cli_mcp_and_readonly_peer_without_widening() {
    let a = node("local");
    let b = node("remote");
    let mail = b.path().join("inbox");
    std::fs::create_dir(&mail).unwrap();
    std::fs::write(
        mail.join("one.eml"),
        "From: Alex Rivera <alex@example.test>\nCc: Jo Lee <jo@example.test>\n\nquasar",
    )
    .unwrap();
    std::fs::write(
        mail.join("two.eml"),
        "From: Pat <pat@example.test>\n\nquasar Alex Jo",
    )
    .unwrap();
    let mut cat = Catalog::open(b.path().join("catalog.sqlite")).unwrap();
    cat.register_source(
        everyindex::connector::SourceKind::AppleMail,
        mail.to_str().unwrap(),
        Some("inbox"),
    )
    .unwrap();
    cat.sync_source("inbox", &InterpreterSuite::native())
        .unwrap();
    let server = serve(&b);
    register(&a, &server);
    for args in [
        vec!["search", "--from", "Alex"],
        vec!["search", "quasar", "--with", "Jo"],
        vec!["search", "emails from Alex about quasar"],
    ] {
        let result = output_json(&a, &args);
        assert!(result.get("peer_warnings").is_none(), "{result}");
        assert_eq!(result["matches"].as_array().unwrap().len(), 1, "{result}");
        assert!(
            result["matches"][0]["locator"]
                .as_str()
                .unwrap()
                .ends_with("one.eml")
        );
    }
    for (args, count) in [
        (json!({"with":"Jo","peer":"node-b"}), 1),
        (json!({"from":"Pat","with":"Jo","query":"quasar"}), 0),
    ] {
        let response = mcp(&a, "search", args);
        let payload: Value = serde_json::from_str(response.as_str().unwrap()).unwrap();
        assert_eq!(payload["count"], count, "{payload}");
        assert!(payload.get("peer_warnings").is_none(), "{payload}");
    }
}
