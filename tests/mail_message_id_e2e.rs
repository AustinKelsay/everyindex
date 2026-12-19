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

    // 5. Cloud-only partial messages: complete header block gets ID on .emlx,
    //    mid-header truncation and framed .eml both get None.
    let framed_payload = b"From: sender@example.org\r\nSubject: JasperPartial\r\nMessage-ID: <partial-7@example.org>\r\n\r\n";
    let mut framed_bytes = format!("{}\n", framed_payload.len() + 100).into_bytes();
    framed_bytes.extend_from_slice(framed_payload);
    fs::write(mail_root.join("partial.partial.emlx"), &framed_bytes).unwrap();
    let framed_eml_payload = b"From: sender@example.org\r\nSubject: FramedEml\r\nMessage-ID: <framed-eml@example.org>\r\n\r\nMoonstone\r\n";
    let mut framed_eml_bytes = format!("{}\n", framed_eml_payload.len()).into_bytes();
    framed_eml_bytes.extend_from_slice(framed_eml_payload);
    fs::write(mail_root.join("framed.eml"), framed_eml_bytes).unwrap();
    fs::write(
        mail_root.join("truncated-hdr.partial.emlx"),
        b"9999\nFrom: sender@example.org\r\nSubject: MidHeaderCut\r\nMessage-ID: <cut@example.org>",
    )
    .unwrap();

    // 5b. Unreliable outer headers: colonless prefix line, obsolete whitespace-before-colon duplicate,
    //     bare-LF folding, oversized CFWS, and decoded TAB control flattening + valid literal IDs.
    fs::write(
        mail_root.join("body-prefix.eml"),
        b"From: sender@example.org\r\nSubject: ColonlessPrefix\r\nBody begins here\r\nMessage-ID: <body@example.org>\r\n\r\nAgate\r\n",
    )
    .unwrap();
    write_eml(
        &mail_root,
        "obs-dup.eml",
        &[
            "From: sender@example.org",
            "Subject: ObsDup",
            "Message-ID: <first@example.org>",
            "Message-ID : <second@example.org>",
        ],
        "Chalcedony",
    );
    write_eml(
        &mail_root,
        "literal-angle.eml",
        &[
            "From: sender@example.org",
            "Subject: LiteralAngle",
            "Message-ID: <x@[a>b]>",
        ],
        "Peridot",
    );
    write_eml(
        &mail_root,
        "empty-literal.eml",
        &[
            "From: sender@example.org",
            "Subject: EmptyLiteral",
            "Message-ID: <x@[]>",
        ],
        "Zircon",
    );
    let tab_subject = b64.encode("Before\tAfter");
    write_eml(
        &mail_root,
        "tab.eml",
        &[
            "From: sender@example.org",
            &format!("Subject: =?UTF-8?B?{tab_subject}?="),
            "Message-ID: <tab@example.org>",
        ],
        "Onyx",
    );

    // 5c. Mail shard `Attachments/42/1/forwarded.eml` must NOT be indexed as a `msg/` Item.
    fs::create_dir_all(mail_root.join("Inbox.mbox/Messages")).unwrap();
    fs::create_dir_all(mail_root.join("Inbox.mbox/Attachments/42/1")).unwrap();
    let shard_outer = b"From: sender@example.org\r\nSubject: ShardOuter\r\nMessage-ID: <shard-outer@example.org>\r\n\r\nCitrine\r\n";
    let mut shard_bytes = format!("{}\n", shard_outer.len()).into_bytes();
    shard_bytes.extend_from_slice(shard_outer);
    fs::write(mail_root.join("Inbox.mbox/Messages/42.emlx"), shard_bytes).unwrap();
    write_eml(
        &mail_root.join("Inbox.mbox/Attachments/42/1"),
        "forwarded.eml",
        &[
            "From: sender@example.org",
            "Subject: ShardForwarded",
            "Message-ID: <shard-forwarded@example.org>",
        ],
        "KunziteForwardedAttachment",
    );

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

    // Partial cloud-only message: complete header block preserved on .emlx, mid-header cut & framed .eml rejected.
    let partial_peek = peek_for(&catalog, "JasperPartial");
    assert_eq!(
        partial_peek.message_id.as_deref(),
        Some("<partial-7@example.org>")
    );
    assert_eq!(peek_for(&catalog, "MidHeaderCut").message_id, None);
    assert_eq!(peek_for(&catalog, "Moonstone").message_id, None);

    // Unreliable outer headers rejected, valid RFC 5322 literals accepted, decoded tab flattened.
    assert_eq!(peek_for(&catalog, "Agate").message_id, None);
    assert_eq!(peek_for(&catalog, "Chalcedony").message_id, None);
    assert_eq!(
        peek_for(&catalog, "Peridot").message_id.as_deref(),
        Some("<x@[a>b]>")
    );
    assert_eq!(
        peek_for(&catalog, "Zircon").message_id.as_deref(),
        Some("<x@[]>")
    );
    let tab_peek = peek_for(&catalog, "Onyx");
    assert_eq!(tab_peek.message_id.as_deref(), Some("<tab@example.org>"));
    assert!(tab_peek.excerpts[0].text.contains("Subject: Before After"));
    assert!(!tab_peek.excerpts[0].text.contains('\t'));

    // Shard outer message gets its ID; downloaded `.eml` under `Attachments/` is not indexed as `msg/`.
    assert_eq!(
        peek_for(&catalog, "Citrine").message_id.as_deref(),
        Some("<shard-outer@example.org>")
    );
    assert!(
        catalog
            .search(&SearchQuery::new("KunziteForwardedAttachment"))
            .unwrap()
            .is_empty()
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
fn v6_catalog_with_decoded_controls_backfills_without_rewriting_interpretations_and_idle_sync_writes_zero_rows()
 {
    let tmp = TempDir::new().unwrap();
    let mail_root = tmp.path().join("mail");
    fs::create_dir_all(&mail_root).unwrap();
    let b64 = base64::engine::general_purpose::STANDARD;
    let encoded_subject = b64.encode("Order\nMessage-ID: <decoded@example.org>");
    write_eml(
        &mail_root,
        "legacy.eml",
        &[
            "From: alice@example.org",
            "Date: Thu, 17 Dec 2026 17:00:00 +0000",
            &format!("Subject: =?UTF-8?B?{encoded_subject}?="),
            "Message-ID: <qplan-9@example.org>",
        ],
        "Malachite quarterly summary",
    );
    let encoded_date =
        b64.encode("Thu, 17 Dec 2026 17:00:00 +0000\nMessage-ID: <unrelated@example.org>");
    write_eml(
        &mail_root,
        "legacy-date.eml",
        &[
            "From: alice@example.org",
            "Subject: LegacyDate",
            &format!("Date: =?UTF-8?B?{encoded_date}?="),
        ],
        "Rhodonite date summary",
    );
    let encoded_trimmed_date = b64.encode("Thu, 17 Dec 2026 17:00:00 +0000\n");
    write_eml(
        &mail_root,
        "legacy-trimmed-date.eml",
        &[
            "From: alice@example.org",
            "Subject: LegacyTrimmedDate",
            &format!("Date: =?UTF-8?B?{encoded_trimmed_date}?="),
            "Message-ID: <trimmed-date@example.org>",
        ],
        "Sardonyx date summary",
    );
    let encoded_double_break_date =
        b64.encode("Thu, 17 Dec 2026 17:00:00 +0000\n\nMessage-ID: <double-break@example.org>");
    write_eml(
        &mail_root,
        "legacy-double-break.eml",
        &[
            "From: alice@example.org",
            "Subject: LegacyDoubleBreak",
            &format!("Date: =?UTF-8?B?{encoded_double_break_date}?="),
        ],
        "Lapis double break summary",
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
    let date_locator = catalog
        .search(&SearchQuery::new("Rhodonite"))
        .unwrap()
        .remove(0)
        .locator;
    let trimmed_date_locator = catalog
        .search(&SearchQuery::new("Sardonyx"))
        .unwrap()
        .remove(0)
        .locator;
    let double_break_locator = catalog
        .search(&SearchQuery::new("Lapis"))
        .unwrap()
        .remove(0)
        .locator;
    drop(catalog);

    // Simulate an actual v6 Catalog built before header sanitization (raw `\n` in Subject/Date +
    // legacy content_hash + modified_ns=0 on unparsed Date + no `mail_metadata` tables).
    let legacy_text = "Mailbox: Mail\nSubject: Order\nMessage-ID: <decoded@example.org>\nFrom: alice@example.org\nDate: Thu, 17 Dec 2026 17:00:00 +0000\nMessage-ID: <qplan-9@example.org>\n\nMalachite quarterly summary\n";
    let legacy_date_text = "Mailbox: Mail\nSubject: LegacyDate\nFrom: alice@example.org\nDate: Thu, 17 Dec 2026 17:00:00 +0000\nMessage-ID: <unrelated@example.org>\n\nRhodonite date summary\n";
    let legacy_trimmed_text = "Mailbox: Mail\nSubject: LegacyTrimmedDate\nFrom: alice@example.org\nDate: Thu, 17 Dec 2026 17:00:00 +0000\n\nMessage-ID: <trimmed-date@example.org>\n\nSardonyx date summary\n";
    let legacy_double_break_text = "Mailbox: Mail\nSubject: LegacyDoubleBreak\nFrom: alice@example.org\nDate: Thu, 17 Dec 2026 17:00:00 +0000\n\nMessage-ID: <double-break@example.org>\n\nLapis double break summary\n";
    let raw = Connection::open(&db_path).unwrap();
    for (loc, text, reset_mtime) in [
        (&locator, legacy_text, false),
        (&date_locator, legacy_date_text, true),
        (&trimmed_date_locator, legacy_trimmed_text, true),
        (&double_break_locator, legacy_double_break_text, true),
    ] {
        let hash = everyindex::connector::LocalFolderConnector::hash_str(text);
        if reset_mtime {
            raw.execute(
                "UPDATE items SET size_bytes = ?1, modified_ns = 0, content_hash = ?2 WHERE locator = ?3",
                rusqlite::params![text.len() as i64, hash, loc],
            )
            .unwrap();
        } else {
            raw.execute(
                "UPDATE items SET size_bytes = ?1, content_hash = ?2 WHERE locator = ?3",
                rusqlite::params![text.len() as i64, hash, loc],
            )
            .unwrap();
        }
        raw.execute(
            "UPDATE interpretations SET content = ?1
             WHERE kind = 'text' AND item_id = (SELECT id FROM items WHERE locator = ?2)",
            rusqlite::params![text, loc],
        )
        .unwrap();
    }
    raw.execute_batch(
        "DROP TABLE mail_metadata; DROP TABLE mail_metadata_coverage; PRAGMA user_version = 6;",
    )
    .unwrap();
    let before_interps: Vec<(i64, String, String, i64)> = raw
        .prepare("SELECT id, kind, content, created_at_ms FROM interpretations ORDER BY id")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    assert!(!before_interps.is_empty());
    drop(raw);

    // Read-only Peek against un-migrated v6 Catalog succeeds with message_id: None and sanitized view
    // for BOTH decoded Subject and decoded Date (no synthetic standalone Message-ID: line).
    let ro = Catalog::open_readonly(&db_path).unwrap();
    let v6_peek = ro.peek(&PeekRequest::new(&locator)).unwrap();
    assert_eq!(v6_peek.message_id, None);
    assert!(
        v6_peek.excerpts[0]
            .text
            .contains("Subject: Order Message-ID: <decoded@example.org>")
    );
    let v6_date_peek = ro.peek(&PeekRequest::new(&date_locator)).unwrap();
    assert_eq!(v6_date_peek.message_id, None);
    assert!(
        !v6_date_peek.excerpts[0]
            .text
            .lines()
            .any(|line| line.starts_with("Message-ID:")),
        "synthetic Date Message-ID survived read-only v6 Peek:\n{}",
        v6_date_peek.excerpts[0].text
    );
    let v6_double_peek = ro.peek(&PeekRequest::new(&double_break_locator)).unwrap();
    assert_eq!(v6_double_peek.message_id, None);
    assert!(
        !v6_double_peek.excerpts[0]
            .text
            .lines()
            .any(|line| line.starts_with("Message-ID:")),
        "double-break Date Message-ID survived read-only v6 Peek:\n{}",
        v6_double_peek.excerpts[0].text
    );
    drop(ro);

    // Opening read-write migrates v6 -> v7, and normal Sync backfills message_id without replacing interpretations.
    let mut upgraded = Catalog::open(&db_path).unwrap();
    let report = upgraded
        .sync_source(&source.name, &InterpreterSuite::native())
        .unwrap();
    assert_eq!(report.indexed, 0);
    assert_eq!(report.updated, 0);
    assert_eq!(report.skipped, 4);

    let after_peek = upgraded.peek(&PeekRequest::new(&locator)).unwrap();
    assert_eq!(
        after_peek.message_id.as_deref(),
        Some("<qplan-9@example.org>")
    );
    assert!(
        !after_peek.excerpts[0]
            .text
            .lines()
            .any(|line| line == "Message-ID: <decoded@example.org>")
    );
    let after_date_peek = upgraded.peek(&PeekRequest::new(&date_locator)).unwrap();
    assert_eq!(after_date_peek.message_id, None);
    assert!(
        !after_date_peek.excerpts[0]
            .text
            .lines()
            .any(|line| line.starts_with("Message-ID:")),
        "synthetic Date Message-ID survived v7 Peek:\n{}",
        after_date_peek.excerpts[0].text
    );
    let after_trimmed_peek = upgraded
        .peek(&PeekRequest::new(&trimmed_date_locator))
        .unwrap();
    assert_eq!(
        after_trimmed_peek.message_id.as_deref(),
        Some("<trimmed-date@example.org>")
    );
    let after_double_peek = upgraded
        .peek(&PeekRequest::new(&double_break_locator))
        .unwrap();
    assert_eq!(after_double_peek.message_id, None);
    assert!(
        !after_double_peek.excerpts[0]
            .text
            .lines()
            .any(|line| line.starts_with("Message-ID:")),
        "double-break Date Message-ID survived v7 Peek:\n{}",
        after_double_peek.excerpts[0].text
    );
    drop(upgraded);

    // Verify an early v7 Catalog lacking `mail_metadata_coverage` self-heals on open + Sync (S9).
    let raw = Connection::open(&db_path).unwrap();
    raw.execute_batch("DROP TABLE mail_metadata_coverage;")
        .unwrap();
    drop(raw);
    let mut healed = Catalog::open(&db_path).unwrap();
    let healed_report = healed
        .sync_source(&source.name, &InterpreterSuite::native())
        .unwrap();
    assert_eq!(healed_report.indexed, 0);
    assert_eq!(healed_report.updated, 0);
    assert_eq!(healed_report.skipped, 4);
    drop(healed);

    let raw = Connection::open(&db_path).unwrap();
    let uv: i64 = raw
        .pragma_query_value(None, "user_version", |r| r.get(0))
        .unwrap();
    assert_eq!(uv, everyindex::catalog::CURRENT_SCHEMA_VERSION);
    let after_interps: Vec<(i64, String, String, i64)> = raw
        .prepare("SELECT id, kind, content, created_at_ms FROM interpretations ORDER BY id")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    assert_eq!(before_interps, after_interps);

    // Attach write-audit triggers across Catalog tables and confirm a subsequent idle Sync writes 0 rows.
    raw.execute_batch("CREATE TABLE review_writes (target TEXT, action TEXT);")
        .unwrap();
    for table in [
        "items",
        "sources",
        "mail_metadata",
        "mail_metadata_coverage",
        "interpretations",
        "interpreter_runs",
        "item_participants",
    ] {
        for op in ["INSERT", "UPDATE", "DELETE"] {
            raw.execute_batch(&format!(
                "CREATE TRIGGER review_{table}_{op} AFTER {op} ON {table} \
                 BEGIN INSERT INTO review_writes VALUES ('{table}', '{op}'); END;"
            ))
            .unwrap();
        }
    }
    drop(raw);

    let mut idle_cat = Catalog::open(&db_path).unwrap();
    let idle_report = idle_cat
        .sync_source(&source.name, &InterpreterSuite::native())
        .unwrap();
    assert_eq!(idle_report.indexed, 0);
    assert_eq!(idle_report.updated, 0);
    assert_eq!(idle_report.skipped, 4);
    drop(idle_cat);

    let raw = Connection::open(&db_path).unwrap();
    let write_count: i64 = raw
        .query_row("SELECT COUNT(*) FROM review_writes", [], |r| r.get(0))
        .unwrap();
    assert_eq!(
        write_count, 0,
        "idle Mail Sync must perform zero SQLite writes"
    );
}

#[test]
fn peer_peek_rejects_malformed_or_non_mail_message_id_from_untrusted_peer() {
    let tmp = TempDir::new().unwrap();
    let catalog_path = tmp.path().join("local.sqlite");
    let catalog = Catalog::open(&catalog_path).unwrap();

    // Serve scripted responses on loopback for three bad peer payloads and one valid Mail payload.
    let responses = vec![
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
        })
        .to_string(),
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
        })
        .to_string(),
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
        })
        .to_string(),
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
        })
        .to_string(),
        // 5. Impossible Mail extension -> rejected.
        json!({
            "item_id": 5,
            "locator": "mail://root123/msg/not-a-message.txt",
            "relative_path": "Inbox/not-a-message.txt",
            "source_name": "mail",
            "media_kind": "text",
            "status": "active",
            "size_bytes": 12,
            "modified_ms": 0,
            "message_id": "<ok-1@example.org>",
            "excerpts": []
        })
        .to_string(),
        // 6. Traversal in Mail locator -> rejected.
        json!({
            "item_id": 6,
            "locator": "mail://root123/msg/../side/image.png",
            "relative_path": "image.png",
            "source_name": "mail",
            "media_kind": "image",
            "status": "active",
            "size_bytes": 12,
            "modified_ms": 0,
            "message_id": "<ok-1@example.org>",
            "excerpts": []
        })
        .to_string(),
        // 7. Substituted msg/ locator in response to an att/ request -> rejected.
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
        })
        .to_string(),
        // 8. Non-string message_id JSON type -> rejected with "invalid peer preview".
        json!({
            "item_id": 8,
            "locator": "mail://root123/msg/numeric.eml",
            "relative_path": "Inbox/numeric.txt",
            "source_name": "mail",
            "media_kind": "text",
            "status": "active",
            "size_bytes": 12,
            "modified_ms": 0,
            "message_id": 42,
            "excerpts": []
        })
        .to_string(),
        // 9. Substituted Item using forged segment.timestamp_locator -> rejected.
        json!({
            "item_id": 9,
            "locator": "mail://root123/msg/ok.eml",
            "relative_path": "Inbox/ok.txt",
            "source_name": "mail",
            "media_kind": "text",
            "status": "active",
            "size_bytes": 12,
            "modified_ms": 0,
            "message_id": "<ok-1@example.org>",
            "segment": {
                "id": 1,
                "segment_index": 0,
                "start_ms": 0,
                "end_ms": 1000,
                "timestamp_locator": "mail://root123/att/ok.eml#1"
            },
            "excerpts": []
        })
        .to_string(),
        // 10. Duplicate JSON `message_id` keys -> rejected by typed deserialization.
        r#"{"item_id":10,"locator":"mail://root123/msg/dup.eml","relative_path":"Inbox/dup.txt","source_name":"mail","media_kind":"text","status":"active","size_bytes":12,"modified_ms":0,"message_id":42,"message_id":"<ok-1@example.org>","excerpts":[]}"#.to_string(),
        // 11. Valid `peer://desk/item:1` lookup -> accepted when item_id matches.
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
        })
        .to_string(),
        // 12. Symlink filesystem path resolving to canonical path -> accepted.
        json!({
            "item_id": 12,
            "locator": "/private/tmp/files/plain.txt",
            "relative_path": "plain.txt",
            "source_name": "files",
            "media_kind": "text",
            "status": "active",
            "size_bytes": 18,
            "modified_ms": 0,
            "excerpts": []
        })
        .to_string(),
        // 13. Explicit `segment_id` overriding `#0-1000` range -> accepted.
        json!({
            "item_id": 12,
            "locator": "/private/tmp/files/plain.txt",
            "relative_path": "plain.txt",
            "source_name": "files",
            "media_kind": "text",
            "status": "active",
            "size_bytes": 18,
            "modified_ms": 0,
            "segment": {
                "id": 99,
                "segment_index": 1,
                "start_ms": 1000,
                "end_ms": 2000,
                "timestamp_locator": "/private/tmp/files/plain.txt#1000-2000"
            },
            "excerpts": []
        })
        .to_string(),
    ];

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let payloads: Vec<String> = responses;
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
        "peer://desk/mail://root123/msg/not-a-message.txt",
        "peer://desk/mail://root123/msg/../side/image.png",
        "peer://desk/mail://root123/att/ok.eml#1",
        "peer://desk/mail://root123/msg/numeric.eml",
        "peer://desk/mail://root123/att/ok.eml#1",
    ] {
        let err = peer::peek(&catalog, &PeekRequest::new(bad_locator)).unwrap_err();
        assert!(
            err.to_string().contains("invalid peer preview"),
            "expected invalid peer preview for {bad_locator}, got: {err}"
        );
    }

    // Duplicate JSON `message_id` key must be rejected by serde.
    let dup_err = peer::peek(
        &catalog,
        &PeekRequest::new("peer://desk/mail://root123/msg/dup.eml"),
    )
    .unwrap_err();
    assert!(
        dup_err.to_string().contains("invalid"),
        "expected duplicate JSON key rejection, got: {dup_err}"
    );

    // Valid `peer://desk/item:1` lookup succeeds and preserves verified message_id.
    let by_item_id = peer::peek(&catalog, &PeekRequest::new("peer://desk/item:1")).unwrap();
    assert_eq!(by_item_id.item_id, 1);
    assert_eq!(by_item_id.message_id.as_deref(), Some("<ok-1@example.org>"));
    assert_eq!(by_item_id.locator, "peer://desk/mail://root123/msg/ok.eml");

    // Canonical symlink path resolution on a peer succeeds.
    let canonical = peer::peek(&catalog, &PeekRequest::new("peer://desk//tmp/alias.txt")).unwrap();
    assert_eq!(canonical.item_id, 12);
    assert_eq!(
        canonical.locator,
        "peer://desk//private/tmp/files/plain.txt"
    );

    // Explicit `segment_id` takes precedence over `#0-1000` range, matching server semantics.
    let explicit_seg = peer::peek(
        &catalog,
        &PeekRequest::new("peer://desk//private/tmp/files/plain.txt#0-1000").with_segment_id(99),
    )
    .unwrap();
    assert_eq!(explicit_seg.segment.as_ref().unwrap().id, 99);
    assert_eq!(
        explicit_seg.segment.as_ref().unwrap().timestamp_locator,
        "peer://desk//private/tmp/files/plain.txt#1000-2000"
    );

    server.join().unwrap();
}

