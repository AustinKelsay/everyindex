//! End-to-end tests for portable chat & messaging exports (WhatsApp, Telegram, Slack, Signal; ADR 0036).

mod common;

use common::{eidx_bin, fast_stub_interpreters};
use everyindex::catalog::{Catalog, SearchQuery};
use everyindex::connector::{AppleMessagesConnector, Connector, ItemMediaKind, SourceKind};
use rusqlite::Connection;
use serde_json::Value;
use std::fs;
use std::path::Path;

fn run_json(cmd: &mut std::process::Command) -> Value {
    let out = cmd.output().expect("spawn eidx");
    assert!(
        out.status.success(),
        "expected success, got {:?}\nstdout: {}\nstderr: {}",
        out.status,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).expect("valid JSON stdout")
}

fn write_whatsapp_fixtures(dir: &Path) {
    fs::create_dir_all(dir).unwrap();
    // iOS bracketed format with UTF-8 BOM, LRM, NNBSP AM/PM, DMY date order (31/12/2024),
    // multiline continuation, system message, and an attached document + PEM .key trap.
    let chat = concat!(
        "\u{FEFF}\u{200E}[31/12/2024, 9:05:10\u{202F}AM] Messages and calls are end-to-end encrypted.\n",
        "\u{200E}[31/12/2024, 9:10:00\u{202F}AM] Sarah Chen: Meet at the harbor pier\n",
        "Bring the tide chart too.\n",
        "\u{200E}[31/12/2024, 2:15:30\u{202F}PM] Alex Rivera: <attached: harbor-plan.txt>\n",
        "\u{200E}[31/12/2024, 2:16:00\u{202F}PM] Alex Rivera: <attached: secret.key>\n",
        "\u{200E}[01/01/2025, 10:00:00\u{202F}AM] Sarah Chen: Happy new year from Lisbon!\n",
    );
    fs::write(dir.join("_chat.txt"), chat).unwrap();
    // Regular attachment (use .rtf so DocumentFormat accepts it as a local attachment).
    fs::write(
        dir.join("harbor-plan.rtf"),
        r"{\rtf1\ansi Harbor mooring berths schedule}",
    )
    .unwrap();
    // Also add an Android-style export referencing harbor-plan.rtf + a symlink traversal attempt.
    let android = concat!(
        "12/31/24, 18:20 - Messages and calls are end-to-end encrypted.\n",
        "12/31/24, 18:25 - Alex Rivera: harbor-plan.rtf (file attached)\n",
        "12/31/24, 18:26 - Alex Rivera: ../escape.rtf (file attached)\n",
        "12/31/24, 18:30 - Priya Nair: Confirmed the ferry booking for Friday\n",
    );
    fs::write(dir.join("WhatsApp Chat with Ferry Crew.txt"), android).unwrap();
    // PEM private key trap must never be indexed as Keynote.
    fs::write(
        dir.join("secret.key"),
        "-----BEGIN PRIVATE KEY-----\nMIIEvQIBADANBgkqhkiG9w0BAQEFAASCBKcwggSjAgEAAoIBAQC=\n-----END PRIVATE KEY-----\n",
    )
    .unwrap();
}

fn write_telegram_fixtures(dir: &Path) {
    fs::create_dir_all(dir.join("files")).unwrap();
    fs::write(
        dir.join("files/spec.rtf"),
        r"{\rtf1\ansi Telemetry packet frame format}",
    )
    .unwrap();
    let result_json = r#"{
  "personal_information": {
    "user_id": 100,
    "first_name": "Austin",
    "last_name": "Kelsay"
  },
  "chats": {
    "list": [
      {
        "name": "Propulsion Lab",
        "type": "private_supergroup",
        "id": 9001,
        "messages": [
          {
            "id": 1,
            "type": "service",
            "date": "2025-02-10T08:00:00",
            "date_unixtime": "1739174400",
            "actor": "Austin Kelsay",
            "action": "create_group"
          },
          {
            "id": 2,
            "type": "message",
            "date": "2025-02-10T09:30:00",
            "date_unixtime": "1739179800",
            "from": "Austin Kelsay",
            "from_id": "user100",
            "text": [
              "Uploaded the ",
              {"type": "bold", "text": "nozzle telemetry"},
              " draft: ",
              {"type": "link", "text": "https://docs.example.test/nozzle"}
            ],
            "file": "files/spec.rtf"
          },
          {
            "id": 3,
            "type": "message",
            "date": "2025-02-10T10:00:00",
            "date_unixtime": "1739181600",
            "from": "Maya Lin",
            "from_id": "user200",
            "text": "Looks solid, let us run the cold-flow check tomorrow.",
            "photo": "(File not included. Change data exporting settings to download.)"
          }
        ]
      }
    ]
  }
}"#;
    fs::write(dir.join("result.json"), result_json).unwrap();
}

