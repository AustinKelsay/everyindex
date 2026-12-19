//! Only synthetic contact data. Contacts must always be explicitly registered.
mod common;

use everyindex::connector::{
    Connector, ConnectorError, ContactsConnector, ParticipantRole,
    contacts::{Authorization, LiveContacts},
};

use everyindex::interpreter::{InterpreterError, TEXT_EMBEDDING_DIM, TextEmbeddingInterpreter};
use serde_json::Value;
use std::{
    fs,
    path::Path,
    sync::{Arc, Mutex},
};

struct CabinPdf;
impl everyindex::interpreter::PdfInterpreter for CabinPdf {
    fn name(&self) -> &str {
        "synthetic-pdf"
    }
    fn version(&self) -> &str {
        "1"
    }
    fn extract_text(&self, _: &Path) -> Result<String, InterpreterError> {
        Ok("cabin map".into())
    }
}

#[derive(Clone, Default)]
struct Embeddings(Arc<Mutex<Vec<String>>>);

impl TextEmbeddingInterpreter for Embeddings {
    fn name(&self) -> &str {
        "synthetic"
    }
    fn version(&self) -> &str {
        "1"
    }
    fn embed_documents(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, InterpreterError> {
        self.0.lock().unwrap().extend_from_slice(texts);
        texts.iter().map(|text| self.embed_query(text)).collect()
    }
    fn embed_query(&self, _: &str) -> Result<Vec<f32>, InterpreterError> {
        let mut vector = vec![0.; TEXT_EMBEDDING_DIM];
        vector[0] = 1.;
        Ok(vector)
    }
}

fn cli(home: &Path, args: &[&str]) -> std::process::Output {
    common::eidx_bin()
        .env("HOME", home)
        .arg("--catalog")
        .arg(home.join("catalog.sqlite"))
        .arg("--json")
        .args(args)
        .output()
        .unwrap()
}

fn run(home: &Path, args: &[&str]) -> Value {
    let out = cli(home, args);
    assert!(
        out.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

#[test]
fn contacts_cli_indexes_only_the_public_directory_fields() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    let export = home.join("people.vcf");
    let card = concat!(
        "BEGIN:VCARD\r\nVERSION:3.0\r\nUID:opaqueid\r\n",
        "FN:Sarah Con\r\n nor\r\nN:Connor;Sarah;Zoë;;\r\n",
        "NICKNAME:Sal,Sally\r\nORG:Acme\\, Inc.;R\\;D\\nWest\\\\East\r\n",
        "ITEM1.EMAIL;TYPE=HOME:Sarah@ex\r\n\tample.test\r\nEMAIL:work@example.test\n",
        "TEL;TYPE=CELL:+1 (555) 010-0123\nTEL;VALUE=uri:tel:+1555010\n 0456\n",
        "NOTE:secretjournal\r\n FN:secretfold\r\nPHOTO;ENCODING=b:secretphoto\n\tsecretdata\n",
        "NOTE;ENCODING=\"QUOTED-PRINTABLE\":private=\r\nFN:secrettail\r\nEND:VCARD\r\n",
    );
    fs::write(&export, card).unwrap();
    let out = cli(
        home,
        &[
            "source",
            "add",
            "--kind",
            "contacts",
            export.to_str().unwrap(),
            "--name",
            "people",
        ],
    );
    let notice = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{notice}");
    assert!(
        notice.contains("searchable") && notice.contains("Tailnet"),
        "{notice}"
    );
    let source: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(source["kind"], "contacts");
    assert_eq!(
        source["root_locator"],
        export.canonicalize().unwrap().to_str().unwrap()
    );
    run(home, &["sync", "--source", "people"]);
    let hits = run(home, &["search", "Sarah", "--source-kind", "contacts"]);
    assert_eq!(hits.as_array().unwrap().len(), 1);
    let locator = hits[0]["locator"].as_str().unwrap();
    assert!(locator.starts_with("contacts://") && !locator.contains("opaqueid"));
    let peek = run(home, &["peek", locator]);
    let text = peek["excerpts"][0]["text"].as_str().unwrap();
    for field in [
        "Sarah Connor",
        "Zoë",
        "Sal",
        "Sally",
        "Acme, Inc.",
        "R;D",
        "West\\East",
        "sarah@example.test",
        "work@example.test",
        "+15550100123",
        "+15550100456",
    ] {
        assert!(text.contains(field), "{field}: {text}");
    }
    for private in [
        "opaqueid",
        "secretjournal",
        "secretfold",
        "secretphoto",
        "secretdata",
        "secrettail",
    ] {
        assert!(!peek.to_string().contains(private));
        assert_eq!(run(home, &["search", private]), serde_json::json!([]));
    }
    assert_eq!(fs::read_to_string(export).unwrap(), card);
}

#[test]
fn contacts_directory_recovers_at_card_boundaries_and_uses_stable_identifiers() {
    use everyindex::connector::SourceKind;
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("exports");
    fs::create_dir(&dir).unwrap();
    let path = dir.join("book.VCF");
    let cards = concat!(
        "BEGIN:VCARD\nFN:Invalid\nEMAIL:garbage\nTEL:me\nEND:VCARD\n",
        "BEGIN:VCARD\nFN:No Identifier\nEND:VCARD\n",
        "BEGIN:VCARD\nFN:Interrupted\nEMAIL:lost@example.test\n",
        "BEGIN:VCARD\nVERSION:3.0\nN:Rivera;Ana;;;\n",
        "FN;CHARSET=UTF-8;ENCODING=QUOTED-PRINTABLE:Jos=C3=A9=20=\nRivera\n",
        "NICKNAME:Pepe,Jo Jo\nitem2.EMAIL;TYPE=\"home:work\":JO@EXAMPLE.TEST\n",
        "EMAIL:jo@example.test\nTEL:+1 (555) 111-2222\nEND:VCARD\n",
        "BEGIN:VCARD\nFN:Missing end\nUID:bad\n",
    );
    fs::write(&path, cards).unwrap();
    fs::write(
        dir.join("two.vcf"),
        "BEGIN:VCARD\nUID:unique\nFN:Directory only\nEND:VCARD\n",
    )
    .unwrap();
    fs::write(
        dir.join("ignore.txt"),
        "BEGIN:VCARD\nUID:other\nFN:Ignored\nEND:VCARD\n",
    )
    .unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(dir.join("ignore.txt"), dir.join("link.vcf")).unwrap();
    let source = ContactsConnector::new(&dir);
    assert_eq!(source.kind(), SourceKind::Contacts);
    let items = source.scan().unwrap();
    assert_eq!(items.len(), 2);
    let people = source.participants().unwrap();
    let (locator, rows) = people.iter().find(|(_, rows)| !rows.is_empty()).unwrap();
    assert_eq!(rows.len(), 2);
    assert!(
        rows.iter()
            .all(|p| p.role == ParticipantRole::ContactIdentity
                && p.display_name.as_deref() == Some("José Rivera"))
    );
    for handle in ["jo@example.test", "+15551112222"] {
        assert!(rows.iter().any(|p| p.handle == handle));
    }
    fs::write(&path, cards.replace("Jos=C3=A9", "Josef")).unwrap();
    assert!(source.scan().unwrap().iter().any(|i| i.locator == *locator));
    let home = tmp.path();
    assert!(
        !cli(
            home,
            &[
                "source",
                "add",
                "--kind",
                "contacts",
                dir.join("ignore.txt").to_str().unwrap()
            ]
        )
        .status
        .success()
    );
    for alias in ["vcard", "apple-contacts", "apple_contacts"] {
        assert_eq!(
            run(
                home,
                &["source", "add", "--kind", alias, dir.to_str().unwrap()]
            )["kind"],
            "contacts"
        );
    }
    run(home, &["sync"]);
    assert_eq!(
        run(home, &["search", "--source-kind", "vcard"])
            .as_array()
            .unwrap()
            .len(),
        2
    );
}

#[test]
fn contacts_resolve_chat_days_attachments_and_mail_only_at_query_time() {
    use everyindex::{
        catalog::{Catalog, PeekRequest, SearchQuery},
        connector::SourceKind,
    };
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    let (chat, mail) = conversations(home);
    let path = home.join("contacts.vcf");
    let first = "BEGIN:VCARD\nUID:one\nFN:Sarah Connor\nN:Connor;Sára;;;\nNICKNAME:Sal,Sunny Day\nEMAIL:First@Example.Test\nTEL:+1 (555) 010-0123\nEND:VCARD\n";
    let second = "BEGIN:VCARD\nUID:two\nFN:Sarah Lee\nEMAIL:second@example.test\nEND:VCARD\n";
    fs::write(&path, format!("{first}{second}")).unwrap();
    let mut catalog = Catalog::open(home.join("catalog.sqlite")).unwrap();
    let embeddings = Embeddings::default();
    let suite = everyindex::interpreter::InterpreterSuite::new(
        Box::new(common::NoopOcr),
        Box::new(CabinPdf),
    )
    .with_text_embedding(Box::new(embeddings.clone()));
    for (root, kind, name) in [
        (&chat, SourceKind::AppleMessages, "chat"),
        (&mail, SourceKind::AppleMail, "mail"),
    ] {
        catalog
            .register_source(kind, root.to_str().unwrap(), Some(name))
            .unwrap();
    }
    catalog.sync_all_sources(&suite).unwrap();
    let with = |name: &str| SearchQuery::new("").with_participant(name);
    let from = |name: &str| SearchQuery::new("").with_from(name);
    assert!(catalog.search(&with("Sarah")).unwrap().is_empty());
    let originals = catalog
        .search(&SearchQuery::new("cabin"))
        .unwrap()
        .into_iter()
        .map(|hit| catalog.peek(&PeekRequest::new(hit.locator)).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(originals.len(), 4);
    assert!(!embeddings.0.lock().unwrap().is_empty());
    catalog.set_text_interpreter(Some(Box::new(embeddings.clone())));
    let dense = |name: &str| SearchQuery::new("retreat").with_participant(name);
    let original_vectors = catalog.search(&dense("+15550100123")).unwrap();
    assert_eq!(original_vectors.len(), 2);
    catalog.set_text_interpreter(None);
    run(
        home,
        &[
            "source",
            "add",
            "--kind",
            "contacts",
            path.to_str().unwrap(),
            "--name",
            "people",
        ],
    );
    let sync = || run(home, &["sync", "--source", "people"]);
    sync();
    for query in [from("Sarah"), with("Sarah")] {
        let hits = catalog.search(&query).unwrap();
        assert_eq!(hits.len(), 4, "{hits:?}");
        assert!(hits.iter().all(|m| m.source_name != "people"));
    }
    for name in [
        "Sarah Connor",
        "SÁRA",
        "sára connor",
        "Sal",
        "Sunny Day",
        "Day",
    ] {
        assert_eq!(catalog.search(&from(name)).unwrap().len(), 3, "{name}");
    }
    assert_eq!(catalog.search(&from("Lee")).unwrap().len(), 1);
    assert_eq!(catalog.search(&with("Lee")).unwrap().len(), 2);
    for args in [
        &[
            "--query-log",
            "search",
            "cabin",
            "--source-kind",
            "messages",
            "--with",
            "Sarah",
        ][..],
        &["search", "messages with Sarah about the cabin last month"],
    ] {
        let hits = run(home, args);
        assert_eq!(hits.as_array().unwrap().len(), 2, "{hits}");
        assert!(hits.to_string().contains("/chat/") && hits.to_string().contains("/attachment/"));
    }
    let log = fs::read_to_string(home.join("query_log.jsonl")).unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&log).unwrap()["filters"]["with"],
        "Sarah"
    );
    assert!(!log.contains("15550100123") && !log.contains("example.test"));
    let card = catalog.search(&SearchQuery::new("Connor")).unwrap()[0].clone();
    fs::write(&path, first.replace("Sal,", "Sol,")).unwrap();
    sync();
    assert!(catalog.search(&with("Sal")).unwrap().is_empty());
    assert_eq!(catalog.search(&with("Sol")).unwrap().len(), 3);
    assert!(catalog.search(&from("Lee")).unwrap().is_empty());
    let renamed = first.replace("Sarah", "Clara");
    fs::write(&path, &renamed).unwrap();
    embeddings.0.lock().unwrap().clear();
    catalog.sync_source("people", &suite).unwrap();
    let embedded = embeddings.0.lock().unwrap().clone();
    assert!(
        !embedded.is_empty() && embedded.iter().all(|t| t.contains("Clara")),
        "{embedded:?}"
    );
    catalog.set_text_interpreter(Some(Box::new(embeddings.clone())));
    assert_eq!(
        catalog.search(&dense("Clara").with_source("chat")).unwrap(),
        original_vectors
    );
    assert_eq!(
        catalog
            .search(&dense("Clara").with_source("mail"))
            .unwrap()
            .len(),
        1
    );
    catalog.set_text_interpreter(None);
    assert!(catalog.search(&with("Sarah")).unwrap().is_empty());
    assert_eq!(catalog.search(&with("Clara")).unwrap().len(), 3);
    assert_eq!(
        catalog.search(&SearchQuery::new("Clara")).unwrap()[0].item_id,
        card.item_id
    );
    for original in originals {
        assert_eq!(
            catalog.peek(&PeekRequest::new(&original.locator)).unwrap(),
            original
        );
    }
    fs::write(&path, "").unwrap();
    sync();
    assert!(catalog.search(&with("Clara")).unwrap().is_empty());
    assert_eq!(catalog.search(&with("+15550100123")).unwrap().len(), 2);
    assert!(
        catalog
            .peek(&PeekRequest::new(&card.locator))
            .unwrap()
            .excerpts
            .is_empty()
    );
    fs::write(&path, &renamed).unwrap();
    sync();
    assert_eq!(catalog.search(&with("Clara")).unwrap().len(), 3);
    run(home, &["source", "remove", "people"]);
    assert!(catalog.search(&with("Clara")).unwrap().is_empty());
    assert_eq!(catalog.search(&with("+15550100123")).unwrap().len(), 2);
    assert_eq!(
        catalog.stats().unwrap().schema_version,
        everyindex::catalog::CURRENT_SCHEMA_VERSION
    );
}

#[test]
fn live_registration_is_platform_specific_and_never_scans() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    for args in [
        &["source", "add", "--kind", "contacts"][..],
        &["source", "add", "--kind", "apple-contacts"],
        &[
            "source",
            "add",
            "--kind",
            "contacts",
            "macos-contacts://default",
        ],
    ] {
        let out = cli(home, args);
        let notice = String::from_utf8_lossy(&out.stderr);
        if cfg!(target_os = "macos") {
            assert!(out.status.success(), "{notice}");
            let source: Value = serde_json::from_slice(&out.stdout).unwrap();
            assert_eq!(source["kind"], "contacts");
            assert_eq!(source["root_locator"], "macos-contacts://default");
            assert_eq!(source["last_synced_at_ms"], Value::Null);
            assert!(notice.contains("Tailnet") && notice.contains("searchable"));
        } else {
            assert!(!out.status.success());
            assert!(
                notice.contains("macOS") && notice.contains(".vcf file or directory"),
                "{notice}"
            );
        }
    }
    assert_eq!(
        run(home, &["source", "list"]).as_array().unwrap().len(),
        usize::from(cfg!(target_os = "macos"))
    );
    assert!(
        !cli(home, &["source", "add", "--kind", "vcard"])
            .status
            .success()
    );
    for kind in ["contacts", "vcard"] {
        assert!(
            !cli(home, &["source", "add", "--kind", kind, " "])
                .status
                .success()
        );
    }
    let directory = home.join("people");
    fs::create_dir(&directory).unwrap();
    run(
        home,
        &[
            "source",
            "add",
            "--kind",
            "contacts",
            directory.to_str().unwrap(),
        ],
    );
    let conflict = cli(
        home,
        &["source", "add", directory.join(".").to_str().unwrap()],
    );
    assert!(!conflict.status.success());
    assert!(String::from_utf8_lossy(&conflict.stderr).contains("already registered as contacts"));
}

