//! Local, synthetic Sources only. Even CLI defaults use a temporary HOME.
mod common;
use everyindex::catalog::{Catalog, PeekRequest, SearchQuery};
use everyindex::connector::{
    AppleMailConnector, AppleMessagesConnector, Connector, ItemMediaKind, SourceKind,
};
use everyindex::interpreter::InterpreterSuite;
use rusqlite::Connection;
use std::{fs, path::Path};

fn messages(root: &Path) -> Connection {
    fs::create_dir_all(root).unwrap();
    let db = Connection::open(root.join("chat.db")).unwrap();
    db.execute_batch("PRAGMA journal_mode=WAL; PRAGMA locking_mode=EXCLUSIVE;
    CREATE TABLE chat(display_name,chat_identifier);
    CREATE TABLE handle(id);
    CREATE TABLE chat_message_join(chat_id,message_id);
    CREATE TABLE message(date INTEGER, text, attributedBody BLOB, handle_id, is_from_me, date_retracted, associated_message_type);
    INSERT INTO chat VALUES('Field Team','group42');
    INSERT INTO handle VALUES('fern@example.org');
    INSERT INTO message VALUES(725760060000000123,'Marigold',NULL,0,1,0,0),
        (725760000,NULL,NULL,1,0,0,0),
        (725760120,'Withdrawn',NULL,1,0,1,0),
        (725760180,'',NULL,1,0,0,2001);
    INSERT INTO chat_message_join VALUES(1,1),(1,2),(1,3),(1,4);").unwrap();
    let archive = b"\x04\x0bstreamtyped\x81\xe8\x03\x84\x01@\x84\x84\x84\x0fNSMutableString\x01\x84\x84\x08NSString\x01\x95\x84\x01+\x07Orchard\x86\x84\x0cNSDictionary";
    db.execute(
        "UPDATE message SET attributedBody=? WHERE rowid=2",
        [archive.as_slice()],
    )
    .unwrap();
    db
}

#[test]
fn live_messages_group_by_utc_day_and_refresh_in_place() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let db = messages(root);
    db.execute_batch("BEGIN EXCLUSIVE; UPDATE message SET text='uncommitted' WHERE rowid=1")
        .unwrap();
    let before = fs::read(root.join("chat.db-wal")).unwrap();
    let source = AppleMessagesConnector::new(root.join("chat.db"));
    let items = source.scan().unwrap();
    assert_eq!(items.len(), 1);
    let day = &items[0];
    assert_eq!(day.relative_path, "Field Team/2024-01-01.txt");
    assert_eq!(day.media_kind, ItemMediaKind::Text);
    assert!(day.locator.starts_with("messages://"));
    let file = source.materialize(&day.locator).unwrap();
    let text = fs::read_to_string(file.path()).unwrap();
    assert!(
        text.contains("[00:00] fern@example.org: Orchard\n[00:01] Me: Marigold"),
        "{text}"
    );
    assert!(!text.contains("Withdrawn"));
    let mut catalog = Catalog::open(":memory:").unwrap();
    catalog
        .register_source(
            SourceKind::AppleMessages,
            root.join("chat.db").to_str().unwrap(),
            Some("chat"),
        )
        .unwrap();
    let suite = InterpreterSuite::native();
    assert_eq!(catalog.sync_source("chat", &suite).unwrap().indexed, 1);
    let hit = &catalog.search(&SearchQuery::new("Orchard")).unwrap()[0];
    let peek = catalog.peek(&PeekRequest::new(&hit.locator)).unwrap();
    assert_eq!(
        peek.media.unwrap().captured_at_ns,
        Some(1704067260000000123)
    );
    assert_eq!(catalog.sync_source("chat", &suite).unwrap().skipped, 1);
    assert_eq!(fs::read(root.join("chat.db-wal")).unwrap(), before);
    assert!(!root.join("chat.db-shm").exists());
    db.execute_batch("ROLLBACK; INSERT INTO message(date,text) VALUES(725760240,'Snowdrop'),(725846400,'Tuesday'); INSERT INTO chat_message_join VALUES(1,5),(1,6)").unwrap();
    let report = catalog.sync_source("chat", &suite).unwrap();
    assert_eq!((report.updated, report.indexed), (1, 1));
    assert_eq!(
        catalog.search(&SearchQuery::new("Snowdrop")).unwrap()[0].item_id,
        hit.item_id
    );
    db.execute_batch("UPDATE message SET date_retracted=1")
        .unwrap();
    assert_eq!(catalog.sync_source("chat", &suite).unwrap().marked_stale, 2);
    assert!(
        catalog
            .peek(&PeekRequest::new(&hit.locator))
            .unwrap()
            .excerpts
            .is_empty()
    );
}