fn write_slack_fixtures(dir: &Path) {
    fs::create_dir_all(dir.join("engineering")).unwrap();
    fs::create_dir_all(dir.join("D01DM")).unwrap();
    fs::write(
        dir.join("users.json"),
        r#"[
  {
    "id": "U01SARAH",
    "name": "schen",
    "real_name": "Sarah Chen",
    "profile": { "display_name": "Sarah", "real_name": "Sarah Chen", "email": "sarah@acme.test" }
  },
  {
    "id": "U02DEV",
    "name": "dpatel",
    "real_name": "Dev Patel",
    "profile": { "display_name": "Dev", "email": "dev@acme.test" }
  }
]"#,
    )
    .unwrap();
    fs::write(
        dir.join("channels.json"),
        r#"[{"id": "C01ENG", "name": "engineering", "members": ["U01SARAH", "U02DEV"]}]"#,
    )
    .unwrap();
    fs::write(
        dir.join("dms.json"),
        r#"[{"id": "D01DM", "members": ["U01SARAH", "U02DEV"]}]"#,
    )
    .unwrap();
    fs::write(
        dir.join("engineering/2025-03-14.json"),
        r#"[
  {"type": "message", "subtype": "channel_join", "user": "U01SARAH", "text": "joined", "ts": "1741950000.000100"},
  {"type": "message", "user": "U01SARAH", "text": "Hey <@U02DEV>, review <https://internal.test/pr/42|PR #42 &amp; bench>", "ts": "1741953600.000200"},
  {"type": "message", "user": "U02DEV", "text": "Deploying the canary build now", "ts": "1741957200.000300"}
]"#,
    )
    .unwrap();
    fs::write(
        dir.join("D01DM/2025-03-15.json"),
        r#"[
  {"type": "message", "user": "U02DEV", "text": "Private lunch sync at noon?", "ts": "1742040000.000100"}
]"#,
    )
    .unwrap();
}

fn write_signal_json_and_sqlite_fixtures(dir: &Path) {
    fs::create_dir_all(dir.join("attachments")).unwrap();
    fs::write(
        dir.join("attachments/receipt.rtf"),
        r"{\rtf1\ansi Mountain cabin booking receipt}",
    )
    .unwrap();

    // 1. Signal portable JSON export.
    let signal_json = r#"{
  "conversations": [
    {
      "id": "conv-cabin",
      "name": "Cabin Trip",
      "members": ["Elena Rostova", "Omar Farooq"],
      "messages": [
        {
          "timestamp": 1743500000000,
          "sender": "Elena Rostova",
          "sender_phone": "+1 (555) 234-5678",
          "type": "incoming",
          "body": "Booked the snowshoe trail guide for Saturday",
          "attachments": [{"path": "attachments/receipt.rtf"}]
        },
        {
          "timestamp": 1743503600000,
          "type": "outgoing",
          "body": "Perfect, bringing the thermos and headlamps!"
        }
      ]
    }
  ]
}"#;
    fs::write(dir.join("signal_export.json"), signal_json).unwrap();

    // 2. Decrypted Signal Android SQLite backup export (20/10485780 = incoming, 23 = outgoing).
    let db = Connection::open(dir.join("signal_backup.sqlite")).unwrap();
    db.execute_batch(
        "CREATE TABLE recipient(_id INTEGER PRIMARY KEY, profile_joined_name TEXT, e164 TEXT);
         CREATE TABLE thread(_id INTEGER PRIMARY KEY, recipient_id INTEGER);
         CREATE TABLE message(_id INTEGER PRIMARY KEY, thread_id INTEGER, date_sent INTEGER, from_recipient_id INTEGER, type INTEGER, body TEXT);
         INSERT INTO recipient VALUES(1, 'Nadia Kim', '+15559876543');
         INSERT INTO thread VALUES(10, 1);
         INSERT INTO message VALUES(1, 10, 1744020000000, 1, 10485780, 'Sent the acoustic guitar stems');
         INSERT INTO message VALUES(2, 10, 1744023600000, 1, 23, 'Sounds crisp in the chorus!');",
    )
    .unwrap();
}