#[cfg(target_os = "macos")]
#[test]
fn apple_contacts_status_links_and_returns_a_known_state_without_fetching() {
    use everyindex::connector::contacts::apple_contacts_status;
    assert_ne!(apple_contacts_status(), Authorization::Unknown);
}

struct SyntheticBook {
    status: Authorization,
    json: Mutex<String>,
}

impl SyntheticBook {
    fn new(status: Authorization, json: &str) -> Arc<Self> {
        Arc::new(Self {
            status,
            json: Mutex::new(json.into()),
        })
    }
}

impl LiveContacts for SyntheticBook {
    fn authorization(&self) -> Authorization {
        self.status
    }

    fn fetch_json(&self) -> Result<Vec<u8>, ConnectorError> {
        assert!(
            self.status.readable(),
            "must never enumerate without access"
        );
        Ok(self.json.lock().unwrap().as_bytes().to_vec())
    }
}

#[test]
fn live_scan_projects_only_directory_fields_and_refuses_unauthorized_reads() {
    use Authorization::*;
    for status in [NotDetermined, Restricted, Denied, Unknown] {
        let connector = ContactsConnector::live(SyntheticBook::new(status, "[]"));
        let error = connector.scan().unwrap_err().to_string();
        assert!(
            error.contains(status.as_str())
                && error.contains("System Settings -> Privacy & Security -> Contacts"),
            "{error}"
        );
    }
    for status in [Limited, Authorized] {
        let book = SyntheticBook::new(
            status,
            r#"[
            {"identifier":"do-not-index","prefix":" Dr. ","given":"Zoë","middle":"May",
             "family":"García","suffix":"Jr.","nickname":"Z, Zee","organization":"A;B",
             "emails":["First@example.test","second@example.test","BAD","a@@b","first@example.test"],
             "phones":["+1 (555) 010-1234","555.4321","abc"],
             "note":"private","photo":"private","imageData":"private","postalAddresses":["private"]},
            {"identifier":"org","organization":"Solo"},
            {"identifier":"empty","emails":["bad"],"phones":["bad"]}
        ]"#,
        );
        let connector = ContactsConnector::live(book.clone());
        let items = connector.scan().unwrap();
        assert_eq!(items.len(), 2);
        assert!(
            items
                .iter()
                .all(|i| i.locator.starts_with("contacts://macos/")
                    && !i.locator.contains("do-not-index"))
        );
        *book.json.lock().unwrap() = "malformed".into();
        let people = connector.participants().unwrap();
        let (locator, rows) = people.iter().find(|(_, rows)| !rows.is_empty()).unwrap();
        assert_eq!(rows.len(), 4);
        assert!(
            rows.iter()
                .all(|p| p.role == ParticipantRole::ContactIdentity
                    && p.display_name.as_deref() == Some("Dr. Zoë May García Jr.")
                    && p.aliases == ["Z, Zee"])
        );
        let text = fs::read_to_string(connector.materialize(locator).unwrap().path()).unwrap();
        assert_eq!(
            text,
            "Dr. Zoë May García Jr.\nZ, Zee\nA;B\n+15550101234\n5554321\nfirst@example.test\nsecond@example.test"
        );
        assert!(connector.scan().is_err());
    }
}