// Distinct one-pixel PNGs keep all three images in the visual candidate set.
const RED: &[u8] = b"\x89PNG\x0d\x0a\x1a\x0a\x00\x00\x00\x0dIHDR\x00\x00\x00\x01\x00\x00\x00\x01\x08\x02\x00\x00\x00\x90wS\xde\x00\x00\x00\x0cIDATx\x9cc\xf8\xcf\xc0\x00\x00\x03\x01\x01\x00\x18\xdd\x8d\xb0\x00\x00\x00\x00IEND\xaeB`\x82";
const BLUE: &[u8] = b"\x89PNG\x0d\x0a\x1a\x0a\x00\x00\x00\x0dIHDR\x00\x00\x00\x01\x00\x00\x00\x01\x08\x02\x00\x00\x00\x90wS\xde\x00\x00\x00\x0cIDATx\x9cc``\xf8\x0f\x00\x01\x03\x01\x00\x08\x89\xc2\xec\x00\x00\x00\x00IEND\xaeB`\x82";
const PDF: &[u8] = b"%PDF-1.4
1 0 obj
<< /Type /Catalog /Pages 2 0 R >>
endobj
2 0 obj
<< /Type /Pages /Kids [3 0 R] /Count 1 >>
endobj
3 0 obj
<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Resources << >> >>
endobj
xref
0 4
0000000000 65535 f\x20
0000000009 00000 n\x20
0000000058 00000 n\x20
0000000115 00000 n\x20
trailer
<< /Size 4 /Root 1 0 R >>
startxref
203
%%EOF
";

fn with_attachments(root: &Path) -> Connection {
    let db = messages(root);
    fs::create_dir_all(root.join("Attachments")).unwrap();
    fs::write(root.join("Attachments/shot.png"), RED).unwrap();
    fs::write(root.join("Attachments/brief.pdf"), PDF).unwrap();
    db.execute_batch("CREATE TABLE attachment(filename);
    CREATE TABLE message_attachment_join(message_id,attachment_id);
    INSERT INTO attachment VALUES('~/Library/Messages/Attachments/shot.png'),('Attachments/brief.pdf'),
        ('Attachments/missing.png'),('../outside.png'),('escape/outside.png'),('Attachments/shot.png');
    INSERT INTO message_attachment_join VALUES(1,1),(2,2),(2,3),(2,4),(2,5),(3,6),(4,1);").unwrap();
    db
}

#[test]
fn message_media_stays_inside_the_backup_and_skips_retractions() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("Messages");
    let _db = with_attachments(&root);
    fs::write(tmp.path().join("outside.png"), "outside").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(tmp.path(), root.join("escape")).unwrap();
    let source = AppleMessagesConnector::new(&root);
    let items = source.scan().unwrap();
    assert_eq!(items.len(), 3, "{items:?}");
    for (kind, name, sender) in [
        (ItemMediaKind::Image, "shot.png", "Me"),
        (ItemMediaKind::Pdf, "brief.pdf", "fern@example.org"),
    ] {
        let item = items.iter().find(|i| i.media_kind == kind).unwrap();
        let note = item.metadata_note.as_ref().unwrap();
        assert!(
            note.contains("Field Team") && note.contains(sender) && note.contains("2024-01-01")
        );
        let file = source.materialize_preview(&item.locator).unwrap();
        assert!(!file.is_temporary());
        assert_eq!(file.path(), root.join("Attachments").join(name));
    }
    fs::rename(root.join("Attachments"), root.join("moved")).unwrap();
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(root.join("moved"), root.join("Attachments")).unwrap();
        assert!(
            source
                .materialize(
                    &items
                        .iter()
                        .find(|i| i.media_kind == ItemMediaKind::Image)
                        .unwrap()
                        .locator
                )
                .is_err()
        );
    }
}

const HEADERS: &str = "Subject: =?UTF-8?B?Q2Fmw6k=?= =?ISO-8859-1?Q?_R=E9sum=E9?=
From: =?Windows-1252?Q?Pat=92s?= <pat@example.org>
To: Team <team@example.org>
Cc: lee@example.org
Date: Sun, 31 Dec 2023 18:00:00 -0600
Message-ID: <foo@example.org>
";
fn emlx(path: &Path, message: &str) {
    let message = message.replace('\n', "\r\n");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(
        path,
        format!(
            "{}\n{message}<?xml version=\"1.0\"?><plist>plistsecret</plist>",
            message.len()
        ),
    )
    .unwrap();
}

