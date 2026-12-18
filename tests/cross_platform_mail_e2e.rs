//! End-to-end tests for cross-platform Mail (Maildir / Maildir++, streaming Mbox,
//! and Thunderbird profile discovery + `.msf` folders + `X-Mozilla-Status` filtering).

use base64::Engine;
use everyindex::{
    catalog::{Catalog, PeekRequest, SearchQuery},
    connector::{AppleMailConnector, Connector, SourceKind, is_mail_message_locator},
    interpreter::InterpreterSuite,
    peer,
};
use std::{fs, path::Path, process::Command};
use tempfile::tempdir;

fn eidx_cmd(home: &Path, catalog: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_eidx"));
    cmd.env_clear()
        .env("HOME", home)
        .env("PATH", home)
        .arg("--catalog")
        .arg(catalog)
        .arg("--no-semantic")
        .arg("--no-rerank");
    cmd
}

#[test]
fn maildir_sync_contacts_participants_attachments_message_id_and_idle_sync() {
    let tmp = tempdir().unwrap();
    let root = tmp.path().join("Maildir");
    for rel in [
        "cur",
        "new",
        "tmp",
        ".Work.Receipts/cur",
        ".Work.Receipts/new",
        ".Work.Receipts/tmp",
    ] {
        fs::create_dir_all(root.join(rel)).unwrap();
    }

    // Standard message in INBOX/cur with verified Message-ID and embedded RTF attachment.
    let rtf_b64 = base64::engine::general_purpose::STANDARD
        .encode(br"{\rtf1\ansi Cedar bridge driving notes.}");
    let inbox_msg = format!(
        "From: Sarah <sarah@example.com>\r\n\
         To: Alex <alex@example.com>\r\n\
         Subject: Mountain Cabin Map\r\n\
         Date: Tue, 10 Feb 2026 09:30:00 +0000\r\n\
         Message-ID: <cabin-maildir-1@example.com>\r\n\
         MIME-Version: 1.0\r\n\
         Content-Type: multipart/mixed; boundary=\"mix\"\r\n\
         \r\n\
         --mix\r\n\
         Content-Type: text/plain; charset=utf-8\r\n\
         \r\n\
         Take the gravel fork past the cedar bridge.\r\n\
         --mix\r\n\
         Content-Type: application/rtf; name=\"directions.rtf\"\r\n\
         Content-Disposition: attachment; filename=\"directions.rtf\"\r\n\
         Content-Transfer-Encoding: base64\r\n\
         \r\n\
         {rtf_b64}\r\n\
         --mix--\r\n"
    );
    fs::write(root.join("cur/1770715800.M1P1.host:2,S"), &inbox_msg).unwrap();

    // Maildir++ dot-folder message in .Work.Receipts/new.
    let receipt_msg = concat!(
        "From: Billing <billing@vendor.example>\r\n",
        "To: Alex <alex@example.com>\r\n",
        "Subject: Invoice 8842\r\n",
        "Date: Wed, 11 Feb 2026 14:00:00 +0000\r\n",
        "Message-ID: <invoice-8842@vendor.example>\r\n",
        "\r\n",
        "Paid in full for cabin solar panels.\r\n",
    );
    fs::write(
        root.join(".Work.Receipts/new/1770818400.M2P2.host"),
        receipt_msg,
    )
    .unwrap();

    // In-flight tmp/ message and Dovecot metadata must be skipped.
    fs::write(
        root.join("tmp/1770818999.inflight"),
        "Subject: Secret Inflight\n\nDo not index tmp.\n",
    )
    .unwrap();
    fs::write(root.join("cur/dovecot-uidlist"), "3 V12345 N10\n").unwrap();
    fs::write(root.join("cur/.DS_Store"), "junk").unwrap();

    // Contacts vCard so natural-language "emails from Sarah Chen" resolves to sarah@example.com.
    let vcf = tmp.path().join("contacts.vcf");
    fs::write(
        &vcf,
        "BEGIN:VCARD\r\nVERSION:3.0\r\nFN:Sarah Chen\r\nEMAIL:sarah@example.com\r\nEND:VCARD\r\n",
    )
    .unwrap();

    let db = tmp.path().join("catalog.sqlite");
    let mut catalog = Catalog::open(&db).unwrap();
    let mail_source = catalog
        .register_source(
            SourceKind::AppleMail,
            root.to_str().unwrap(),
            Some("my-maildir"),
        )
        .unwrap();
    let contacts_source = catalog
        .register_source(
            SourceKind::Contacts,
            vcf.to_str().unwrap(),
            Some("directory"),
        )
        .unwrap();

    let interpreters = InterpreterSuite::native();
    let first = catalog
        .sync_source(&mail_source.name, &interpreters)
        .unwrap();
    catalog
        .sync_source(&contacts_source.name, &interpreters)
        .unwrap();
    assert_eq!(first.indexed, 3, "2 messages + 1 rtf attachment: {first:?}");
    assert!(first.errors.is_empty(), "{:?}", first.errors);

    // tmp/ and metadata files must not appear in search.
    assert!(
        catalog
            .search(&SearchQuery::new("Inflight"))
            .unwrap()
            .is_empty()
    );
    assert!(
        catalog
            .search(&SearchQuery::new("V12345"))
            .unwrap()
            .is_empty()
    );

    // Search via Contacts-resolved name and natural-language email scoping.
    let hits = catalog
        .search(&SearchQuery::new(
            "emails from Sarah Chen about gravel fork",
        ))
        .unwrap();
    assert_eq!(hits.len(), 1, "{hits:?}");
    let hit = &hits[0];
    assert!(hit.locator.contains("/maildir/cur/"), "{}", hit.locator);
    assert!(is_mail_message_locator(&hit.locator));

    let peek = catalog.peek(&PeekRequest::new(&hit.locator)).unwrap();
    assert_eq!(
        peek.message_id.as_deref(),
        Some("<cabin-maildir-1@example.com>")
    );
    assert!(
        peek.excerpts[0].text.contains("Mailbox: INBOX"),
        "{}",
        peek.excerpts[0].text
    );
    assert!(
        peek.excerpts[0].text.contains("cedar bridge"),
        "{}",
        peek.excerpts[0].text
    );

    // Verify Maildir++ mailbox naming (.Work.Receipts -> Work/Receipts).
    let receipt_hits = catalog.search(&SearchQuery::new("Invoice 8842")).unwrap();
    assert_eq!(receipt_hits.len(), 1);
    let receipt_peek = catalog
        .peek(&PeekRequest::new(&receipt_hits[0].locator))
        .unwrap();
    assert!(
        receipt_peek.excerpts[0]
            .text
            .contains("Mailbox: Work/Receipts"),
        "{}",
        receipt_peek.excerpts[0].text
    );
    assert_eq!(
        receipt_peek.message_id.as_deref(),
        Some("<invoice-8842@vendor.example>")
    );

    // Attachment has `maildir-att/` locator and MUST NOT receive a structured `message_id`.
    let att_hits = catalog.search(&SearchQuery::new("driving notes")).unwrap();
    assert_eq!(att_hits.len(), 1);
    assert!(att_hits[0].locator.contains("/maildir-att/"));
    assert!(!is_mail_message_locator(&att_hits[0].locator));
    let att_peek = catalog
        .peek(&PeekRequest::new(&att_hits[0].locator))
        .unwrap();
    assert_eq!(att_peek.message_id, None);

    // Second Sync is genuinely idle (zero reindexing).
    let second = catalog
        .sync_source(&mail_source.name, &interpreters)
        .unwrap();
    assert_eq!(second.indexed, 0);
    assert_eq!(second.updated, 0);
    assert_eq!(second.skipped, 3);

    // Forged locators targeting tmp/ or metadata must be rejected by materialize().
    let connector = AppleMailConnector::new(&root);
    let prefix = hit.locator.split_once("/maildir/").unwrap().0;
    assert!(
        connector
            .materialize(&format!("{prefix}/maildir/tmp/1770818999.inflight"))
            .is_err()
    );
    assert!(
        connector
            .materialize(&format!("{prefix}/maildir/cur/dovecot-uidlist"))
            .is_err()
    );
}