#[test]
fn mail_peek_preserves_header_like_bodies_and_handles_multi_blank_legacy_dates_and_colon_paths() {
    // 1. Ordinary email whose body starts with `To:` keeps paragraph breaks untouched (S10).
    let tmp = TempDir::new().unwrap();
    let mail_root = tmp.path().join("mail");
    fs::create_dir_all(&mail_root).unwrap();
    let body_to = "To: the testing team\nAzurite is ready.\n\nPlease review it.";
    write_eml(
        &mail_root,
        "body-to.eml",
        &["From: alice@example.org", "Subject: Rehearsal"],
        body_to,
    );
    // 2. Ordinary email whose body quotes the verified outer Message-ID keeps both untouched (S10).
    let body_quote =
        "Beryl mail details:\nMessage-ID: <outer-body@example.org>\n\nPlease review it.";
    write_eml(
        &mail_root,
        "body-quote.eml",
        &[
            "From: alice@example.org",
            "Subject: Rehearsal",
            "Message-ID: <outer-body@example.org>",
        ],
        body_quote,
    );
    // 3. Legacy decoded Date with 4 consecutive newlines before synthetic Message-ID (S2).
    let quad_date =
        "Thu, 17 Dec 2026 17:00:00 +0000\n\n\n\nMessage-ID: <synthetic-quad@example.org>";
    let encoded_quad = base64::engine::general_purpose::STANDARD.encode(quad_date);
    write_eml(
        &mail_root,
        "quad-break.eml",
        &[
            "Subject: QuadBreak",
            "From: alice@example.org",
            &format!("Date: =?UTF-8?B?{encoded_quad}?="),
        ],
        "Spodumene quad check",
    );

    let db_path = tmp.path().join("mail.sqlite");
    let mut catalog = Catalog::open(&db_path).unwrap();
    catalog
        .register_source(
            SourceKind::AppleMail,
            mail_root.to_str().unwrap(),
            Some("mail"),
        )
        .unwrap();
    catalog
        .sync_all_sources(&InterpreterSuite::native())
        .unwrap();

    let to_loc = catalog
        .search(&SearchQuery::new("Azurite"))
        .unwrap()
        .remove(0)
        .locator;
    let to_peek = catalog.peek(&PeekRequest::new(&to_loc)).unwrap();
    assert_eq!(to_peek.message_id, None);
    assert!(
        to_peek.excerpts[0]
            .text
            .ends_with(&format!("\n\n{body_to}\n")),
        "{:?}",
        to_peek.excerpts[0].text
    );

    let quote_loc = catalog
        .search(&SearchQuery::new("Beryl"))
        .unwrap()
        .remove(0)
        .locator;
    let quote_peek = catalog.peek(&PeekRequest::new(&quote_loc)).unwrap();
    assert_eq!(
        quote_peek.message_id.as_deref(),
        Some("<outer-body@example.org>")
    );
    assert!(
        quote_peek.excerpts[0].text.ends_with(&format!(
            "\nMessage-ID: <outer-body@example.org>\n\n{body_quote}\n"
        )),
        "{:?}",
        quote_peek.excerpts[0].text
    );

    // Downgrade quad-break.eml to legacy v6 text + hash and verify both read-only v6 & v7 Peek.
    let quad_loc = catalog
        .search(&SearchQuery::new("Spodumene"))
        .unwrap()
        .remove(0)
        .locator;
    drop(catalog);
    let legacy_quad = format!(
        "Mailbox: Mail\nSubject: QuadBreak\nFrom: alice@example.org\nDate: {quad_date}\n\nSpodumene quad check\n"
    );
    let raw = Connection::open(&db_path).unwrap();
    raw.execute(
        "UPDATE items SET size_bytes = ?1, modified_ns = 0, content_hash = ?2 WHERE locator = ?3",
        rusqlite::params![
            legacy_quad.len() as i64,
            everyindex::connector::LocalFolderConnector::hash_str(&legacy_quad),
            quad_loc
        ],
    )
    .unwrap();
    raw.execute(
        "UPDATE interpretations SET content = ?1
         WHERE kind = 'text' AND item_id = (SELECT id FROM items WHERE locator = ?2)",
        rusqlite::params![legacy_quad, quad_loc],
    )
    .unwrap();
    raw.execute_batch(
        "DROP TABLE mail_metadata; DROP TABLE mail_metadata_coverage; PRAGMA user_version = 6;",
    )
    .unwrap();
    drop(raw);

    let ro = Catalog::open_readonly(&db_path).unwrap();
    let ro_quad = ro.peek(&PeekRequest::new(&quad_loc)).unwrap();
    assert_eq!(ro_quad.message_id, None);
    assert!(
        !ro_quad.excerpts[0]
            .text
            .lines()
            .any(|line| line.starts_with("Message-ID:")),
        "{:?}",
        ro_quad.excerpts[0].text
    );
    drop(ro);

    let mut upgraded = Catalog::open(&db_path).unwrap();
    let rep = upgraded
        .sync_source("mail", &InterpreterSuite::native())
        .unwrap();
    assert_eq!(rep.updated, 0);
    assert_eq!(rep.skipped, 3);
    let v7_quad = upgraded.peek(&PeekRequest::new(&quad_loc)).unwrap();
    assert_eq!(v7_quad.message_id, None);
    assert!(
        !v7_quad.excerpts[0]
            .text
            .lines()
            .any(|line| line.starts_with("Message-ID:")),
        "{:?}",
        v7_quad.excerpts[0].text
    );
    drop(upgraded);

    // 4. Absolute filesystem path containing interior `://` (e.g. `Archive://item.txt`) over real peer (S3).
    let remote_root = tmp.path().join("files");
    let archive_dir = remote_root.join("Archive:");
    fs::create_dir_all(&archive_dir).unwrap();
    fs::write(archive_dir.join("item.txt"), "Periclase colon path check").unwrap();
    let remote_db = tmp.path().join("remote.sqlite");
    let mut remote_cat = Catalog::open(&remote_db).unwrap();
    remote_cat
        .register_local_source(&remote_root, Some("files"))
        .unwrap();
    remote_cat
        .sync_all_sources(&InterpreterSuite::native())
        .unwrap();
    let slash_path = format!("{}//item.txt", archive_dir.display());
    let expected = remote_cat.peek(&PeekRequest::new(&slash_path)).unwrap();
    assert_ne!(expected.locator, slash_path);
    drop(remote_cat);

    let server = peer::PeerServer::start(
        remote_db,
        "127.0.0.1:0".parse().unwrap(),
        "desk".into(),
        None,
        false,
        false,
    )
    .unwrap();
    let local_db = tmp.path().join("local-peer.sqlite");
    let local_cat = Catalog::open(&local_db).unwrap();
    peer::Registry::beside(&local_db)
        .add(
            "desk",
            &format!("http://{}", server.local_addr()),
            None,
            None,
            true,
        )
        .unwrap();
    let actual = peer::peek(
        &local_cat,
        &PeekRequest::new(peer::format_peer_locator("desk", &slash_path)),
    )
    .unwrap();
    assert_eq!(
        actual.locator,
        peer::format_peer_locator("desk", &expected.locator)
    );
}