#[test]
fn mail_renders_headers_body_and_stubs_and_tracks_same_length_changes() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let dir = root.join("V12/Account/Inbox.mbox/Travel.mbox/Data/1/Messages");
    let path = dir.join("123.emlx");
    let message = format!(
        "{HEADERS}Content-Type: multipart/mixed; boundary=outer

--outer
Content-Type: multipart/alternative; boundary=\"inner\"

--inner
Content-Type: text/plain; charset=utf-8
Content-Transfer-Encoding: quoted-printable

Daffodil caf=C3=A9
--inner
Content-Type: text/html

<b>unwanted</b>
--inner--
--outer--
"
    );
    emlx(&path, &message);
    emlx(
        &dir.join("124.partial.emlx"),
        "Subject: Cloudstone\nFrom: sky@example.org\nDate: Mon, 1 Jan 2024 00:00:00 +0000\n\n",
    );
    fs::write(dir.join("125.eml"),format!("{HEADERS}Content-Type: text/html\n\n<STYLE>secret</STYLE><p>Flax &amp; &#x41;&#66;&nbsp; &lt;b&gt; &quot;&#39;</p><script>secret</script>")).unwrap();
    let source = AppleMailConnector::new(root);
    let items = source.scan().unwrap();
    assert_eq!(items.len(), 3);
    let file = |suffix: &str| items.iter().find(|i| i.locator.ends_with(suffix)).unwrap();
    let main = file("123.emlx");
    assert!(main.locator.starts_with("mail://"));
    let text =
        |locator: &str| fs::read_to_string(source.materialize(locator).unwrap().path()).unwrap();
    let rendered = text(&main.locator);
    for value in [
        "Mailbox: Inbox/Travel",
        "Subject: Café Résumé",
        "Pat’s",
        "team@example.org",
        "lee@example.org",
        "<foo@example.org>",
        "Daffodil café",
    ] {
        assert!(rendered.contains(value), "{value}: {rendered}");
    }
    assert!(!rendered.contains("unwanted") && !rendered.contains("plistsecret"));
    let html = text(&file("125.eml").locator);
    assert!(
        html.contains("Flax & AB <b> \"'") && !html.contains("secret"),
        "{html}"
    );
    let stub = file("124.partial.emlx");
    assert!(stub.cloud_only && source.materialize(&stub.locator).is_err());
    let mut catalog = Catalog::open(":memory:").unwrap();
    catalog
        .register_source(SourceKind::AppleMail, root.to_str().unwrap(), Some("mail"))
        .unwrap();
    let suite = InterpreterSuite::native();
    assert_eq!(catalog.sync_source("mail", &suite).unwrap().indexed, 3);
    for word in ["Cloudstone", "Daffodil", "Flax"] {
        let hit = &catalog.search(&SearchQuery::new(word)).unwrap()[0];
        let peek = catalog.peek(&PeekRequest::new(&hit.locator)).unwrap();
        assert!(peek.excerpts.iter().any(|e| e.text.contains(word)));
        assert_eq!(
            peek.media.unwrap().captured_at_ns,
            Some(1704067200000000000)
        );
    }
    assert_eq!(catalog.sync_source("mail", &suite).unwrap().skipped, 3);
    emlx(&path, &message.replace("Daffodil", "Foxglove"));
    fs::remove_file(dir.join("125.eml")).unwrap();
    let report = catalog.sync_source("mail", &suite).unwrap();
    assert_eq!(
        (report.updated, report.skipped, report.marked_stale),
        (1, 1, 1)
    );
    assert_eq!(
        catalog.search(&SearchQuery::new("Foxglove")).unwrap()[0].locator,
        main.locator
    );
}

fn mail_media(root: &Path) -> std::path::PathBuf {
    let dir = root.join("V11/Ink.mbox/Data/1");
    let path = dir.join("Messages/86.emlx");
    emlx(
        &path,
        &format!(
            "{HEADERS}Content-Type: multipart/mixed; boundary=x

--x
Content-Type: multipart/related; boundary=y

--y
Content-Type: text/html

<h1>Sunflower</h1>
--y
Content-Type: image/png
Content-Disposition: inline
Content-Transfer-Encoding: base64

iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=
--y--
--x
Content-Type: application/octet-stream; name=\"report.pdf\"
Content-Transfer-Encoding: base64

JVBERi0xLjQKMSAwIG9iago8PCAvVHlwZSAvQ2F0YWxvZyAvUGFnZXMgMiAwIFIgPj4KZW5kb2Jq
CjIgMCBvYmoKPDwgL1R5cGUgL1BhZ2VzIC9LaWRzIFszIDAgUl0gL0NvdW50IDEgPj4KZW5kb2Jq
CjMgMCBvYmoKPDwgL1R5cGUgL1BhZ2UgL1BhcmVudCAyIDAgUiAvTWVkaWFCb3ggWzAgMCAzMDAg
MzAwXSAvUmVzb3VyY2VzIDw8ID4+ID4+CmVuZG9iagp4cmVmCjAgNAowMDAwMDAwMDAwIDY1NTM1
IGYgCjAwMDAwMDAwMDkgMDAwMDAgbiAKMDAwMDAwMDA1OCAwMDAwMCBuIAowMDAwMDAwMTE1IDAw
MDAwIG4gCnRyYWlsZXIKPDwgL1NpemUgNCAvUm9vdCAxIDAgUiA+PgpzdGFydHhyZWYKMjAzCiUl
RU9GCg==
--x--
"
        ),
    );
    let path = dir.join("Attachments/86/2/local.png");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, BLUE).unwrap();
    path
}

#[test]
fn mail_parts_are_temporary_and_sidecars_stay_in_place() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let side = mail_media(root);
    let source = AppleMailConnector::new(root);
    let items = source.scan().unwrap();
    assert_eq!(items.len(), 4, "{items:?}");
    for item in &items {
        let preview = AppleMailConnector::new(root)
            .materialize_preview(&item.locator)
            .unwrap();
        let path = preview.path().to_owned();
        let data = fs::read(&path).unwrap();
        if path == side {
            assert!(!preview.is_temporary());
            assert_eq!(data, BLUE);
            continue;
        }
        assert!(preview.is_temporary());
        if item.media_kind == ItemMediaKind::Text {
            assert!(String::from_utf8(data).unwrap().contains("Sunflower"));
        } else {
            assert!(item.locator.contains("/att/") && item.locator.contains("86.emlx#"));
            if item.media_kind == ItemMediaKind::Pdf {
                assert_eq!(data, PDF);
            } else {
                assert!(data.starts_with(b"\x89PNG\r\n\x1a\n"));
            }
        }
        drop(preview);
        assert!(!path.exists());
    }
    let prefix = items[0]
        .locator
        .split('/')
        .take(3)
        .collect::<Vec<_>>()
        .join("/");
    for invalid in [
        "att/../outside.emlx#1",
        "side/../../outside.png",
        "msg//outside.eml",
        "side/V11/Ink.mbox/Data/1/Messages/86.emlx",
    ] {
        assert!(source.materialize(&format!("{prefix}/{invalid}")).is_err());
    }
    assert!(side.is_file());
}