#[test]
fn single_mbox_file_streaming_chunk_boundaries_unescaping_and_o1_materialize() {
    let tmp = tempdir().unwrap();
    // Deliberately include `@` and `#10-20` in the filename to verify zero collision
    // with Mbox `<offset>:<len>` parsing or Segment `#start-end` parsing!
    let mbox_path = tmp.path().join("Takeout@2026#10-20.mbox");

    // Pad message 1 past 64 KiB (crossing BufReader chunk boundary) and include a >2048-byte line
    // (crossing MAX_ENVELOPE_LINE_BYTES spill path) plus >From / >>From body unescaping.
    let long_line = "x".repeat(3000);
    let padding = "Cabin note line for buffer boundary verification.\r\n".repeat(1400);
    let rtf_b64 = base64::engine::general_purpose::STANDARD
        .encode(br"{\rtf1\ansi Alpine hut ridge trailhead.}");
    let content = format!(
        "From 179123456@xxx Mon Jan  5 09:04:12 +0000 2026\r\n\
         From: Elena <elena@example.com>\r\n\
         To: Sam <sam@example.com>\r\n\
         Subject: Large Streamed Takeout\r\n\
         Date: Mon, 05 Jan 2026 09:04:12 +0000\r\n\
         Message-ID: <takeout-large-1@example.com>\r\n\
         \r\n\
         First paragraph.\r\n\
         >From the ridge overlook.\r\n\
         >>From nested quote.\r\n\
         {long_line}\r\n\
         {padding}\r\n\
         \r\n\
         From - Tue Jan 06 11:20:00 2026\n\
         From: Marcus <marcus@example.com>\n\
         Subject: Second With Attachment\n\
         Date: Tue, 06 Jan 2026 11:20:00 +0000\n\
         Message-ID: <takeout-second-2@example.com>\n\
         MIME-Version: 1.0\n\
         Content-Type: multipart/mixed; boundary=\"b2\"\n\
         \n\
         --b2\n\
         Content-Type: text/plain\n\
         \n\
         Attached itinerary for alpine hut.\n\
         --b2\n\
         Content-Type: application/rtf; name=\"itinerary.rtf\"\n\
         Content-Disposition: attachment; filename=\"itinerary.rtf\"\n\
         Content-Transfer-Encoding: base64\n\
         \n\
         {rtf_b64}\n\
         --b2--\n"
    );
    fs::write(&mbox_path, &content).unwrap();

    let db = tmp.path().join("catalog.sqlite");
    let out = eidx_cmd(tmp.path(), &db)
        .args([
            "source",
            "add",
            "--kind",
            "mbox",
            mbox_path.to_str().unwrap(),
            "--name",
            "takeout",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    let mut catalog = Catalog::open(&db).unwrap();
    let sources = catalog.list_sources().unwrap();
    assert_eq!(sources.len(), 1);
    assert_eq!(sources[0].kind, SourceKind::AppleMail);

    let interpreters = InterpreterSuite::native();
    let report = catalog
        .sync_source(&sources[0].name, &interpreters)
        .unwrap();
    assert_eq!(
        report.indexed, 3,
        "2 messages + 1 rtf attachment: {report:?}"
    );
    assert!(report.errors.is_empty(), "{:?}", report.errors);

    // Search message 1 and verify unescaped >From / >>From and verified Message-ID.
    let hits1 = catalog.search(&SearchQuery::new("ridge overlook")).unwrap();
    assert_eq!(hits1.len(), 1);
    assert!(is_mail_message_locator(&hits1[0].locator));
    let peek1 = catalog.peek(&PeekRequest::new(&hits1[0].locator)).unwrap();
    assert_eq!(
        peek1.message_id.as_deref(),
        Some("<takeout-large-1@example.com>")
    );
    assert!(
        peek1.excerpts[0]
            .text
            .contains("From the ridge overlook.\r\n>From nested quote.")
            || peek1.excerpts[0]
                .text
                .contains("From the ridge overlook.\n>From nested quote."),
        "{}",
        peek1.excerpts[0].text
    );
    assert!(
        peek1.excerpts[0]
            .text
            .contains("Mailbox: Takeout@2026#10-20"),
        "{}",
        peek1.excerpts[0].text
    );

    // Search message 2 and its attachment.
    let hits2 = catalog
        .search(&SearchQuery::new("Attached itinerary"))
        .unwrap();
    assert_eq!(hits2.len(), 1);
    let peek2 = catalog.peek(&PeekRequest::new(&hits2[0].locator)).unwrap();
    assert_eq!(
        peek2.message_id.as_deref(),
        Some("<takeout-second-2@example.com>")
    );

    let att_hits = catalog
        .search(&SearchQuery::new("ridge trailhead"))
        .unwrap();
    assert_eq!(att_hits.len(), 1);
    assert!(att_hits[0].locator.contains("/mbox-att/"));
    assert!(!is_mail_message_locator(&att_hits[0].locator));
    assert_eq!(
        catalog
            .peek(&PeekRequest::new(&att_hits[0].locator))
            .unwrap()
            .message_id,
        None
    );

    // Second Sync is idle (proves content_hash_hint from streaming scan matches materialized bytes).
    let second = catalog
        .sync_source(&sources[0].name, &interpreters)
        .unwrap();
    assert_eq!(second.indexed, 0);
    assert_eq!(second.updated, 0);
    assert_eq!(second.skipped, 3);
}

#[test]
fn thunderbird_discovery_doctor_setup_cli_msf_and_expunged_filtering() {
    let tmp = tempdir().unwrap();
    let home = tmp.path();
    let tb_base = if cfg!(target_os = "macos") {
        home.join("Library/Thunderbird")
    } else {
        home.join(".thunderbird")
    };
    let profile_rel = if cfg!(target_os = "macos") {
        "Profiles/secretprofile.default-release"
    } else {
        "secretprofile.default-release"
    };
    let profile = tb_base.join(profile_rel);
    let imap = profile.join("ImapMail/imap.fastmail.com");
    let sbd = imap.join("Work.sbd");
    fs::create_dir_all(&sbd).unwrap();
    fs::write(
        tb_base.join("profiles.ini"),
        format!("[Profile0]\nPath={profile_rel}\nIsRelative=1\nDefault=1\n"),
    )
    .unwrap();

    // Thunderbird extensionless mbox folder paired with `.msf`, containing one active
    // message and one deleted/expunged message (`X-Mozilla-Status: 0009`, bit 0x0008).
    let inbox_mbox = concat!(
        "From - Thu Feb 12 08:15:00 2026\r\n",
        "X-Mozilla-Status: 0001\r\n",
        "From: Dana <dana@example.com>\r\n",
        "Subject: Quarterly Review\r\n",
        "Date: Thu, 12 Feb 2026 08:15:00 +0000\r\n",
        "Message-ID: <tb-active-1@example.com>\r\n",
        "\r\n",
        "Revenue deck is ready for review.\r\n",
        "\r\n",
        "From - Thu Feb 12 08:20:00 2026\r\n",
        "X-Mozilla-Status: 0009\r\n",
        "From: Dana <dana@example.com>\r\n",
        "Subject: Deleted Draft\r\n",
        "Message-ID: <tb-expunged-2@example.com>\r\n",
        "\r\n",
        "GhostExpungedToken should never be indexed.\r\n",
    );
    fs::write(imap.join("INBOX"), inbox_mbox).unwrap();
    fs::write(imap.join("INBOX.msf"), "// mork summary\n").unwrap();

    // Nested `.sbd` folder.
    let invoices_mbox = concat!(
        "From - Fri Feb 13 10:00:00 2026\n",
        "X-Mozilla-Status: 0000\n",
        "From: Ops <ops@example.com>\n",
        "Subject: Hosting Receipt\n",
        "Date: Fri, 13 Feb 2026 10:00:00 +0000\n",
        "Message-ID: <tb-hosting-3@example.com>\n",
        "\n",
        "February server bill settled.\n",
    );
    fs::write(sbd.join("Invoices"), invoices_mbox).unwrap();
    fs::write(sbd.join("Invoices.msf"), "// mork summary\n").unwrap();

    // Non-mbox Thunderbird metadata file must be ignored.
    fs::write(imap.join("msgFilterRules.dat"), "version=\"9\"\n").unwrap();

    let db = home.join("catalog.sqlite");

    // 1. `eidx doctor --json` discovers Thunderbird with redacted labels (never disclosing profile dir).
    let doctor_out = eidx_cmd(home, &db)
        .args(["--ollama-url", "http://127.0.0.1:1", "doctor", "--json"])
        .output()
        .unwrap();
    assert!(doctor_out.status.success());
    let doctor_text = String::from_utf8(doctor_out.stdout).unwrap();
    assert!(!doctor_text.contains("secretprofile"), "{doctor_text}");
    assert!(
        !doctor_text.contains(home.to_str().unwrap()),
        "{doctor_text}"
    );
    let doctor_json: serde_json::Value = serde_json::from_str(&doctor_text).unwrap();
    let mail_check = doctor_json["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == "mail_profiles")
        .expect("mail_profiles check present");
    assert_eq!(mail_check["status"], "ok");
    assert!(
        mail_check["detail"]
            .as_str()
            .unwrap()
            .contains("Thunderbird readable"),
        "{mail_check}"
    );

    // 2. `eidx setup --dry-run --json` surfaces Thunderbird unchecked and redacted.
    let setup_out = eidx_cmd(home, &db)
        .args(["setup", "--dry-run", "--json"])
        .output()
        .unwrap();
    assert!(setup_out.status.success());
    let setup_text = String::from_utf8(setup_out.stdout).unwrap();
    assert!(!setup_text.contains("secretprofile"), "{setup_text}");
    let setup_json: serde_json::Value = serde_json::from_str(&setup_text).unwrap();
    let tb_choice = setup_json["choices"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["label"] == "Thunderbird")
        .expect("Thunderbird choice present");
    assert_eq!(tb_choice["kind"], "apple_mail");
    assert_eq!(tb_choice["readiness"], "readable");
    assert_eq!(tb_choice["selected"], false);

    // 3. `eidx source add --kind thunderbird` (no <ROOT>) auto-resolves and registers!
    let add_out = eidx_cmd(home, &db)
        .args(["source", "add", "--kind", "thunderbird"])
        .output()
        .unwrap();
    assert!(
        add_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&add_out.stderr)
    );

    let mut catalog = Catalog::open(&db).unwrap();
    let sources = catalog.list_sources().unwrap();
    assert_eq!(sources.len(), 1);
    assert_eq!(sources[0].name, "thunderbird");
    assert_eq!(sources[0].kind, SourceKind::AppleMail);

    let interpreters = InterpreterSuite::native();
    let sync = catalog
        .sync_source(&sources[0].name, &interpreters)
        .unwrap();
    assert_eq!(
        sync.indexed, 2,
        "only the 2 non-expunged messages: {sync:?}"
    );

    // Deleted/expunged message MUST NOT be indexed.
    assert!(
        catalog
            .search(&SearchQuery::new("GhostExpungedToken"))
            .unwrap()
            .is_empty()
    );

    // Search nested `.sbd` folder using `--kind thunderbird` alias via `SourceKind::parse`.
    assert_eq!(
        SourceKind::parse("thunderbird"),
        Some(SourceKind::AppleMail)
    );
    assert_eq!(SourceKind::parse("mbox"), Some(SourceKind::AppleMail));
    assert_eq!(SourceKind::parse("maildir"), Some(SourceKind::AppleMail));
    let mut query = SearchQuery::new("Hosting Receipt");
    query.source_kinds = vec![SourceKind::AppleMail];
    let hits = catalog.search(&query).unwrap();
    assert_eq!(hits.len(), 1);
    let peek = catalog.peek(&PeekRequest::new(&hits[0].locator)).unwrap();
    assert_eq!(
        peek.message_id.as_deref(),
        Some("<tb-hosting-3@example.com>")
    );
    assert!(
        peek.excerpts[0]
            .text
            .contains("Mailbox: imap.fastmail.com/Work/Invoices"),
        "{}",
        peek.excerpts[0].text
    );
}

#[test]
fn tailnet_peer_peek_accepts_verified_maildir_and_mbox_message_ids() {
    let tmp = tempdir().unwrap();
    let root = tmp.path().join("MixedMail");
    fs::create_dir_all(root.join("cur")).unwrap();
    fs::create_dir_all(root.join("new")).unwrap();
    fs::write(
        root.join("cur/1770000001.host:2,S"),
        concat!(
            "From: Alice <alice@example.com>\r\n",
            "Subject: Peer Maildir Note\r\n",
            "Message-ID: <peer-maildir-1@example.com>\r\n",
            "\r\n",
            "Maildir peer body.\r\n",
        ),
    )
    .unwrap();
    fs::write(
        root.join("archive.mbox"),
        concat!(
            "From alice@example.com Mon Jan  5 09:04:12 2026\n",
            "From: Alice <alice@example.com>\n",
            "Subject: Peer Mbox Note\n",
            "Message-ID: <peer-mbox-1@example.com>\n",
            "\n",
            "Mbox peer body.\n",
        ),
    )
    .unwrap();

    let peer_db = tmp.path().join("peer.sqlite");
    let mut peer_catalog = Catalog::open(&peer_db).unwrap();
    let src = peer_catalog
        .register_source(SourceKind::AppleMail, root.to_str().unwrap(), Some("mail"))
        .unwrap();
    let sync = peer_catalog
        .sync_source(&src.name, &InterpreterSuite::native())
        .unwrap();
    assert_eq!(sync.indexed, 2);

    let hits_maildir = peer_catalog
        .search(&SearchQuery::new("Maildir peer body"))
        .unwrap();
    let hits_mbox = peer_catalog
        .search(&SearchQuery::new("Mbox peer body"))
        .unwrap();
    assert_eq!(hits_maildir.len(), 1);
    assert_eq!(hits_mbox.len(), 1);
    drop(peer_catalog);

    let server = peer::PeerServer::start(
        peer_db,
        "127.0.0.1:0".parse().unwrap(),
        "linuxbox".into(),
        Some("test-secret-token".into()),
        false,
        false,
    )
    .unwrap();
    let url = format!("http://{}", server.local_addr());

    let local_db = tmp.path().join("local.sqlite");
    let local_catalog = Catalog::open(&local_db).unwrap();
    peer::Registry::beside(&local_db)
        .add(
            "linuxbox",
            &url,
            Some("test-secret-token".to_string()),
            None,
            true,
        )
        .unwrap();

    let p1 = peer::peek(
        &local_catalog,
        &PeekRequest::new(format!("peer://linuxbox/{}", hits_maildir[0].locator)),
    )
    .unwrap();
    assert_eq!(
        p1.message_id.as_deref(),
        Some("<peer-maildir-1@example.com>")
    );

    let p2 = peer::peek(
        &local_catalog,
        &PeekRequest::new(format!("peer://linuxbox/{}", hits_mbox[0].locator)),
    )
    .unwrap();
    assert_eq!(p2.message_id.as_deref(), Some("<peer-mbox-1@example.com>"));

    server.shutdown();
}

#[test]
fn locator_validation_accepts_maildir_and_mbox_and_rejects_attachments_and_forgeries() {
    assert!(is_mail_message_locator("mail://abc123/msg/1.emlx"));
    assert!(is_mail_message_locator(
        "mail://abc123/maildir/cur/1700.host:2,S"
    ));
    assert!(is_mail_message_locator(
        "mail://abc123/maildir/.Sent/new/1700.host"
    ));
    assert!(is_mail_message_locator(
        "mail://abc123/mbox/35:412/ImapMail/host/INBOX"
    ));
    assert!(is_mail_message_locator(
        "mail://abc123/mbox/35:12/Takeout@2026#10-20.mbox"
    ));

    // Reject attachments, sidecars, tmp/, hidden/metadata files, malformed spans, traversal, and peer://.
    assert!(!is_mail_message_locator(
        "mail://abc123/maildir-att/1/cur/1700.host"
    ));
    assert!(!is_mail_message_locator(
        "mail://abc123/mbox-att/35:412/1/INBOX"
    ));
    assert!(!is_mail_message_locator(
        "mail://abc123/maildir/tmp/1700.host"
    ));
    assert!(!is_mail_message_locator(
        "mail://abc123/maildir/cur/.DS_Store"
    ));
    assert!(!is_mail_message_locator(
        "mail://abc123/maildir/cur/dovecot-uidlist"
    ));
    assert!(!is_mail_message_locator(
        "mail://abc123/maildir/cur/maildirsize"
    ));
    assert!(!is_mail_message_locator("mail://abc123/maildir/1700.host"));
    assert!(!is_mail_message_locator("mail://abc123/mbox/0:12/INBOX"));
    assert!(!is_mail_message_locator("mail://abc123/mbox/5:12/INBOX"));
    assert!(!is_mail_message_locator("mail://abc123/mbox/00:12/INBOX"));
    assert!(!is_mail_message_locator("mail://abc123/mbox/12:0/INBOX"));
    assert!(!is_mail_message_locator("mail://abc123/mbox/+12:5/INBOX"));
    assert!(!is_mail_message_locator(
        "mail://abc123/mbox/12:5/../etc/passwd"
    ));
    assert!(!is_mail_message_locator(
        "peer://linuxbox/mail://abc123/mbox/35:412/INBOX"
    ));
}

#[test]
fn utf8_folders_dotted_thunderbird_attachments_maildir_and_hash_range_peek() {
    let tmp = tempdir().unwrap();
    let root = tmp.path().join("ComplexMail");

    // 1. Multibyte UTF-8 Maildir++ folder + Maildir literally named `Attachments` + `#1-2` filename.
    for rel in [
        ".Entwürfe.日本語/cur",
        ".Entwürfe.日本語/new",
        "Attachments/cur",
        "Attachments/new",
    ] {
        fs::create_dir_all(root.join(rel)).unwrap();
    }
    fs::write(
        root.join(".Entwürfe.日本語/cur/1770001000.host#1-2"),
        "From: Ana <ana@example.com>\r\nSubject: Entwurf\r\nMessage-ID: <utf8-hash-1@example.com>\r\n\r\nMultibyte hash range body.\r\n",
    )
    .unwrap();
    fs::write(
        root.join("Attachments/cur/1770001001.host:2,S"),
        "From: Bob <bob@example.com>\r\nSubject: In Attachments Folder\r\nMessage-ID: <att-folder-1@example.com>\r\n\r\nReal Maildir folder named Attachments.\r\n",
    )
    .unwrap();
    // Thunderbird Maildir expunged message must be skipped.
    fs::write(
        root.join("Attachments/cur/1770001002.host:2,ST"),
        "X-Mozilla-Status: 0009\r\nSubject: Expunged Maildir\r\n\r\nMaildirExpungedGhost.\r\n",
    )
    .unwrap();

    // 2. Dotted Thunderbird folders (`Archive.2025`, `News/comp.lang.rust`) + `#1-2` folder name + UTF-8 `.sbd`.
    let news = root.join("News");
    let utf8_sbd = root.join("Entwürfe.sbd");
    fs::create_dir_all(&news).unwrap();
    fs::create_dir_all(&utf8_sbd).unwrap();
    fs::write(
        root.join("Archive.2025"),
        "From - Thu Jan 01 00:00:00 2026\nSubject: Year Archive\nMessage-ID: <dotted-2025@example.com>\n\nDotted thunderbird archive body.\n",
    )
    .unwrap();
    fs::write(root.join("Archive.2025.msf"), "// mork\n").unwrap();
    fs::write(
        news.join("comp.lang.rust"),
        "From  Mon Jan  5 09:04:12 2026\nSubject: Rust Usenet\nMessage-ID: <usenet-rust@example.com>\n\nUsenet null sender bounce test.\n",
    )
    .unwrap();
    fs::write(news.join("comp.lang.rust.msf"), "// mork\n").unwrap();
    fs::write(
        utf8_sbd.join("Q1#1-2"),
        "From - Fri Jan 09 10:11:12 2026\nSubject: Quarter One\nMessage-ID: <q1-hash@example.com>\n\nQuarter one hash suffix folder.\n",
    )
    .unwrap();
    fs::write(utf8_sbd.join("Q1#1-2.msf"), "// mork\n").unwrap();

    // 3. Apple Mail `.mbox/mbox` directory bundle + empty 0-byte `.mbox` + non-mbox garbage `.mbox`.
    fs::create_dir_all(root.join("Export.mbox")).unwrap();
    fs::write(
        root.join("Export.mbox/mbox"),
        "From alice@example.com Tue Jan 13 08:00:00 2026\nSubject: Export Bundle\nMessage-ID: <bundle-1@example.com>\n\nApple Mail bundle export body.\n",
    )
    .unwrap();
    fs::write(root.join("empty.mbox"), "").unwrap();
    fs::write(root.join("garbage.mbox"), "not an mbox file at all\n").unwrap();

    let db = tmp.path().join("complex.sqlite");
    let mut catalog = Catalog::open(&db).unwrap();
    let src = catalog
        .register_source(
            SourceKind::AppleMail,
            root.to_str().unwrap(),
            Some("complex"),
        )
        .unwrap();
    let sync = catalog
        .sync_source(&src.name, &InterpreterSuite::native())
        .unwrap();
    assert_eq!(sync.indexed, 6, "{sync:?}");

    // Expunged Maildir message skipped.
    assert!(
        catalog
            .search(&SearchQuery::new("MaildirExpungedGhost"))
            .unwrap()
            .is_empty()
    );

    // Local Peek works even for Maildir & Thunderbird locators ending in `#1-2`!
    let hash_maildir = catalog
        .search(&SearchQuery::new("Multibyte hash range body"))
        .unwrap();
    assert_eq!(hash_maildir.len(), 1);
    let p_md = catalog
        .peek(&PeekRequest::new(&hash_maildir[0].locator))
        .unwrap();
    assert_eq!(
        p_md.message_id.as_deref(),
        Some("<utf8-hash-1@example.com>")
    );
    assert!(p_md.excerpts[0].text.contains("Mailbox: Entwürfe/日本語"));

    let hash_tb = catalog
        .search(&SearchQuery::new("Quarter one hash suffix folder"))
        .unwrap();
    assert_eq!(hash_tb.len(), 1);
    let p_tb = catalog
        .peek(&PeekRequest::new(&hash_tb[0].locator))
        .unwrap();
    assert_eq!(p_tb.message_id.as_deref(), Some("<q1-hash@example.com>"));
    assert!(p_tb.excerpts[0].text.contains("Mailbox: Entwürfe/Q1#1-2"));

    // Peer Peek also accepts `#1-2` exact locators!
    drop(catalog);
    let server = peer::PeerServer::start(
        db,
        "127.0.0.1:0".parse().unwrap(),
        "box".into(),
        Some("tok-123".into()),
        false,
        false,
    )
    .unwrap();
    let local_db = tmp.path().join("local.sqlite");
    let local_cat = Catalog::open(&local_db).unwrap();
    peer::Registry::beside(&local_db)
        .add(
            "box",
            &format!("http://{}", server.local_addr()),
            Some("tok-123".to_string()),
            None,
            true,
        )
        .unwrap();
    let peer_md = peer::peek(
        &local_cat,
        &PeekRequest::new(format!("peer://box/{}", hash_maildir[0].locator)),
    )
    .unwrap();
    assert_eq!(
        peer_md.message_id.as_deref(),
        Some("<utf8-hash-1@example.com>")
    );
    let peer_tb = peer::peek(
        &local_cat,
        &PeekRequest::new(format!("peer://box/{}", hash_tb[0].locator)),
    )
    .unwrap();
    assert_eq!(peer_tb.message_id.as_deref(), Some("<q1-hash@example.com>"));
    server.shutdown();
}

#[test]
fn mbox_append_compaction_maildir_root_containment_and_cli_fallbacks() {
    let tmp = tempdir().unwrap();

    // 1. Mbox append preserves earlier message offsets; compaction marks old offset stale.
    let mbox_file = tmp.path().join("live.mbox");
    let msg1 = "From - Thu Jan 01 00:00:00 2026\nSubject: One\nMessage-ID: <one@example.com>\n\nFirst message body.\n";
    let msg2 = "\nFrom - Fri Jan 02 00:00:00 2026\nSubject: Two\nMessage-ID: <two@example.com>\n\nSecond appended body.\n";
    fs::write(&mbox_file, msg1).unwrap();
    let db = tmp.path().join("lifecycle.sqlite");
    let mut catalog = Catalog::open(&db).unwrap();
    let src = catalog
        .register_source(
            SourceKind::AppleMail,
            mbox_file.to_str().unwrap(),
            Some("live"),
        )
        .unwrap();
    let interp = InterpreterSuite::native();
    let r1 = catalog.sync_source(&src.name, &interp).unwrap();
    assert_eq!(r1.indexed, 1);

    // Append message 2: message 1 stays skipped (0 updated), message 2 indexed.
    fs::write(&mbox_file, format!("{msg1}{msg2}")).unwrap();
    let r2 = catalog.sync_source(&src.name, &interp).unwrap();
    assert_eq!(r2.indexed, 1);
    assert_eq!(r2.updated, 0);
    assert_eq!(r2.skipped, 1);

    // Compact (remove message 1, leaving only message 2 at new offset): old offsets marked stale!
    let msg2_compacted = "From - Fri Jan 02 00:00:00 2026\nSubject: Two\nMessage-ID: <two@example.com>\n\nSecond appended body.\n";
    fs::write(&mbox_file, msg2_compacted).unwrap();
    let r3 = catalog.sync_source(&src.name, &interp).unwrap();
    assert_eq!(r3.indexed, 1);
    assert_eq!(r3.marked_stale, 2);

    // 2. Registering `<maildir>/cur` directly must NOT climb above self.root to treat root files as Maildir.
    let md = tmp.path().join("ContainedMaildir");
    fs::create_dir_all(md.join("cur")).unwrap();
    fs::create_dir_all(md.join("new")).unwrap();
    fs::write(
        md.join("cur/1770002000.host:2,S"),
        "Subject: EscapeCheck\nMessage-ID: <escape@example.com>\n\nBody\n",
    )
    .unwrap();
    let cur_connector = AppleMailConnector::new(md.join("cur"));
    assert!(
        cur_connector.scan().unwrap().is_empty(),
        "registering cur/ directly must not inspect parent directories outside root"
    );

    // 3. CLI `--kind mbox` and `--kind maildir` require explicit `<ROOT>`; `--kind mail` falls back to Thunderbird!
    let home = tmp.path().join("home");
    let tb_base = if cfg!(target_os = "macos") {
        home.join("Library/Thunderbird")
    } else {
        home.join(".thunderbird")
    };
    let profile = tb_base.join("p1.default");
    fs::create_dir_all(profile.join("Mail")).unwrap();
    fs::write(
        tb_base.join("profiles.ini"),
        "[Profile0]\nPath=p1.default\nIsRelative=1\nDefault=1\n",
    )
    .unwrap();
    let cli_db = home.join("cli.sqlite");
    assert!(
        !eidx_cmd(&home, &cli_db)
            .args(["source", "add", "--kind", "mbox"])
            .output()
            .unwrap()
            .status
            .success()
    );
    assert!(
        !eidx_cmd(&home, &cli_db)
            .args(["source", "add", "--kind", "maildir"])
            .output()
            .unwrap()
            .status
            .success()
    );
    // `--kind mail` without ~/Library/Mail falls back to Thunderbird and names it "thunderbird"!
    let fallback_out = eidx_cmd(&home, &cli_db)
        .args(["source", "add", "--kind", "mail"])
        .output()
        .unwrap();
    assert!(
        fallback_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&fallback_out.stderr)
    );
    let cli_cat = Catalog::open(&cli_db).unwrap();
    let sources = cli_cat.list_sources().unwrap();
    assert_eq!(sources.len(), 1);
    assert_eq!(sources[0].name, "thunderbird");
}

#[cfg(unix)]
#[test]
fn symlinks_in_maildir_mbox_msf_and_single_file_root_are_rejected() {
    use std::os::unix::fs::symlink;
    let tmp = tempdir().unwrap();
    let outside = tempdir().unwrap();
    let secret_msg = outside.path().join("secret.mbox");
    fs::write(
        &secret_msg,
        "From - Thu Jan 01 00:00:00 2026\nSubject: Secret\n\nSecretSymlinkBody\n",
    )
    .unwrap();
    let secret_msf = outside.path().join("real.msf");
    fs::write(&secret_msf, "// mork\n").unwrap();

    // 1. Single-file symlink root rejected by scan().
    let link_root = tmp.path().join("linked.mbox");
    symlink(&secret_msg, &link_root).unwrap();
    assert!(AppleMailConnector::new(&link_root).scan().is_err());

    // 2. Inside a directory root, symlinked Maildir message, symlinked .mbox, and symlinked .msf are skipped.
    let dir = tmp.path().join("MailDirSymlinks");
    fs::create_dir_all(dir.join("cur")).unwrap();
    fs::create_dir_all(dir.join("new")).unwrap();
    symlink(&secret_msg, dir.join("cur/1770003000.host:2,S")).unwrap();
    symlink(&secret_msg, dir.join("linked_inside.mbox")).unwrap();
    fs::write(
        dir.join("FakeFolder"),
        "From - Thu Jan 01 00:00:00 2026\nSubject: Fake\n\nFakeMsfBody\n",
    )
    .unwrap();
    symlink(&secret_msf, dir.join("FakeFolder.msf")).unwrap();

    let connector = AppleMailConnector::new(&dir);
    assert!(
        connector.scan().unwrap().is_empty(),
        "symlinked maildir message, symlinked mbox, and symlinked msf must all be skipped"
    );
}
