//! End-to-end tests for structured RFC 5322 outer-header `Message-ID` provenance
//! across Apple Mail Sync, Catalog v6->v7 backfill, read-only v6 compatibility,
//! CLI/MCP Peek, and Tailnet peer Peek validation.

use base64::Engine;
use everyindex::{
    catalog::{Catalog, PeekRequest, PeekView, SearchQuery},
    connector::SourceKind,
    interpreter::InterpreterSuite,
    mcp::McpServer,
    peer,
};
use rusqlite::Connection;
use serde_json::{Value, json};
use std::{
    fs,
    io::{Read, Write},
    net::TcpListener,
    path::Path,
    process::Command,
    thread,
};
use tempfile::TempDir;

fn write_eml(dir: &Path, name: &str, headers: &[&str], body: &str) {
    let mut raw = headers.join("\r\n");
    raw.push_str("\r\n\r\n");
    raw.push_str(body);
    fs::write(dir.join(name), raw).unwrap();
}

#[test]
fn mail_message_id_provenance_handles_truncation_spoofing_partial_attachments_and_stale() {
    let tmp = TempDir::new().unwrap();
    let mail_root = tmp.path().join("mail");
    fs::create_dir_all(&mail_root).unwrap();

    // 1. Long email (>1,000 chars) whose Peek excerpt is truncated still returns structured message_id.
    let long_body = format!("Hematite {}", "receipt ".repeat(250));
    write_eml(
        &mail_root,
        "long.eml",
        &[
            "From: sender@example.org",
            "Subject: Long Receipt",
            "Message-ID: (generated) <long-42@example.org>",
        ],
        &long_body,
    );

    // 2. Decoded RFC 2047 Subject injecting a fake Message-ID line alongside the real outer header.
    let b64 = base64::engine::general_purpose::STANDARD;
    let encoded_subject = b64.encode("Synthetic\nMessage-ID: <wrong@example.invalid>");
    write_eml(
        &mail_root,
        "decoded-subject.eml",
        &[
            "From: sender@example.org",
            &format!("Subject: =?UTF-8?B?{encoded_subject}?="),
            "Message-ID: <actual@example.org>",
        ],
        "Dunite",
    );

    // 3. Decoded RFC 2047 Date injecting a fake Message-ID line when no real outer header exists.
    let encoded_date =
        b64.encode("Thu, 17 Dec 2026 17:00:00 +0000\nMessage-ID: <unrelated@example.invalid>");
    write_eml(
        &mail_root,
        "decoded-date.eml",
        &[
            "From: sender@example.org",
            "Subject: Synthetic",
            &format!("Date: =?UTF-8?B?{encoded_date}?="),
        ],
        "Pyrite",
    );

    // 4. Malformed, duplicate, and inner-subpart Message-IDs must all yield None.
    write_eml(
        &mail_root,
        "malformed.eml",
        &[
            "From: sender@example.org",
            "Subject: Malformed",
            "Message-ID: <foo@@>",
        ],
        "Tourmaline",
    );
    write_eml(
        &mail_root,
        "duplicate.eml",
        &[
            "From: sender@example.org",
            "Subject: Duplicate",
            "Message-ID: <first@example.org>",
            "Message-ID: <second@example.org>",
        ],
        "Beryl",
    );
    let forwarded_body = "\
--b\r\n\
Content-Type: text/plain\r\n\r\n\
Spinel outer note\r\n\
--b\r\n\
Content-Type: message/rfc822\r\n\r\n\
From: nested@example.org\r\n\
Message-ID: <inner@example.org>\r\n\r\n\
Inner body\r\n\
--b--\r\n";
    write_eml(
        &mail_root,
        "forwarded.eml",
        &[
            "From: sender@example.org",
            "Subject: Forwarded",
            "Content-Type: multipart/mixed; boundary=b",
        ],
        forwarded_body,
    );

    // 5. Cloud-only partial message with intact outer Message-ID.
    fs::write(
        mail_root.join("partial.partial.emlx"),
        b"From: sender@example.org\r\nSubject: JasperPartial\r\nMessage-ID: <partial-7@example.org>\r\n\r\n",
    )
    .unwrap();

    // 6. Message with embedded image attachment: message gets message_id, attachment does not.
    let png_b64 = b64.encode(
        b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR\x00\x00\x00\x01\x00\x00\x00\x01\x08\x02\x00\x00\x00\x90wS\xde\x00\x00\x00\x0cIDATx\x9cc\xf8\xcf\xc0\x00\x00\x03\x01\x01\x00\x18\xdd\x8d\xb0\x00\x00\x00\x00IEND\xaeB`\x82",
    );
    let with_att_body = format!(
        "--att\r\nContent-Type: text/plain\r\n\r\nGarnet body\r\n\
         --att\r\nContent-Type: image/png; name=\"chip.png\"\r\nContent-Disposition: attachment; filename=\"chip.png\"\r\nContent-Transfer-Encoding: base64\r\n\r\n{png_b64}\r\n--att--\r\n"
    );
    write_eml(
        &mail_root,
        "with-att.eml",
        &[
            "From: sender@example.org",
            "Subject: With Attachment",
            "Message-ID: <with-att@example.org>",
            "Content-Type: multipart/mixed; boundary=att",
        ],
        &with_att_body,
    );

    let db_path = tmp.path().join("catalog.sqlite");
    let mut catalog = Catalog::open(&db_path).unwrap();
    let source = catalog
        .register_source(
            SourceKind::AppleMail,
            mail_root.to_str().unwrap(),
            Some("mail"),
        )
        .unwrap();
    let report = catalog
        .sync_source(&source.name, &InterpreterSuite::native())
        .unwrap();
    assert!(report.errors.is_empty(), "{:?}", report.errors);

    let peek_for = |cat: &Catalog, token: &str| {
        let hits = cat.search(&SearchQuery::new(token)).unwrap();
        assert_eq!(hits.len(), 1, "expected 1 hit for {token}, got {hits:?}");
        cat.peek(&PeekRequest::new(&hits[0].locator).with_max_chars(1000))
            .unwrap()
    };

    // Long message: truncated excerpt, canonical message_id preserved.
    let long_peek = peek_for(&catalog, "Hematite");
    assert!(long_peek.excerpts.iter().any(|e| e.truncated));
    assert_eq!(
        long_peek.message_id.as_deref(),
        Some("<long-42@example.org>")
    );

    // Decoded Subject: real outer Message-ID wins, and rendered text has no spoofed header line.
    let subj_peek = peek_for(&catalog, "Dunite");
    assert_eq!(
        subj_peek.message_id.as_deref(),
        Some("<actual@example.org>")
    );
    for excerpt in &subj_peek.excerpts {
        assert!(
            !excerpt
                .text
                .lines()
                .any(|line| line.starts_with("Message-ID: <wrong@")),
            "spoofed Message-ID line leaked into rendered text:\n{}",
            excerpt.text
        );
    }

    // Decoded Date: no real Message-ID -> None, and no spoofed header line in rendered text.
    let date_peek = peek_for(&catalog, "Pyrite");
    assert_eq!(date_peek.message_id, None);
    for excerpt in &date_peek.excerpts {
        assert!(
            !excerpt
                .text
                .lines()
                .any(|line| line.starts_with("Message-ID:")),
            "spoofed Message-ID line leaked into rendered text:\n{}",
            excerpt.text
        );
    }

    // Malformed, duplicate, forwarded inner subpart -> None.
    assert_eq!(peek_for(&catalog, "Tourmaline").message_id, None);
    assert_eq!(peek_for(&catalog, "Beryl").message_id, None);
    assert_eq!(peek_for(&catalog, "Spinel").message_id, None);

    // Partial cloud-only message -> intact outer Message-ID preserved.
    let partial_peek = peek_for(&catalog, "JasperPartial");
    assert_eq!(
        partial_peek.message_id.as_deref(),
        Some("<partial-7@example.org>")
    );

    // Embedded attachment: message has message_id, attachment does not.
    let garnet_msg = peek_for(&catalog, "Garnet");
    assert_eq!(
        garnet_msg.message_id.as_deref(),
        Some("<with-att@example.org>")
    );
    let att_hits = catalog.search(&SearchQuery::new("chip.png")).unwrap();
    assert_eq!(att_hits.len(), 1);
    assert!(att_hits[0].locator.contains("/att/"));
    let att_peek = catalog
        .peek(&PeekRequest::new(&att_hits[0].locator))
        .unwrap();
    assert_eq!(att_peek.message_id, None);

    // CLI human + JSON output and MCP `peek` all expose `message_id`.
    let eidx = env!("CARGO_BIN_EXE_eidx");
    let human = Command::new(eidx)
        .args([
            "--catalog",
            db_path.to_str().unwrap(),
            "peek",
            &long_peek.locator,
        ])
        .env("EIDX_QUERY_LOG", "0")
        .output()
        .unwrap();
    assert!(
        human.status.success(),
        "{}",
        String::from_utf8_lossy(&human.stderr)
    );
    let human_stdout = String::from_utf8_lossy(&human.stdout);
    assert!(
        human_stdout.contains("message_id: <long-42@example.org>"),
        "expected message_id in human peek output:\n{human_stdout}"
    );

    let json_out = Command::new(eidx)
        .args([
            "--json",
            "--catalog",
            db_path.to_str().unwrap(),
            "peek",
            &long_peek.locator,
        ])
        .env("EIDX_QUERY_LOG", "0")
        .output()
        .unwrap();
    assert!(json_out.status.success());
    let parsed_json: Value = serde_json::from_slice(&json_out.stdout).unwrap();
    assert_eq!(parsed_json["message_id"], "<long-42@example.org>");

    // Non-Message-ID Mail item omits `message_id` cleanly in JSON.
    let no_id_json = Command::new(eidx)
        .args([
            "--json",
            "--catalog",
            db_path.to_str().unwrap(),
            "peek",
            &date_peek.locator,
        ])
        .env("EIDX_QUERY_LOG", "0")
        .output()
        .unwrap();
    assert!(no_id_json.status.success());
    let parsed_no_id: Value = serde_json::from_slice(&no_id_json.stdout).unwrap();
    assert!(parsed_no_id.get("message_id").is_none());

    // MCP `peek` (including `views: ["metadata"]`) exposes `message_id`.
    let mut mcp = McpServer::new(Catalog::open_readonly(&db_path).unwrap());
    let mcp_req = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {
            "name": "peek",
            "arguments": {
                "locator": long_peek.locator,
                "views": ["metadata"]
            }
        }
    });
    let mcp_resp = mcp.handle_message(&mcp_req).unwrap();
    let mcp_text = mcp_resp["result"]["content"][0]["text"].as_str().unwrap();
    let mcp_payload: Value = serde_json::from_str(mcp_text).unwrap();
    assert_eq!(mcp_payload["message_id"], "<long-42@example.org>");

    // Deleting a Mail message marks it stale and clears stored `message_id` from Peek.
    fs::remove_file(mail_root.join("long.eml")).unwrap();
    let stale_report = catalog
        .sync_source(&source.name, &InterpreterSuite::native())
        .unwrap();
    assert_eq!(stale_report.marked_stale, 1);
    let stale_peek = catalog
        .peek(&PeekRequest::new(&long_peek.locator).with_view(PeekView::Metadata))
        .unwrap();
    assert_eq!(stale_peek.message_id, None);
}

#[test]
fn v6_catalog_stays_readable_readonly_and_backfills_message_id_without_rerunning_interpreters() {
    let tmp = TempDir::new().unwrap();
    let mail_root = tmp.path().join("mail");
    fs::create_dir_all(&mail_root).unwrap();
    write_eml(
        &mail_root,
        "note.eml",
        &[
            "From: alice@example.org",
            "Subject: Quarterly Plan",
            "Message-ID: <qplan-9@example.org>",
        ],
        "Malachite quarterly summary",
    );

    let db_path = tmp.path().join("catalog.sqlite");
    let mut catalog = Catalog::open(&db_path).unwrap();
    let source = catalog
        .register_source(
            SourceKind::AppleMail,
            mail_root.to_str().unwrap(),
            Some("mail"),
        )
        .unwrap();
    catalog
        .sync_source(&source.name, &InterpreterSuite::native())
        .unwrap();
    let locator = catalog
        .search(&SearchQuery::new("Malachite"))
        .unwrap()
        .remove(0)
        .locator;
    drop(catalog);

    // Downgrade DB to v6 (no `mail_metadata` table) and snapshot interpretation + stage rows.
    let raw = Connection::open(&db_path).unwrap();
    raw.execute_batch("DROP TABLE mail_metadata; PRAGMA user_version = 6;")
        .unwrap();
    let before_interps: Vec<(i64, String, i64)> = raw
        .prepare("SELECT id, kind, created_at_ms FROM interpretations ORDER BY id")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    assert!(!before_interps.is_empty());
    let before_runs: Vec<(i64, String, i64)> = raw
        .prepare(
            "SELECT item_id, stage, updated_at_ms FROM interpreter_runs ORDER BY item_id, stage",
        )
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    drop(raw);

    // Read-only Peek against un-migrated v6 Catalog must succeed with message_id: None.
    let ro = Catalog::open_readonly(&db_path).unwrap();
    let v6_peek = ro.peek(&PeekRequest::new(&locator)).unwrap();
    assert_eq!(v6_peek.message_id, None);
    drop(ro);

    // Opening read-write migrates v6 -> v7, and normal Sync backfills message_id without re-running stages.
    let mut upgraded = Catalog::open(&db_path).unwrap();
    let report = upgraded
        .sync_source(&source.name, &InterpreterSuite::native())
        .unwrap();
    assert_eq!(report.indexed, 0);
    assert_eq!(report.updated, 0);
    assert_eq!(report.skipped, 1);

    let after_peek = upgraded.peek(&PeekRequest::new(&locator)).unwrap();
    assert_eq!(
        after_peek.message_id.as_deref(),
        Some("<qplan-9@example.org>")
    );
    drop(upgraded);

    let raw = Connection::open(&db_path).unwrap();
    let uv: i64 = raw
        .pragma_query_value(None, "user_version", |r| r.get(0))
        .unwrap();
    assert_eq!(uv, 7);
    let after_interps: Vec<(i64, String, i64)> = raw
        .prepare("SELECT id, kind, created_at_ms FROM interpretations ORDER BY id")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    assert_eq!(before_interps, after_interps);
    let after_runs: Vec<(i64, String, i64)> = raw
        .prepare(
            "SELECT item_id, stage, updated_at_ms FROM interpreter_runs ORDER BY item_id, stage",
        )
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    assert_eq!(before_runs, after_runs);
}

#[test]
fn peer_peek_rejects_malformed_or_non_mail_message_id_from_untrusted_peer() {
    let tmp = TempDir::new().unwrap();
    let catalog_path = tmp.path().join("local.sqlite");
    let catalog = Catalog::open(&catalog_path).unwrap();

    // Serve scripted responses on loopback for three bad peer payloads and one valid Mail payload.
    let responses = [
        // 1. Valid active Mail message -> accepted.
        json!({
            "item_id": 1,
            "locator": "mail://root123/msg/ok.eml",
            "relative_path": "Inbox/ok.txt",
            "source_name": "mail",
            "media_kind": "text",
            "status": "active",
            "size_bytes": 12,
            "modified_ms": 0,
            "message_id": "<ok-1@example.org>",
            "excerpts": []
        }),
        // 2. Malformed Message-ID -> rejected.
        json!({
            "item_id": 2,
            "locator": "mail://root123/msg/bad.eml",
            "relative_path": "Inbox/bad.txt",
            "source_name": "mail",
            "media_kind": "text",
            "status": "active",
            "size_bytes": 12,
            "modified_ms": 0,
            "message_id": "<foo@@>",
            "excerpts": []
        }),
        // 3. Non-Mail locator carrying message_id -> rejected.
        json!({
            "item_id": 3,
            "locator": "/tmp/note.txt",
            "relative_path": "note.txt",
            "source_name": "docs",
            "media_kind": "text",
            "status": "active",
            "size_bytes": 12,
            "modified_ms": 0,
            "message_id": "<spoof@example.org>",
            "excerpts": []
        }),
        // 4. Stale Mail item leaking message_id -> rejected.
        json!({
            "item_id": 4,
            "locator": "mail://root123/msg/stale.eml",
            "relative_path": "Inbox/stale.txt",
            "source_name": "mail",
            "media_kind": "text",
            "status": "stale",
            "size_bytes": 12,
            "modified_ms": 0,
            "message_id": "<retracted@example.org>",
            "excerpts": []
        }),
    ];

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let payloads: Vec<String> = responses.iter().map(|v| v.to_string()).collect();
    let server = thread::spawn(move || {
        for body in payloads {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0u8; 4096];
            let _ = stream.read(&mut buf);
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            stream.write_all(resp.as_bytes()).unwrap();
        }
    });

    peer::Registry::beside(&catalog_path)
        .add("desk", &format!("http://{addr}"), None, None, true)
        .unwrap();

    let ok = peer::peek(
        &catalog,
        &PeekRequest::new("peer://desk/mail://root123/msg/ok.eml"),
    )
    .unwrap();
    assert_eq!(ok.message_id.as_deref(), Some("<ok-1@example.org>"));
    assert_eq!(ok.locator, "peer://desk/mail://root123/msg/ok.eml");

    for bad_locator in [
        "peer://desk/mail://root123/msg/bad.eml",
        "peer://desk//tmp/note.txt",
        "peer://desk/mail://root123/msg/stale.eml",
    ] {
        let err = peer::peek(&catalog, &PeekRequest::new(bad_locator)).unwrap_err();
        assert!(
            err.to_string().contains("invalid peer preview"),
            "expected invalid peer preview for {bad_locator}, got: {err}"
        );
    }

    server.join().unwrap();
}