#[test]
fn visual_reranking_uses_local_and_embedded_media_and_preserves_ocr() {
    use everyindex::interpreter::{InterpreterError, OcrInterpreter, RerankInterpreter};
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    struct Ocr(Arc<AtomicUsize>);
    impl OcrInterpreter for Ocr {
        fn name(&self) -> &str {
            "fixture"
        }
        fn version(&self) -> &str {
            "1"
        }
        fn extract_text(&self, _: &Path) -> Result<String, InterpreterError> {
            self.0.fetch_add(1, Ordering::Relaxed);
            Ok("Crocus".into())
        }
    }
    struct Rerank(Arc<AtomicUsize>);
    impl RerankInterpreter for Rerank {
        fn rerank(&self, _: &str, docs: &[String]) -> Result<Vec<f64>, InterpreterError> {
            Ok(vec![0.1; docs.len()])
        }
        fn supports_visual_rerank(&self) -> bool {
            true
        }
        fn rerank_images(
            &self,
            query: &str,
            paths: &[std::path::PathBuf],
        ) -> Result<Option<Vec<f64>>, InterpreterError> {
            let data = paths
                .iter()
                .map(|p| fs::read(p).unwrap())
                .collect::<Vec<_>>();
            assert!(data.iter().all(|bytes| bytes.starts_with(b"\x89PNG")));
            assert!(data.iter().any(|bytes| bytes == BLUE));
            assert!(paths.iter().any(|p| p.ends_with("part.png")));
            if query.eq_ignore_ascii_case("Crocus") {
                assert_eq!(data.len(), 3);
                assert!(data.iter().any(|bytes| bytes == RED));
            }
            self.0.fetch_add(1, Ordering::Relaxed);
            Ok(Some(vec![0.5; paths.len()]))
        }
    }
    let tmp = tempfile::tempdir().unwrap();
    let messages = tmp.path().join("Messages");
    let mail = tmp.path().join("Mail");
    let db = with_attachments(&messages);
    let side = mail_media(&mail);
    let ocr = Arc::new(AtomicUsize::new(0));
    let reranks = Arc::new(AtomicUsize::new(0));
    let mut catalog = Catalog::open(":memory:")
        .unwrap()
        .with_reranker(Box::new(Rerank(reranks.clone())));
    let suite = InterpreterSuite::new(Box::new(Ocr(ocr.clone())), Box::new(common::NoopPdf));
    for (kind, root, name, count) in [
        (SourceKind::AppleMessages, &messages, "chat", 3),
        (SourceKind::AppleMail, &mail, "mail", 4),
    ] {
        catalog
            .register_source(kind, root.to_str().unwrap(), Some(name))
            .unwrap();
        let first = catalog.sync_source(name, &suite).unwrap();
        assert_eq!(first.indexed, count, "{first:?}");
        let idle = catalog.sync_source(name, &suite).unwrap();
        assert_eq!(idle.skipped, count, "{idle:?}");
    }
    assert_eq!(
        catalog.search(&SearchQuery::new("Crocus")).unwrap().len(),
        3
    );
    assert_eq!(reranks.load(Ordering::Relaxed), 1);
    db.execute_batch("UPDATE chat SET display_name='Bluebell'")
        .unwrap();
    let msg = mail.join("V11/Ink.mbox/Data/1/Messages/86.emlx");
    let updated = fs::read_to_string(&msg)
        .unwrap()
        .replace("team@example.org", "mint@example.org");
    fs::write(msg, updated).unwrap();
    for (name, word, count) in [("chat", "Bluebell", 3), ("mail", "mint", 4)] {
        let report = catalog.sync_source(name, &suite).unwrap();
        assert_eq!(report.updated, count, "{report:?}");
        assert_eq!(
            catalog.search(&SearchQuery::new(word)).unwrap().len(),
            count
        );
    }
    assert_eq!(
        catalog.search(&SearchQuery::new("Crocus")).unwrap().len(),
        3
    );
    assert_eq!(
        catalog
            .search(&SearchQuery::new("").with_participant("mint@example.org"))
            .unwrap()
            .len(),
        4
    );
    assert!(
        catalog
            .search(&SearchQuery::new("").with_participant("team@example.org"))
            .unwrap()
            .is_empty()
    );
    assert_eq!(ocr.load(Ordering::Relaxed), 3);
    assert!(side.is_file());
}