fn conversations(home: &Path) -> (std::path::PathBuf, std::path::PathBuf) {
    let chat = home.join("chat");
    let mail = home.join("mail");
    fs::create_dir(&chat).unwrap();
    fs::create_dir(&mail).unwrap();
    fs::write(chat.join("cabin.pdf"), b"synthetic").unwrap();
    rusqlite::Connection::open(chat.join("chat.db")).unwrap().execute_batch(
        "CREATE TABLE chat(chat_identifier);
         CREATE TABLE handle(id);
         CREATE TABLE chat_message_join(chat_id,message_id);
         CREATE TABLE message(date INTEGER, text, handle_id, is_from_me);
         CREATE TABLE attachment(filename);
         CREATE TABLE message_attachment_join(message_id,attachment_id);
         INSERT INTO chat VALUES('+15550100123');
         INSERT INTO handle VALUES('+15550100123');
         INSERT INTO message VALUES(unixepoch('now','start of month','-1 day')-978307200,'cabin',1,0);
         INSERT INTO chat_message_join VALUES(1,1);
         INSERT INTO attachment VALUES('cabin.pdf');
         INSERT INTO message_attachment_join VALUES(1,1);"
    ).unwrap();
    fs::write(
        mail.join("one.eml"),
        "From: first@example.test\nTo: second@example.test\n\ncabin",
    )
    .unwrap();
    fs::write(mail.join("two.eml"), "From: second@example.test\n\ncabin").unwrap();
    (chat, mail)
}