#[test]
fn all_four_portable_chat_exports_index_search_filter_and_attach_safely() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("chat-exports");
    write_whatsapp_fixtures(&root.join("whatsapp-family"));
    write_telegram_fixtures(&root.join("telegram-desktop"));
    write_slack_fixtures(&root.join("slack-workspace"));
    write_signal_json_and_sqlite_fixtures(&root.join("signal-backups"));

    // Register the combined folder via AppleMessagesConnector (SourceKind::AppleMessages).
    let mut catalog = Catalog::open(tmp.path().join("catalog.sqlite")).unwrap();
    catalog
        .register_source(
            SourceKind::AppleMessages,
            root.to_str().unwrap(),
            Some("chats"),
        )
        .unwrap();
    let interpreters = fast_stub_interpreters();
    let report = catalog.sync_source("chats", &interpreters).unwrap();
    assert!(report.errors.is_empty(), "errors: {:?}", report.errors);
    assert!(
        report.indexed >= 10,
        "expected >=10 items, got {}",
        report.indexed
    );

    // Second sync is completely idempotent (zero updates/reindexes).
    let idle = catalog.sync_source("chats", &interpreters).unwrap();
    assert_eq!(idle.indexed, 0);
    assert_eq!(idle.updated, 0);
    assert_eq!(idle.marked_stale, 0);

    // 1. WhatsApp: DMY date disambiguation (2024-12-31 vs 2025-01-01), multiline body, attachment,
    // and PEM .key trap excluded.
    let wa_hits = catalog
        .search(&SearchQuery::new("harbor pier tide chart").with_from("Sarah Chen"))
        .unwrap();
    assert_eq!(wa_hits.len(), 1);
    assert!(
        wa_hits[0].locator.contains("/export/whatsapp/"),
        "{}",
        wa_hits[0].locator
    );
    assert!(wa_hits[0].locator.ends_with("/2024-12-31"));

    // Attached RTF document from Android WhatsApp export is indexed & searchable.
    let wa_att = catalog
        .search(&SearchQuery::new("Harbor mooring berths"))
        .unwrap();
    assert_eq!(wa_att.len(), 1);
    assert!(wa_att[0].locator.contains("/export-attachment/whatsapp/"));

    // PEM .key private key must NEVER be indexed.
    let pem = catalog
        .search(&SearchQuery::new("BEGIN PRIVATE KEY"))
        .unwrap();
    assert!(pem.is_empty());

    // 2. Telegram: entity-array text flattening, `--from me` SelfSender, attachment RTF.
    let tg_me = catalog
        .search(&SearchQuery::new("nozzle telemetry").with_from("me"))
        .unwrap();
    assert_eq!(tg_me.len(), 1);
    assert!(tg_me[0].locator.contains("/export/telegram/"));

    let tg_att = catalog
        .search(&SearchQuery::new("Telemetry packet frame"))
        .unwrap();
    assert_eq!(tg_att.len(), 1);
    assert!(tg_att[0].locator.contains("/export-attachment/telegram/"));

    // 3. Slack: `<@U02DEV>` mention resolution, link + `&amp;` unescaping, email/handle `--from`,
    // channel member `--with`, and DM folder naming.
    let slack_email = catalog
        .search(&SearchQuery::new("PR #42 & bench").with_from("sarah@acme.test"))
        .unwrap();
    assert_eq!(slack_email.len(), 1);
    assert!(slack_email[0].locator.contains("/export/slack/"));
    let peek = catalog
        .peek(&everyindex::catalog::PeekRequest::new(
            &slack_email[0].locator,
        ))
        .unwrap();
    let body = &peek.excerpts[0].text;
    assert!(
        body.contains("@Dev Patel"),
        "expected resolved mention: {body}"
    );
    assert!(
        !body.contains("channel_join"),
        "join noise should be skipped: {body}"
    );

    let slack_dm = catalog
        .search(&SearchQuery::new("Private lunch sync").with_participant("Sarah Chen"))
        .unwrap();
    assert_eq!(slack_dm.len(), 1);

    // 4. Signal JSON: phone handle `--from`, `--from me` outgoing, attachment RTF.
    let sig_phone = catalog
        .search(&SearchQuery::new("snowshoe trail guide").with_from("+15552345678"))
        .unwrap();
    assert_eq!(sig_phone.len(), 1);
    assert!(sig_phone[0].locator.contains("/export/signal/"));

    let sig_me = catalog
        .search(&SearchQuery::new("thermos headlamps").with_from("me"))
        .unwrap();
    assert_eq!(sig_me.len(), 1);

    let sig_att = catalog
        .search(&SearchQuery::new("Mountain cabin booking"))
        .unwrap();
    assert_eq!(sig_att.len(), 1);
    assert!(sig_att[0].locator.contains("/export-attachment/signal/"));

    // 5. Signal decrypted Android SQLite backup: incoming (type 10485780 -> Nadia Kim) vs outgoing (type 23 -> me).
    let sig_db_in = catalog
        .search(&SearchQuery::new("acoustic guitar stems").with_from("Nadia Kim"))
        .unwrap();
    assert_eq!(sig_db_in.len(), 1);
    let sig_db_out = catalog
        .search(&SearchQuery::new("Sounds crisp in the chorus").with_from("me"))
        .unwrap();
    assert_eq!(sig_db_out.len(), 1);
}