#[test]
fn cli_add_sync_date_filters_and_peek_use_a_fake_home() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    let root = home.join("Library/Messages");
    let _db = messages(&root);
    let mail = home.join("Library/Mail");
    emlx(
        &mail.join("Inbox.mbox/42.emlx"),
        &format!("{HEADERS}\nHeather"),
    );
    let run = |args: &[&str]| {
        let out = common::eidx_bin()
            .env("HOME", home)
            .arg("--catalog")
            .arg(home.join("catalog.sqlite"))
            .arg("--json")
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice::<serde_json::Value>(&out.stdout).unwrap()
    };
    for (alias, path) in [
        ("messages", &root),
        ("imessage", &root),
        ("apple-messages", &root),
        ("mail", &mail),
        ("apple-mail", &mail),
    ] {
        let mut args = vec!["source", "add", "--kind", alias];
        if !cfg!(target_os = "macos") {
            args.push(path.to_str().unwrap());
        }
        let source = run(&args);
        assert_eq!(source["kind"], SourceKind::parse(alias).unwrap().as_str());
        assert_eq!(
            source["root_locator"],
            path.canonicalize().unwrap().to_str().unwrap()
        );
    }
    run(&["sync"]);
    for term in ["Orchard", "Heather"] {
        let hits = run(&[
            "search",
            term,
            "--after",
            "2024-01-01",
            "--before",
            "2024-01-02",
        ]);
        assert_eq!(hits.as_array().unwrap().len(), 1);
        let peek = run(&["peek", hits[0]["locator"].as_str().unwrap()]);
        assert!(peek["excerpts"].to_string().contains(term), "{peek}");
        for (flag, date) in [("--before", "2024-01-01"), ("--after", "2024-01-02")] {
            assert_eq!(run(&["search", term, flag, date]), serde_json::json!([]));
        }
    }
}

#[test]
fn sidecar_is_unique_during_partial_to_full_delivery() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let side = mail_media(root);
    let dir = root.join("V11/Ink.mbox/Data/1/Messages");
    emlx(&dir.join("86.partial.emlx"), "Subject: Waiting\n\n");
    let source = AppleMailConnector::new(root);
    let items = source.scan().unwrap();
    let local = items
        .iter()
        .filter(|i| i.locator.contains("/side/"))
        .collect::<Vec<_>>();
    assert_eq!(local.len(), 1);
    assert!(local[0].metadata_note.as_ref().unwrap().contains("Résumé"));
    assert_eq!(source.materialize(&local[0].locator).unwrap().path(), side);
}

#[test]
fn cli_source_kind_lists_both_mail_sources_and_intersects_name_date_and_media() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("catalog.sqlite");
    let mut catalog = Catalog::open(&path).unwrap();
    for name in ["personal", "work"] {
        let root = tmp.path().join(name);
        emlx(
            &root.join("Inbox.mbox/1.emlx"),
            &format!("{HEADERS}\nemail {name}"),
        );
        catalog
            .register_source(SourceKind::AppleMail, root.to_str().unwrap(), Some(name))
            .unwrap();
    }
    let notes = tmp.path().join("notes");
    fs::create_dir(&notes).unwrap();
    Connection::open(notes.join("NoteStore.sqlite")).unwrap().execute_batch(
        "CREATE TABLE ZICCLOUDSYNCINGOBJECT(Z_PK INTEGER PRIMARY KEY,ZTITLE1 TEXT,ZSNIPPET TEXT);
        INSERT INTO ZICCLOUDSYNCINGOBJECT VALUES(1,'Memo','email reminder');"
    ).unwrap();
    catalog
        .register_source(
            SourceKind::AppleNotes,
            notes.to_str().unwrap(),
            Some("journal"),
        )
        .unwrap();
    let chat = tmp.path().join("chat");
    let _db = with_attachments(&chat);
    catalog
        .register_source(
            SourceKind::AppleMessages,
            chat.to_str().unwrap(),
            Some("chat"),
        )
        .unwrap();
    let files = tmp.path().join("files");
    fs::create_dir(&files).unwrap();
    fs::write(files.join("shot.png"), BLUE).unwrap();
    fs::write(files.join("brief.pdf"), "email").unwrap();
    catalog
        .register_local_source(&files, Some("files"))
        .unwrap();
    struct TextPdf;
    impl everyindex::interpreter::PdfInterpreter for TextPdf {
        fn name(&self) -> &str {
            "synthetic"
        }
        fn version(&self) -> &str {
            "1"
        }
        fn extract_text(
            &self,
            path: &Path,
        ) -> Result<String, everyindex::interpreter::InterpreterError> {
            Ok(String::from_utf8_lossy(&fs::read(path).unwrap()).into_owned())
        }
    }
    catalog
        .sync_all_sources(&InterpreterSuite::new(
            Box::new(common::NoopOcr),
            Box::new(TextPdf),
        ))
        .unwrap();
    let search = |args: &[&str]| {
        let out = common::eidx_bin()
            .arg("--catalog")
            .arg(&path)
            .args(["--json", "search", "--local-only"])
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let hits: Vec<everyindex::catalog::Match> = serde_json::from_slice(&out.stdout).unwrap();
        let mut names: Vec<_> = hits.into_iter().map(|hit| hit.source_name).collect();
        names.sort();
        names
    };
    assert_eq!(search(&["email"]), ["files", "journal", "personal", "work"]);
    assert_eq!(
        search(&["email", "--source-kind", "mail", "--source-kind", "notes"]),
        ["journal", "personal", "work"]
    );
    assert_eq!(search(&["--source-kind", "mail"]), ["personal", "work"]);
    assert_eq!(
        search(&["email", "--source-kind", "apple_mail"]),
        ["personal", "work"]
    );
    assert_eq!(
        search(&[
            "--source-kind",
            "mail",
            "--source",
            "work",
            "--after",
            "2024"
        ]),
        ["work"]
    );
    assert!(search(&["--source-kind", "mail", "--after", "2025"]).is_empty());
    assert!(search(&["email", "--source-kind", "mail", "--source", "files"]).is_empty());
    assert_eq!(
        search(&["--source-kind", "messages", "--kind", "image"]),
        ["chat"]
    );
}