#[test]
fn live_sync_alone_resolves_renames_and_deletions_across_mail_and_messages() {
    use everyindex::{
        catalog::Catalog,
        connector::{SourceKind, contacts::LIVE_ROOT},
    };
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    let (chat, mail) = conversations(home);
    let json = r#"[
        {"identifier":"hiddenone","given":"Sarah","family":"Connor","nickname":"Sal",
         "phones":["+1 (555) 010-0123"],"emails":["FIRST@EXAMPLE.TEST"]},
        {"identifier":"hiddentwo","given":"Sarah","family":"Lee","emails":["second@example.test"]}
    ]"#;
    let book = SyntheticBook::new(Authorization::Limited, json);
    let mut catalog = Catalog::open(home.join("catalog.sqlite"))
        .unwrap()
        .with_live_contacts(book.clone());
    let suite = everyindex::interpreter::InterpreterSuite::new(
        Box::new(common::NoopOcr),
        Box::new(CabinPdf),
    );
    for (kind, root, name) in [
        (SourceKind::AppleMessages, chat.to_str().unwrap(), "chat"),
        (SourceKind::AppleMail, mail.to_str().unwrap(), "mail"),
        (SourceKind::Contacts, LIVE_ROOT, "people"),
    ] {
        catalog.register_source(kind, root, Some(name)).unwrap();
    }
    catalog.sync_all_sources(&suite).unwrap();
    let cards = |name| run(home, &["search", name, "--source-kind", "contacts"]);
    let count = |kind, flag, name| {
        run(home, &["search", "--source-kind", kind, flag, name])
            .as_array()
            .unwrap()
            .len()
    };
    assert_eq!(cards("Sarah").as_array().unwrap().len(), 2);
    let original = cards("Connor");
    assert!(!original.to_string().contains("hiddenone"));
    assert!(
        original[0]["locator"]
            .as_str()
            .unwrap()
            .starts_with("contacts://macos/")
    );
    for flag in ["--with", "--from"] {
        assert_eq!(count("messages", flag, "Sarah"), 2);
        assert_eq!(count("mail", flag, "Sarah"), 2);
        assert_eq!(count("mail", flag, "Sal"), 1);
    }
    *book.json.lock().unwrap() = "broken".into();
    assert!(catalog.sync_source("people", &suite).is_err());
    assert_eq!(count("mail", "--from", "Sarah"), 2);
    *book.json.lock().unwrap() = json.replace("Sarah", "Clara");
    catalog.sync_source("people", &suite).unwrap();
    assert_eq!(cards("Connor")[0]["locator"], original[0]["locator"]);
    assert_eq!(cards("Sarah"), serde_json::json!([]));
    for kind in ["messages", "mail"] {
        assert_eq!(count(kind, "--with", "Sarah"), 0);
        assert_eq!(count(kind, "--from", "Clara"), 2);
    }
    *book.json.lock().unwrap() = "[]".into();
    catalog.sync_source("people", &suite).unwrap();
    assert_eq!(cards("Clara"), serde_json::json!([]));
    assert_eq!(count("messages", "--with", "Clara"), 0);
    assert_eq!(count("mail", "--from", "Clara"), 0);
    assert_eq!(count("mail", "--from", "first@example.test"), 1);
    assert_eq!(
        catalog.stats().unwrap().schema_version,
        everyindex::catalog::CURRENT_SCHEMA_VERSION
    );
}

#[test]
fn doctor_and_dry_run_agree_on_contacts_without_opening_a_catalog() {
    let home = tempfile::tempdir().unwrap();
    let setup = run(home.path(), &["setup", "--dry-run"]);
    let doctor = run(
        home.path(),
        &["--ollama-url", "http://127.0.0.1:1", "doctor"],
    );
    let choices = setup["choices"].as_array().unwrap();
    assert!(
        choices
            .iter()
            .any(|c| c["label"] == "Contacts (.vcf export)" && c["readiness"] == "explicit")
    );
    let live = choices
        .iter()
        .find(|c| c["label"] == "Apple Contacts (live macOS)");
    let check = doctor["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == "apple_contacts");
    if cfg!(target_os = "macos") {
        let choice = live.unwrap();
        assert_eq!(choice["kind"], "contacts");
        assert_eq!(choice["selected"], false);
        assert_eq!(choice["readiness"], check.unwrap()["detail"]);
        assert!(choice.get("root").is_none());
    } else {
        assert!(live.is_none() && check.is_none());
    }
    assert!(!home.path().join("catalog.sqlite").exists());
}