#[test]
fn cli_kind_aliases_single_file_exports_and_error_guards() {
    let tmp = tempfile::tempdir().unwrap();
    let cat = tmp.path().join("cat.sqlite");
    let wa_file = tmp.path().join("WhatsApp Chat with Cafe.txt");
    fs::write(
        &wa_file,
        "2025-05-01, 10:15 - Barista: Fresh Ethiopian pour-over ready\n",
    )
    .unwrap();

    // Missing <ROOT> for `--kind whatsapp` fails cleanly.
    let missing_root = eidx_bin()
        .args([
            "--catalog",
            cat.to_str().unwrap(),
            "source",
            "add",
            "--kind",
            "whatsapp",
        ])
        .output()
        .unwrap();
    assert!(!missing_root.status.success());
    assert!(
        String::from_utf8_lossy(&missing_root.stderr)
            .contains("chat export source requires an export file or directory")
    );

    // Single-file WhatsApp export via `--kind whatsapp`.
    let add_out = eidx_bin()
        .args([
            "--catalog",
            cat.to_str().unwrap(),
            "source",
            "add",
            "--kind",
            "whatsapp",
            "--name",
            "cafe",
            wa_file.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        add_out.status.success(),
        "{}",
        String::from_utf8_lossy(&add_out.stderr)
    );

    let sync_out = eidx_bin()
        .args(["--catalog", cat.to_str().unwrap(), "sync"])
        .output()
        .unwrap();
    assert!(
        sync_out.status.success(),
        "{}",
        String::from_utf8_lossy(&sync_out.stderr)
    );

    // Searchable under `--source-kind messages`, `--source-kind whatsapp`, and `--source cafe`.
    for kind in ["messages", "whatsapp", "chat"] {
        let hits = run_json(eidx_bin().args([
            "--catalog",
            cat.to_str().unwrap(),
            "--json",
            "search",
            "--source-kind",
            kind,
            "Ethiopian pour-over",
        ]));
        assert_eq!(hits.as_array().unwrap().len(), 1, "kind={kind}");
    }

    // Empty directory with neither chat.db nor exports fails closed on scan.
    let empty = tmp.path().join("empty");
    fs::create_dir_all(&empty).unwrap();
    let conn = AppleMessagesConnector::new(&empty);
    assert!(conn.scan().is_err());

    // Symlinked attachment inside an export directory is never followed.
    #[cfg(unix)]
    {
        let secret = tmp.path().join("outside.rtf");
        fs::write(&secret, r"{\rtf1\ansi TOP SECRET OUTSIDE EXPORT}").unwrap();
        let wa_dir = tmp.path().join("wa-symlink");
        fs::create_dir_all(&wa_dir).unwrap();
        std::os::unix::fs::symlink(&secret, wa_dir.join("link.rtf")).unwrap();
        fs::write(
            wa_dir.join("_chat.txt"),
            "[2025-05-02, 11:00:00] Pat: <attached: link.rtf>\n",
        )
        .unwrap();
        let conn = AppleMessagesConnector::new(&wa_dir);
        let items = conn.scan().unwrap();
        assert_eq!(items.len(), 1, "symlink attachment must be skipped");
        assert_eq!(items[0].media_kind, ItemMediaKind::Text);
        assert!(items[0].locator.contains("/export/whatsapp/"));
    }
}

#[test]
fn real_world_locales_desktop_sqlite_jsonl_large_telegram_slack_and_security_guards() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("edge-exports");

    // 1. WhatsApp European dot dates (ambiguous 05.03.24 -> 2024-03-05 DMY), YYYY/MM/DD, a.m./p.m.,
    //    empty-first-line multiline body, and a PNG image attachment for preview check.
    let wa_eu = root.join("wa-eu");
    fs::create_dir_all(&wa_eu).unwrap();
    fs::write(
        wa_eu.join("_chat.txt"),
        concat!(
            "05.03.24, 9:15 a.m. - Lukas Meyer:\n",
            "Bavarian pretzel dough recipe\n",
            "2024/03/06, 2:30 p.m. - Lukas Meyer: <attached: ./photo.png>\n",
        ),
    )
    .unwrap();
    // Minimal 1x1 PNG bytes.
    let png_bytes: &[u8] = &[
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00, 0x00, 0x90,
        0x77, 0x53, 0xDE, 0x00, 0x00, 0x00, 0x0C, 0x49, 0x44, 0x41, 0x54, 0x08, 0xD7, 0x63, 0xF8,
        0xCF, 0xC0, 0x00, 0x00, 0x03, 0x01, 0x01, 0x00, 0x18, 0xDD, 0x8D, 0xB0, 0x00, 0x00, 0x00,
        0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
    ];
    fs::write(wa_eu.join("photo.png"), png_bytes).unwrap();

    // 2. Telegram full-account export with >20 KiB of contacts BEFORE "chats" + timezone ISO date.
    let tg_big = root.join("tg-big");
    fs::create_dir_all(&tg_big).unwrap();
    let filler_contacts: Vec<String> = (0..300)
        .map(|i| format!(r#"{{"first_name":"Contact{i}","phone_number":"+1555000{i:04}"}}"#))
        .collect();
    fs::write(
        tg_big.join("result.json"),
        format!(
            r#"{{
  "about": "Exported data",
  "personal_information": {{"user_id": "user77", "first_name": "Sam"}},
  "contacts": {{"list": [{}]}},
  "chats": {{
    "list": [{{
      "id": 55,
      "name": "Orbital Team",
      "messages": [{{
        "id": 1,
        "type": "message",
        "date": "2025-06-10T23:30:00-0500",
        "from": "Sam",
        "from_id": "user77",
        "text": "",
        "text_entities": [{{"type": "plain", "text": "Apogee burn verified"}}],
        "file": "(File exceeds maximum size. Change data exporting settings to download.)"
      }}]
    }}]
  }}
}}"#,
            filler_contacts.join(",")
        ),
    )
    .unwrap();

    // 3. Slack single-channel dir (empty first day `[]`, `<#C01|>`, `<!here>`, `&amp;lt;`) +
    //    second workspace with identically named channel to confirm zero chat_slug collision.
    let slack_a = root.join("slack-work");
    fs::create_dir_all(slack_a.join("general")).unwrap();
    fs::write(
        slack_a.join("channels.json"),
        r#"[{"id":"C01","name":"general","members":[]}]"#,
    )
    .unwrap();
    fs::write(slack_a.join("general/2025-07-01.json"), "[]").unwrap();
    fs::write(
        slack_a.join("general/2025-07-02.json"),
        r#"[{"type":"message","username":"ops","text":"<!here> check <#C01|> literal &amp;lt;tag&amp;gt;","ts":"1751450000.000001"}]"#,
    )
    .unwrap();

    let slack_b = root.join("slack-personal");
    fs::create_dir_all(slack_b.join("general")).unwrap();
    fs::write(
        slack_b.join("channels.json"),
        r#"[{"id":"C01","name":"general","members":[]}]"#,
    )
    .unwrap();
    fs::write(
        slack_b.join("general/2025-07-02.json"),
        r#"[{"type":"message","username":"home","text":"Weekend kayak launch","ts":"1751450000.000001"}]"#,
    )
    .unwrap();

    // 4. Signal JSONL + Signal Desktop SQLite (name=NULL, profileFullName, sourceServiceId, received_at).
    let sig_dir = root.join("sig-more");
    fs::create_dir_all(&sig_dir).unwrap();
    fs::write(
        sig_dir.join("stream.jsonl"),
        concat!(
            r#"{"conversation":"Book Club","timestamp":"2025-08-01T12:00:00Z","sender":"Clara","body":"Reading Dune Messiah next"}"#,
            "\n",
        ),
    )
    .unwrap();
    let ddb = Connection::open(sig_dir.join("desktop.sqlite")).unwrap();
    ddb.execute_batch(
        "CREATE TABLE conversations(id TEXT, name TEXT, profileFullName TEXT, e164 TEXT, serviceId TEXT);
         CREATE TABLE messages(conversationId TEXT, sent_at INTEGER, received_at INTEGER, type TEXT, source TEXT, sourceServiceId TEXT, body TEXT);
         INSERT INTO conversations VALUES('uuid-1', NULL, 'Priya Rao', '+15551112222', 'svc-priya');
         INSERT INTO messages VALUES('uuid-1', NULL, 1754100000000, 'incoming', NULL, 'svc-priya', 'Espresso grinder calibrated');",
    )
    .unwrap();

    let mut catalog = Catalog::open(tmp.path().join("edge.sqlite")).unwrap();
    catalog
        .register_source(
            SourceKind::AppleMessages,
            root.to_str().unwrap(),
            Some("edge"),
        )
        .unwrap();
    let interpreters = fast_stub_interpreters();
    let report = catalog.sync_source("edge", &interpreters).unwrap();
    assert!(report.errors.is_empty(), "{:?}", report.errors);

    // WhatsApp DMY `05.03.24` -> `2024-03-05` (not `2024-05-03`)!
    let wa_hit = catalog
        .search(&SearchQuery::new("Bavarian pretzel dough"))
        .unwrap();
    assert_eq!(wa_hit.len(), 1);
    assert!(
        wa_hit[0].locator.ends_with("/2024-03-05"),
        "{}",
        wa_hit[0].locator
    );

    // Telegram >16 KiB contacts + `-0500` offset pushes `2025-06-10T23:30:00-0500` to `2025-06-11` UTC!
    let tg_hit = catalog
        .search(&SearchQuery::new("Apogee burn verified").with_from("me"))
        .unwrap();
    assert_eq!(tg_hit.len(), 1);
    assert!(
        tg_hit[0].locator.ends_with("/2025-06-11"),
        "{}",
        tg_hit[0].locator
    );

    // Slack `<!here>`, `<#C01|>`, `&amp;lt;` single-unescape, and separate slugs across workspaces.
    let sl_a = catalog
        .search(&SearchQuery::new("literal &lt;tag&gt;"))
        .unwrap();
    assert_eq!(sl_a.len(), 1);
    let sl_a_peek = catalog
        .peek(&everyindex::catalog::PeekRequest::new(&sl_a[0].locator))
        .unwrap();
    assert!(sl_a_peek.excerpts[0].text.contains("@here check #general"));
    assert!(sl_a_peek.excerpts[0].text.contains("&lt;tag&gt;"));

    let sl_b = catalog
        .search(&SearchQuery::new("Weekend kayak launch"))
        .unwrap();
    assert_eq!(sl_b.len(), 1);
    assert_ne!(sl_a[0].locator, sl_b[0].locator);

    // Signal JSONL + Signal Desktop SQLite (`profileFullName` + `sourceServiceId` + `received_at`).
    let jl_hit = catalog
        .search(&SearchQuery::new("Dune Messiah").with_from("Clara"))
        .unwrap();
    assert_eq!(jl_hit.len(), 1);
    let desk_hit = catalog
        .search(&SearchQuery::new("Espresso grinder calibrated").with_from("Priya Rao"))
        .unwrap();
    assert_eq!(desk_hit.len(), 1);

    // Image attachment preview path (`AppleMessagesConnector::previews`) works without reading text.
    let img_items = AppleMessagesConnector::new(&root)
        .scan()
        .unwrap()
        .into_iter()
        .filter(|i| i.media_kind == ItemMediaKind::Image)
        .collect::<Vec<_>>();
    assert_eq!(img_items.len(), 1);
    let preview_file = AppleMessagesConnector::new(&root)
        .materialize_preview(&img_items[0].locator)
        .unwrap();
    assert!(preview_file.path().is_file());

    // Incremental deletion marks removed export day stale and scrubs its text from Peek.
    fs::remove_file(sig_dir.join("stream.jsonl")).unwrap();
    let del_report = catalog.sync_source("edge", &interpreters).unwrap();
    assert!(del_report.marked_stale >= 1);
    assert!(
        catalog
            .search(&SearchQuery::new("Dune Messiah"))
            .unwrap()
            .is_empty()
    );
    let stale_peek = catalog
        .peek(&everyindex::catalog::PeekRequest::new(&jl_hit[0].locator))
        .unwrap();
    assert!(stale_peek.excerpts.is_empty());

    // Security: generic log file is NOT detected as WhatsApp, and recursive-CTE VIEW SQLite is rejected.
    let fake_log = tmp.path().join("server.txt");
    fs::write(&fake_log, "[2025-01-01, 10:00:00] Server booted ok\n").unwrap();
    assert!(!everyindex::connector::chat_exports::is_chat_export_root(
        &fake_log
    ));

    let view_db_path = tmp.path().join("evil_view.sqlite");
    let vdb = Connection::open(&view_db_path).unwrap();
    vdb.execute_batch(
        "CREATE VIEW messages AS WITH RECURSIVE cnt(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM cnt) SELECT 'c' AS conversationId, 1754100000000 AS sent_at, 'incoming' AS type, 'a' AS source, 'boom' AS body FROM cnt;",
    )
    .unwrap();
    assert!(!everyindex::connector::chat_exports::is_chat_export_root(
        &view_db_path
    ));

    // CLI `--kind whatsapp` rejects a Slack directory (platform mismatch guard).
    let cli_cat = tmp.path().join("cli-guard.sqlite");
    let mismatch = eidx_bin()
        .args([
            "--catalog",
            cli_cat.to_str().unwrap(),
            "source",
            "add",
            "--kind",
            "whatsapp",
            slack_a.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(!mismatch.status.success());
    assert!(
        String::from_utf8_lossy(&mismatch.stderr).contains("no WhatsApp export found"),
        "stderr: {}",
        String::from_utf8_lossy(&mismatch.stderr)
    );
}