#[test]
fn app_phrasing_scopes_topics_and_lists_only_the_requested_sources() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("db");
    let mut catalog = Catalog::open(&path).unwrap();
    let root = |name| {
        let dir = tmp.path().join(name);
        fs::create_dir(&dir).unwrap();
        dir
    };
    let mail = root("inbox");
    emlx(
        &mail.join("1.emlx"),
        &format!("{HEADERS}\ncabin dinner rust"),
    );
    emlx(
        &mail.join("2.emlx"),
        "Subject: unrelated\nDate: Sat, 1 Mar 2025 12:00:00 +0000\n\nother",
    );
    let chat = root("chat");
    messages(&chat)
        .execute_batch("UPDATE message SET text='dinner' WHERE rowid=1")
        .unwrap();
    let notes = root("journal");
    Connection::open(notes.join("NoteStore.sqlite")).unwrap().execute_batch(
        "CREATE TABLE ZICCLOUDSYNCINGOBJECT(Z_PK INTEGER PRIMARY KEY,ZTITLE1 TEXT,ZCREATIONDATE REAL);
         INSERT INTO ZICCLOUDSYNCINGOBJECT VALUES(1,'cabin',725760000),(2,'spring',762566400);"
    ).unwrap();
    let web = root("web");
    fs::write(web.join("Bookmarks"), r#"{"roots":{"bookmark_bar":{"children":[{"name":"Rust","url":"https://example.org/rust"}]}}}"#).unwrap();
    let memos = root("recordings");
    let audio = memos.join("meeting.m4a");
    assert!(
        std::process::Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "sine=duration=1",
                "-c:a",
                "aac"
            ])
            .arg(&audio)
            .status()
            .unwrap()
            .success()
    );
    // Adjacent days keep the fixture valid if Sync crosses UTC midnight
    // or a Monday boundary. Exact calendar windows use a fixed clock in plan.rs.
    let now = std::time::SystemTime::now();
    for (name, days) in [("previous", 1), ("six", 6), ("seven", 7)] {
        let path = memos.join(format!("{name}.m4a"));
        fs::copy(&audio, &path).unwrap();
        fs::File::open(path)
            .unwrap()
            .set_modified(now - std::time::Duration::from_secs(days * 86400))
            .unwrap();
    }
    let docs = root("docs");
    let topics = [
        "PDF about email security",
        "how to send an iMessage",
        "photos of mountains",
        "email",
        "mail",
        "notes",
        "messages",
        "photos",
        "memo",
    ];
    fs::write(
        docs.join("topics.txt"),
        format!("{} cabin rust dinner", topics.join(" ")),
    )
    .unwrap();
    for (kind, dir) in [
        (SourceKind::AppleMail, mail),
        (SourceKind::AppleMessages, chat),
        (SourceKind::AppleNotes, notes),
        (SourceKind::Browser, web),
        (SourceKind::AppleVoiceMemos, memos),
        (SourceKind::LocalFolder, docs),
    ] {
        catalog
            .register_source(
                kind,
                dir.to_str().unwrap(),
                Some(dir.file_name().unwrap().to_str().unwrap()),
            )
            .unwrap();
    }
    catalog
        .sync_all_sources(&common::fast_stub_interpreters())
        .unwrap();
    for (text, name, count) in [
        ("in my emails about the cabin", "inbox", 1),
        ("recent emails about cabin", "inbox", 1),
        ("iMessage about dinner", "chat", 1),
        ("in my messages about dinner", "chat", 1),
        ("text messages about dinner", "chat", 1),
        ("in my notes about cabin", "journal", 1),
        ("my notes from March 2025", "journal", 1),
        ("in my bookmarks about rust", "web", 1),
        ("in my browser history about rust", "web", 1),
        ("latest bookmarks", "web", 1),
        ("recent browser history", "web", 1),
        ("recent messages", "chat", 1),
        ("latest voice memos", "recordings", 4),
        ("newest notes", "journal", 2),
        ("recent emails", "inbox", 2),
    ] {
        let hits = catalog.search(&SearchQuery::new(text)).unwrap();
        assert_eq!(hits.len(), count, "{text}: {hits:?}");
        assert!(
            hits.iter().all(|m| m.source_name == name),
            "{text}: {hits:?}"
        );
        if text == "recent emails" {
            assert!(hits[0].locator.ends_with("2.emlx"));
        }
    }
    for (text, expected) in [
        ("voice memo from yesterday", ["previous.m4a", "meeting.m4a"]),
        ("voice memos from last week", ["six.m4a", "seven.m4a"]),
    ] {
        let hits = catalog.search(&SearchQuery::new(text)).unwrap();
        assert!(
            hits.iter()
                .any(|m| expected.contains(&m.relative_path.as_str())),
            "{text}: {hits:?}"
        );
        assert!(hits.iter().all(|m| m.source_name == "recordings"));
        assert!(hits.len() < 4);
    }
    for text in topics {
        let hits = catalog.search(&SearchQuery::new(text)).unwrap();
        assert!(
            hits.iter().any(|m| m.source_name == "docs"),
            "{text}: {hits:?}"
        );
    }
    for (args, name) in [
        (
            vec!["in my emails about the cabin", "--source", "docs"],
            "docs",
        ),
        (
            vec!["in my emails about the cabin", "--source-kind", "notes"],
            "journal",
        ),
        (vec!["recent emails", "--source", "docs"], "docs"),
        (
            vec![
                "my notes from March 2025",
                "--after",
                "2024",
                "--before",
                "2025",
            ],
            "journal",
        ),
    ] {
        let out = common::eidx_bin()
            .arg("--catalog")
            .arg(&path)
            .args(["--json", "search", "--local-only"])
            .args(&args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let hits: Vec<everyindex::catalog::Match> = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(hits.len(), 1, "{args:?}: {hits:?}");
        assert_eq!(hits[0].source_name, name);
        if args.contains(&"--after") {
            assert!(hits[0].locator.ends_with("/note/1"));
        }
    }
}

#[test]
fn mail_people_are_structured_addresses_even_on_partial_messages() {
    use everyindex::connector::ParticipantRole::*;
    let dir = tempfile::tempdir().unwrap();
    emlx(
        &dir.path().join("1.partial.emlx"),
        "From: =?UTF-8?Q?Alex_Riv=C3=A9ra?= <ALEX@Example.Test>\nTo: Team: Jo <jo@example.test>, ash@example.test;\nCc: Lee <lee@example.test>\n\n",
    );
    let mail = AppleMailConnector::new(dir.path());
    let items = mail.scan().unwrap();
    assert!(items[0].cloud_only);
    let people = mail.participants().unwrap();
    let entries = &people[&items[0].locator];
    assert_eq!(
        entries
            .iter()
            .map(|p| (p.role, p.handle.as_str(), p.display_name.as_deref()))
            .collect::<Vec<_>>(),
        [
            (Sender, "alex@example.test", Some("Alex Rivéra")),
            (Recipient, "jo@example.test", Some("Jo")),
            (Recipient, "ash@example.test", None),
            (Cc, "lee@example.test", Some("Lee")),
        ]
    );
}

#[test]
fn messages_distinguish_members_from_authors_and_track_attachment_only_senders() {
    use everyindex::connector::ParticipantRole::*;
    let dir = tempfile::tempdir().unwrap();
    let db = with_attachments(dir.path());
    db.execute_batch(
        "CREATE TABLE chat_handle_join(chat_id,handle_id);
        INSERT INTO handle VALUES('+1 (555) 010-01.23'),('silent@example.test');
        INSERT INTO chat_handle_join VALUES(1,2),(1,3);
        UPDATE message SET attributedBody=NULL, handle_id=2 WHERE rowid=2;",
    )
    .unwrap();
    let source = AppleMessagesConnector::new(dir.path());
    let items = source.scan().unwrap();
    let people = source.participants().unwrap();
    assert_eq!(items.len(), 3);
    for item in items {
        let has = |role, handle| {
            people[&item.locator]
                .iter()
                .any(|p| p.role == role && p.handle == handle)
        };
        assert!(has(Member, "silent@example.test"));
        assert!(!has(Sender, "silent@example.test"));
        assert!(!has(Sender, "fern@example.org"));
        assert_eq!(
            has(Sender, "+15550100123"),
            item.media_kind != ItemMediaKind::Image
        );
        assert_eq!(has(SelfSender, "me"), item.media_kind != ItemMediaKind::Pdf);
    }
}

#[test]
fn people_search_is_scoped_before_ranking_and_refreshes_on_sync() {
    let dir = tempfile::tempdir().unwrap();
    let mail = dir.path().join("mail");
    let chat = dir.path().join("chat");
    let db = with_attachments(&chat);
    db.execute_batch(
        "CREATE TABLE chat_handle_join(chat_id,handle_id);
        INSERT INTO handle VALUES('+1 (555) 010-0123');
        INSERT INTO chat_handle_join VALUES(1,1),(1,2);
        UPDATE message SET attributedBody=NULL WHERE rowid=2;",
    )
    .unwrap();
    mail_media(&mail);
    let path = mail.join("123.emlx");
    emlx(
        &path,
        "From: Alex Rivera <ALEX@example.test>\nTo: Alex R <a@example.test>\nCc: Alex Rivera <alex@example.test>\nDate: Fri, 1 Mar 2024 00:00:00 +0000\n\ninvoices",
    );
    emlx(
        &mail.join("124.partial.emlx"),
        "From: Alex Rivera <alex@example.test>\nDate: Thu, 1 Feb 2024 00:00:00 +0000\n\n",
    );
    for n in 0..90 {
        emlx(
            &mail.join(format!("other{n}.emlx")),
            "From: Jo <jo@example.test>\n\ninvoices invoices Alex",
        );
    }
    let mut catalog = Catalog::open(":memory:").unwrap();
    for (kind, name, root) in [
        (SourceKind::AppleMessages, "chat", &chat),
        (SourceKind::AppleMail, "mail", &mail),
    ] {
        catalog
            .register_source(kind, root.to_str().unwrap(), Some(name))
            .unwrap();
    }
    let suite = common::fast_stub_interpreters();
    catalog.sync_all_sources(&suite).unwrap();
    let from = |name: &str| SearchQuery::new("").with_from(name);
    let with = |name: &str| SearchQuery::new("").with_participant(name);
    for name in ["Alex", "RIVERA", " alex   rivera ", "Alex@Example.Test"] {
        let hits = catalog.search(&from(name)).unwrap();
        assert_eq!(hits.len(), 2);
        assert!(hits[0].locator.ends_with("123.emlx"));
        assert!(hits[1].locator.ends_with("124.partial.emlx"));
    }
    assert!(catalog.search(&from("Ale")).unwrap().is_empty());
    assert_eq!(catalog.search(&with("Alex")).unwrap().len(), 2);
    assert_eq!(
        catalog
            .search(&from("Alex").with_participant("a@example.test"))
            .unwrap()
            .len(),
        1
    );
    let hit = catalog
        .search(&SearchQuery::new("invoices").with_from("Alex").with_limit(1))
        .unwrap();
    assert_eq!(hit.len(), 1);
    assert!(hit[0].locator.ends_with("123.emlx"));
    assert_eq!(catalog.search(&from("Pat’s")).unwrap().len(), 4);
    for name in ["Team", "lee@example.org"] {
        assert_eq!(catalog.search(&with(name)).unwrap().len(), 4);
        assert!(catalog.search(&from(name)).unwrap().is_empty());
    }
    assert_eq!(catalog.search(&from("ME")).unwrap().len(), 2);
    assert!(catalog.search(&with("me")).unwrap().is_empty());
    assert_eq!(catalog.search(&from("fern@example.org")).unwrap().len(), 2);
    assert_eq!(catalog.search(&with("+15550100123")).unwrap().len(), 3);
    assert!(catalog.search(&with("5550100123")).unwrap().is_empty());
    assert!(catalog.search(&from("+15550100123")).unwrap().is_empty());
    db.execute_batch("UPDATE message SET date_retracted=1 WHERE rowid=2")
        .unwrap();
    catalog.sync_source("chat", &suite).unwrap();
    assert!(
        catalog
            .search(&from("fern@example.org"))
            .unwrap()
            .is_empty()
    );
    assert_eq!(catalog.search(&with("fern@example.org")).unwrap().len(), 2);
    emlx(
        &path,
        "From: Jo <jo@example.test>\nTo: Alex Rivera <alex@example.test>\n\ninvoices",
    );
    fs::remove_file(mail.join("124.partial.emlx")).unwrap();
    catalog.sync_source("mail", &suite).unwrap();
    assert!(catalog.search(&from("Alex")).unwrap().is_empty());
    assert_eq!(catalog.search(&with("Alex")).unwrap().len(), 1);
    catalog.remove_source("mail").unwrap();
    assert!(catalog.search(&with("Alex")).unwrap().is_empty());
}

#[test]
fn people_filters_intersect_decisions_and_reference_images_before_limit() {
    use everyindex::catalog::DecisionFilter;
    use everyindex::interpreter::DecisionResult;
    let tmp = tempfile::tempdir().unwrap();
    let mail = tmp.path().join("mail");
    let sidecar = mail_media(&mail);
    let chat = tmp.path().join("chat");
    let db = with_attachments(&chat);
    let mut cat = Catalog::open(":memory:")
        .unwrap()
        .with_visual_interpreter(Box::<common::DeterministicVisual>::default());
    let suite =
        common::fast_stub_interpreters().with_visual(Box::<common::DeterministicVisual>::default());
    for (kind, name, root) in [
        (SourceKind::AppleMail, "mail", &mail),
        (SourceKind::AppleMessages, "chat", &chat),
    ] {
        cat.register_source(kind, root.to_str().unwrap(), Some(name))
            .unwrap();
    }
    cat.sync_source("mail", &suite).unwrap();
    let listing = SearchQuery::new("").with_from("Pat’s");
    assert!(matches!(
        cat.search(&listing),
        Err(everyindex::catalog::CatalogError::PeopleSyncRequired)
    ));
    assert_eq!(cat.search(&listing.with_source("mail")).unwrap().len(), 4);
    cat.sync_source("chat", &suite).unwrap();
    let reference = SearchQuery::from_image(&sidecar).with_limit(1);
    let hits = cat.search(&reference.clone().with_from("me")).unwrap();
    assert_eq!(hits.len(), 1);
    assert!(hits[0].locator.contains("/attachment/"));
    assert!(
        cat.search(&reference.with_from("fern@example.org"))
            .unwrap()
            .is_empty()
    );
    for (person, score) in [("me", 0.82), ("Pat’s", 0.99)] {
        let hit = &cat.search(&SearchQuery::new("").with_from(person)).unwrap()[0];
        cat.store_decision(
            hit.item_id,
            None,
            &DecisionResult::noul("review", "1", "test", score).unwrap(),
        )
        .unwrap();
    }
    let decision = SearchQuery::by_decision(DecisionFilter::new("review"))
        .with_from("me")
        .with_limit(1);
    assert_eq!(cat.search(&decision).unwrap()[0].source_name, "chat");
    db.execute_batch(
        "ALTER TABLE message ADD COLUMN is_unsent INTEGER;
        UPDATE message SET is_unsent=1 WHERE rowid=1;",
    )
    .unwrap();
    cat.sync_source("chat", &suite).unwrap();
    assert!(
        cat.search(&SearchQuery::new("").with_from("me"))
            .unwrap()
            .is_empty()
    );
}
