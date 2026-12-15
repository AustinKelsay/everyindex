use everyindex::catalog::{Catalog, MediaFilter, PeekRequest, SearchQuery};
use everyindex::connector::SourceKind;
use everyindex::interpreter::{
    InterpreterError, InterpreterSuite, RerankInterpreter, TextEmbeddingInterpreter,
};
use rusqlite::Connection;
use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::{Arc, Mutex};
use tempfile::TempDir;
use zip::CompressionMethod;
use zip::write::SimpleFileOptions;

fn write_zip_file(path: &Path, entries: &[(&str, &[u8])]) {
    let file = fs::File::create(path).unwrap();
    let mut writer = zip::ZipWriter::new(file);
    let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    for (name, bytes) in entries {
        writer.start_file(*name, opts).unwrap();
        writer.write_all(bytes).unwrap();
    }
    writer.finish().unwrap();
}

fn write_sample_docx(path: &Path, body: &str) {
    let xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t>{body}</w:t></w:r></w:p></w:body></w:document>"#
    );
    write_zip_file(path, &[("word/document.xml", xml.as_bytes())]);
}

fn write_sample_xlsx(path: &Path, sheet_name: &str, cell_text: &str) {
    let wb = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?><workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="{sheet_name}" sheetId="1" r:id="rId1"/></sheets></workbook>"#
    );
    let rels = br#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/></Relationships>"#;
    let sheet = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>{cell_text}</t></is></c></row></sheetData></worksheet>"#
    );
    write_zip_file(
        path,
        &[
            ("xl/workbook.xml", wb.as_bytes()),
            ("xl/_rels/workbook.xml.rels", rels),
            ("xl/worksheets/sheet1.xml", sheet.as_bytes()),
        ],
    );
}

fn write_sample_pptx(path: &Path, slide_text: &str) {
    let slide = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?><p:sld xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"><p:cSld><p:spTree><p:sp><p:txBody><a:p><a:r><a:t>{slide_text}</a:t></a:r></a:p></p:txBody></p:sp></p:spTree></p:cSld></p:sld>"#
    );
    write_zip_file(path, &[("ppt/slides/slide1.xml", slide.as_bytes())]);
}

fn write_sample_epub(path: &Path, title: &str, chapter_text: &str) {
    let container = br#"<?xml version="1.0" encoding="UTF-8"?><container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#;
    let opf = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?><package xmlns="http://www.idpf.org/2007/opf" version="3.0"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>{title}</dc:title></metadata><manifest><item id="c1" href="ch1.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="c1"/></spine></package>"#
    );
    let ch1 = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?><html xmlns="http://www.w3.org/1999/xhtml"><body><p>{chapter_text}</p></body></html>"#
    );
    write_zip_file(
        path,
        &[
            ("META-INF/container.xml", container),
            ("OEBPS/content.opf", opf.as_bytes()),
            ("OEBPS/ch1.xhtml", ch1.as_bytes()),
        ],
    );
}

#[test]
fn local_source_indexes_all_five_office_and_ebook_formats_filters_peeks_and_isolates_errors() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path().join("docs");
    fs::create_dir(&root).unwrap();

    write_sample_docx(&root.join("contract.docx"), "Alpine Timber Lease");
    write_sample_xlsx(
        &root.join("budget.xlsx"),
        "Forecast",
        "Solar Inverter Rebate",
    );
    write_sample_pptx(&root.join("roadmap.pptx"), "Federated Tailnet Milestones");
    write_sample_epub(
        &root.join("handbook.epub"),
        "Field Manual",
        "Glacier Compass Calibration",
    );
    fs::write(
        root.join("memo.rtf"),
        br#"{\rtf1\ansi{\fonttbl{\f0 Arial;}}Cedar Cabin Checklist\par}"#,
    )
    .unwrap();
    // Explicit .txt whose body begins with {\rtf1 must remain plain text.
    fs::write(
        root.join("rtf-snippet.txt"),
        r#"{\rtf1\ansi RawRTFExample}"#,
    )
    .unwrap();
    // Corrupt .docx must record a per-Item Sync error without aborting sibling Items.
    fs::write(root.join("broken.docx"), b"corrupt not a zip").unwrap();

    let mut catalog = Catalog::open(tmp.path().join("catalog.sqlite")).unwrap();
    catalog.register_local_source(&root, Some("docs")).unwrap();
    let report = catalog
        .sync_source("docs", &InterpreterSuite::native())
        .unwrap();

    assert_eq!(report.indexed, 6, "{report:?}");
    assert_eq!(report.errors.len(), 1, "{report:?}");
    assert!(report.errors[0].locator.ends_with("broken.docx"));

    let cases = [
        ("Alpine Timber Lease", "contract.docx", "docx"),
        ("Solar Inverter Rebate", "budget.xlsx", "xlsx"),
        ("Federated Tailnet Milestones", "roadmap.pptx", "pptx"),
        ("Glacier Compass Calibration", "handbook.epub", "epub"),
        ("Cedar Cabin Checklist", "memo.rtf", "rtf"),
    ];
    for (query, expected_rel, expected_fmt) in cases {
        let mut sq = SearchQuery::new(query);
        sq.media_filter = MediaFilter {
            formats: vec![expected_fmt.to_string()],
            ..MediaFilter::default()
        };
        let matches = catalog.search(&sq).unwrap();
        assert_eq!(matches.len(), 1, "query={query}, matches={matches:?}");
        assert_eq!(matches[0].relative_path, expected_rel);
        assert_eq!(matches[0].interpretation_kind, "document_text");

        let peek = catalog
            .peek(&PeekRequest::new(&matches[0].locator))
            .unwrap();
        assert_eq!(peek.excerpts.len(), 1);
        assert_eq!(peek.excerpts[0].kind, "document_text");
        assert!(peek.excerpts[0].text.contains(query));
    }

    // Explicit .txt stays plain text (kind = "text").
    let txt_matches = catalog.search(&SearchQuery::new("RawRTFExample")).unwrap();
    assert_eq!(txt_matches.len(), 1);
    assert_eq!(txt_matches[0].interpretation_kind, "text");

    // Idle Sync after removing the corrupt file is a clean no-op.
    fs::remove_file(root.join("broken.docx")).unwrap();
    let idle = catalog
        .sync_source("docs", &InterpreterSuite::native())
        .unwrap();
    assert_eq!(idle.indexed, 0);
    assert_eq!(idle.updated, 0);
    assert!(idle.errors.is_empty(), "{idle:?}");
}

#[derive(Clone, Default)]
struct SyntheticEmbedder(Arc<Mutex<Vec<Vec<String>>>>);

impl TextEmbeddingInterpreter for SyntheticEmbedder {
    fn name(&self) -> &str {
        "synthetic"
    }
    fn version(&self) -> &str {
        "1"
    }
    fn embed_documents(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, InterpreterError> {
        self.0.lock().unwrap().push(texts.to_vec());
        texts.iter().map(|s| self.embed_query(s)).collect()
    }
    fn embed_query(&self, text: &str) -> Result<Vec<f32>, InterpreterError> {
        let mut v = vec![0.0; self.dimension()];
        let idx = usize::from(text.contains("Hydroelectric") || text == "water turbine");
        v[idx] = 1.0;
        Ok(v)
    }
}

struct RecordingReranker(Arc<Mutex<Vec<String>>>);

impl RerankInterpreter for RecordingReranker {
    fn rerank(&self, _query: &str, documents: &[String]) -> Result<Vec<f64>, InterpreterError> {
        self.0.lock().unwrap().extend(documents.iter().cloned());
        Ok(vec![0.9; documents.len()])
    }
}

#[test]
fn document_text_feeds_semantic_embeddings_reranker_and_version_bump_backfill() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path().join("docs");
    fs::create_dir(&root).unwrap();
    write_sample_docx(
        &root.join("dam.docx"),
        "Hydroelectric generator specification",
    );
    write_sample_docx(&root.join("other.docx"), "Unrelated office memo");

    let db_path = tmp.path().join("catalog.sqlite");
    let embedder = SyntheticEmbedder::default();
    let suite = InterpreterSuite::native().with_text_embedding(Box::new(embedder.clone()));
    let mut catalog = Catalog::open(&db_path).unwrap();
    catalog.register_local_source(&root, Some("docs")).unwrap();
    let report = catalog.sync_source("docs", &suite).unwrap();
    assert_eq!(report.indexed, 2);
    assert!(report.errors.is_empty());

    // Semantic search finds the .docx via embedding of document_text, and reranker receives it.
    let rerank_seen = Arc::new(Mutex::new(Vec::new()));
    let catalog = catalog
        .with_text_interpreter(Box::new(embedder.clone()))
        .with_reranker(Box::new(RecordingReranker(rerank_seen.clone())));
    let mut sq = SearchQuery::new("water turbine");
    sq.rerank = Some(true);
    let matches = catalog.search(&sq).unwrap();
    assert!(!matches.is_empty());
    assert_eq!(matches[0].relative_path, "dam.docx");
    assert!(
        rerank_seen
            .lock()
            .unwrap()
            .iter()
            .any(|p| p.contains("Hydroelectric generator specification")),
        "reranker did not receive document_text passage: {:?}",
        rerank_seen.lock().unwrap()
    );

    // Simulate an older document_text interpreter version with unchanged output ->
    // backfill updates interpreter_runs without re-embedding.
    let embeds_before = embedder.0.lock().unwrap().len();
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute(
            "UPDATE interpreter_runs SET interpreter_version = '0' WHERE stage = 'document'",
            [],
        )
        .unwrap();
        conn.execute(
            "UPDATE interpretations SET interpreter_version = '0' WHERE kind = 'document_text'",
            [],
        )
        .unwrap();
    }
    let mut catalog = Catalog::open(&db_path).unwrap();
    let second = catalog.sync_source("docs", &suite).unwrap();
    assert!(second.errors.is_empty());
    assert_eq!(
        embedder.0.lock().unwrap().len(),
        embeds_before,
        "unchanged backfill must preserve existing text embeddings"
    );

    // Simulate a legacy pre-v0.6.0 raw-RTF Item stored as kind='text' without a document run ->
    // backfill extracts clean document_text, deletes the stale raw 'text' row, and re-embeds.
    let rtf_path = root.join("legacy.rtf");
    fs::write(
        &rtf_path,
        br#"{\rtf1\ansi{\fonttbl{\f0 Times;}}Hydroelectric legacy memo\par}"#,
    )
    .unwrap();
    let _ = catalog.sync_source("docs", &suite).unwrap();
    let embeds_before_legacy = embedder.0.lock().unwrap().len();
    {
        let conn = Connection::open(&db_path).unwrap();
        let item_id: i64 = conn
            .query_row(
                "SELECT id FROM items WHERE relative_path = 'legacy.rtf'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        conn.execute(
            "DELETE FROM interpreter_runs WHERE item_id = ?1 AND stage = 'document'",
            [item_id],
        )
        .unwrap();
        conn.execute(
            "UPDATE interpretations SET kind = 'text', interpreter_name = 'plain_text', interpreter_version = '1.0', content = '{\\rtf1 raw}' WHERE item_id = ?1",
            [item_id],
        )
        .unwrap();
    }
    let upgraded = catalog.sync_source("docs", &suite).unwrap();
    assert_eq!(upgraded.updated, 1);
    assert!(upgraded.errors.is_empty());
    assert!(
        embedder.0.lock().unwrap().len() > embeds_before_legacy,
        "changed backfill output must invalidate and recompute text embeddings"
    );
    let legacy_matches = catalog
        .search(&SearchQuery::new("Hydroelectric legacy memo"))
        .unwrap();
    assert_eq!(legacy_matches.len(), 1);
    let peek = catalog
        .peek(&PeekRequest::new(&legacy_matches[0].locator))
        .unwrap();
    assert_eq!(peek.excerpts.len(), 1);
    assert_eq!(peek.excerpts[0].kind, "document_text");
    assert!(!peek.excerpts[0].text.contains("\\rtf1"));
}

#[test]
fn icloud_evicted_office_placeholder_stays_cloud_only() {
    let tmp = TempDir::new().unwrap();
    let icloud = tmp.path().join("iCloud");
    fs::create_dir(&icloud).unwrap();
    fs::write(icloud.join(".quarterly.docx.icloud"), b"placeholder").unwrap();

    let mut catalog = Catalog::open(tmp.path().join("catalog.sqlite")).unwrap();
    catalog
        .register_source(
            SourceKind::IcloudDrive,
            icloud.to_str().unwrap(),
            Some("icloud"),
        )
        .unwrap();
    let report = catalog
        .sync_source("icloud", &InterpreterSuite::native())
        .unwrap();
    assert_eq!(report.indexed, 1);
    assert!(report.errors.is_empty());

    let matches = catalog.search(&SearchQuery::new("quarterly.docx")).unwrap();
    assert_eq!(matches.len(), 1);
    assert_eq!(matches[0].interpretation_kind, "locator_summary");
}

#[test]
fn rclone_and_native_connectors_index_office_documents_and_preserve_metadata() {
    let tmp = TempDir::new().unwrap();
    let remote_store = tmp.path().join("remote-files");
    fs::create_dir(&remote_store).unwrap();
    let remote_docx = remote_store.join("quarterly-brief");
    // Nonstandard DOCX main part path resolved via _rels/.rels + rclone MIME subtype (S4).
    let custom_rels = br#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="parts/main.xml"/></Relationships>"#;
    let custom_doc = br#"<?xml version="1.0" encoding="UTF-8"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t>Remote Drive Strategy Memo</w:t></w:r></w:p></w:body></w:document>"#;
    write_zip_file(
        &remote_docx,
        &[("_rels/.rels", custom_rels), ("parts/main.xml", custom_doc)],
    );
    let docx_size = fs::metadata(&remote_docx).unwrap().len();
    let remote_empty = remote_store.join("empty-remote-docx");
    write_sample_docx(&remote_empty, "");
    let empty_size = fs::metadata(&remote_empty).unwrap().len();
    let remote_rtf = remote_store.join("legacy-remote-note");
    fs::write(
        &remote_rtf,
        br#"{\rtf1\ansi{\fonttbl{\f0 Arial;}}Remote Legacy RTF Upgrade\par}"#,
    )
    .unwrap();
    let rtf_size = fs::metadata(&remote_rtf).unwrap().len();

    let fake_rclone = tmp.path().join("fake-rclone");
    let script = format!(
        r#"#!/bin/sh
if [ "$1" = "lsjson" ]; then
  cat <<'JSON'
[
  {{"Path":"quarterly-brief","Name":"quarterly-brief","Size":{docx_size},"MimeType":"application/vnd.openxmlformats-officedocument.wordprocessingml.document","ModTime":"2026-12-01T12:00:00Z","IsDir":false,"Hashes":{{"sha256":"abc123"}}}},
  {{"Path":"empty-remote-docx","Name":"empty-remote-docx","Size":{empty_size},"MimeType":"application/vnd.openxmlformats-officedocument.wordprocessingml.document","ModTime":"2026-12-01T12:00:00Z","IsDir":false,"Hashes":{{"sha256":"empty789"}}}},
  {{"Path":"legacy-remote-note","Name":"legacy-remote-note","Size":{rtf_size},"MimeType":"text/rtf","ModTime":"2026-12-01T12:00:00Z","IsDir":false,"Hashes":{{"sha256":"rtf456"}}}}
]
JSON
  exit 0
fi
if [ "$1" = "copyto" ]; then
  case "$2" in
    *quarterly-brief) cp "{}" "$3" ;;
    *empty-remote-docx) cp "{}" "$3" ;;
    *legacy-remote-note) cp "{}" "$3" ;;
    *) exit 1 ;;
  esac
  exit 0
fi
exit 1
"#,
        remote_docx.display(),
        remote_empty.display(),
        remote_rtf.display()
    );
    fs::write(&fake_rclone, script).unwrap();
    let mut perms = fs::metadata(&fake_rclone).unwrap().permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&fake_rclone, perms).unwrap();

    let db_path = tmp.path().join("catalog.sqlite");
    let mut catalog = Catalog::open(&db_path)
        .unwrap()
        .with_rclone_bin(&fake_rclone);
    catalog
        .register_rclone_source("gdrive:docs", Some("gdrive"))
        .unwrap();
    let report = catalog
        .sync_source("gdrive", &InterpreterSuite::native())
        .unwrap();
    assert_eq!(report.indexed, 3, "{report:?}");
    assert!(report.errors.is_empty(), "{report:?}");

    let docx_matches = catalog
        .search(&SearchQuery::new("Remote Drive Strategy Memo"))
        .unwrap();
    assert_eq!(docx_matches.len(), 1);
    assert_eq!(docx_matches[0].interpretation_kind, "document_text");

    // Verify a textless extensionless rclone document still upgrades across repeated version bumps (S5).
    for _ in 0..2 {
        {
            let conn = Connection::open(&db_path).unwrap();
            conn.execute(
                "UPDATE interpreter_runs SET interpreter_version = '0'
                 WHERE stage = 'document'
                   AND item_id = (SELECT id FROM items WHERE relative_path = 'empty-remote-docx')",
                [],
            )
            .unwrap();
        }
        let bump = catalog
            .sync_source("gdrive", &InterpreterSuite::native())
            .unwrap();
        assert!(bump.errors.is_empty(), "{bump:?}");
        let ver: String = Connection::open(&db_path)
            .unwrap()
            .query_row(
                "SELECT interpreter_version FROM interpreter_runs
                 WHERE stage = 'document'
                   AND item_id = (SELECT id FROM items WHERE relative_path = 'empty-remote-docx')",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(ver, "1");
    }

    // Simulate pre-v0.6.0 extensionless rclone text/rtf row (kind='text', no document stage)
    // and verify backfill upgrades it to clean document_text.
    {
        let conn = Connection::open(&db_path).unwrap();
        let item_id: i64 = conn
            .query_row(
                "SELECT id FROM items WHERE relative_path = 'legacy-remote-note'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        conn.execute(
            "DELETE FROM interpreter_runs WHERE item_id = ?1 AND stage = 'document'",
            [item_id],
        )
        .unwrap();
        conn.execute(
            "UPDATE interpretations SET kind = 'text', interpreter_name = 'plain_text', interpreter_version = '1.0', content = '{\\rtf1 old raw markup}' WHERE item_id = ?1",
            [item_id],
        )
        .unwrap();
    }
    let rclone_upgrade = catalog
        .sync_source("gdrive", &InterpreterSuite::native())
        .unwrap();
    assert_eq!(rclone_upgrade.updated, 1, "{rclone_upgrade:?}");
    assert!(rclone_upgrade.errors.is_empty(), "{rclone_upgrade:?}");
    let rtf_matches = catalog
        .search(&SearchQuery::new("Remote Legacy RTF Upgrade"))
        .unwrap();
    assert_eq!(rtf_matches.len(), 1);
    let rtf_peek = catalog
        .peek(&PeekRequest::new(&rtf_matches[0].locator))
        .unwrap();
    assert_eq!(rtf_peek.excerpts.len(), 1);
    assert_eq!(rtf_peek.excerpts[0].kind, "document_text");

    // Apple Mail: embedded DOCX MIME part + XLSX sidecar both preserve LocatorSummary metadata.
    let mail_root = tmp.path().join("mail");
    let mbox = mail_root.join("V10/INBOX.mbox/Messages");
    fs::create_dir_all(&mbox).unwrap();
    let attached_docx = tmp.path().join("attached.docx");
    write_sample_docx(&attached_docx, "Signed Board Resolution");
    let b64 = {
        use base64::Engine;
        base64::engine::general_purpose::STANDARD.encode(fs::read(&attached_docx).unwrap())
    };
    let eml = format!(
        "From: Alex <alex@example.test>\r\nTo: Pat <pat@example.test>\r\nSubject: Board Packet\r\nDate: Mon, 01 Dec 2026 10:00:00 +0000\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"bnd\"\r\n\r\n--bnd\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nSee attached.\r\n--bnd\r\nContent-Type: application/vnd.openxmlformats-officedocument.wordprocessingml.document\r\nContent-Disposition: attachment; filename=\"resolution.docx\"\r\nContent-Transfer-Encoding: base64\r\n\r\n{b64}\r\n--bnd--\r\n"
    );
    let emlx = format!("{}\n{eml}", eml.len());
    fs::write(mbox.join("101.emlx"), emlx).unwrap();
    let sidecar_dir = mail_root.join("V10/INBOX.mbox/Attachments/101/2");
    fs::create_dir_all(&sidecar_dir).unwrap();
    write_sample_xlsx(
        &sidecar_dir.join("q4-budget.xlsx"),
        "Ops",
        "Sidecar Ledger Reconciliation",
    );

    catalog
        .register_source(
            SourceKind::AppleMail,
            mail_root.to_str().unwrap(),
            Some("mail"),
        )
        .unwrap();
    let mail_report = catalog
        .sync_source("mail", &InterpreterSuite::native())
        .unwrap();
    assert!(mail_report.errors.is_empty(), "{mail_report:?}");
    let mail_matches = catalog
        .search(&SearchQuery::new("Signed Board Resolution"))
        .unwrap();
    assert_eq!(mail_matches.len(), 1, "mail_matches={mail_matches:?}");
    assert_eq!(mail_matches[0].interpretation_kind, "document_text");
    let mail_peek = catalog
        .peek(&PeekRequest::new(&mail_matches[0].locator))
        .unwrap();
    assert!(
        mail_peek
            .excerpts
            .iter()
            .any(|e| e.kind == "locator_summary" && e.text.contains("Board Packet")),
        "expected Mail attachment to keep locator_summary metadata: {:?}",
        mail_peek.excerpts
    );

    let sidecar_matches = catalog
        .search(&SearchQuery::new("Sidecar Ledger Reconciliation"))
        .unwrap();
    assert_eq!(
        sidecar_matches.len(),
        1,
        "sidecar_matches={sidecar_matches:?}"
    );
    assert_eq!(sidecar_matches[0].interpretation_kind, "document_text");

    // Apple Messages: PPTX attachment indexes document_text AND keeps chat metadata.
    let msg_root = tmp.path().join("messages");
    let msg_att = msg_root.join("Attachments");
    fs::create_dir_all(&msg_att).unwrap();
    write_sample_pptx(&msg_att.join("pitch.pptx"), "Field Team Quarterly Deck");
    let msg_db = Connection::open(msg_root.join("chat.db")).unwrap();
    msg_db
        .execute_batch(
            "CREATE TABLE chat(display_name, chat_identifier);
             CREATE TABLE handle(id);
             CREATE TABLE chat_message_join(chat_id, message_id);
             CREATE TABLE message(date INTEGER, text, attributedBody BLOB, handle_id, is_from_me, date_retracted, associated_message_type);
             CREATE TABLE attachment(filename);
             CREATE TABLE message_attachment_join(message_id, attachment_id);
             INSERT INTO chat VALUES('Field Team', 'group42');
             INSERT INTO handle VALUES('fern@example.org');
             INSERT INTO message VALUES(725760060000000123, 'Deck attached', NULL, 1, 0, 0, 0);
             INSERT INTO chat_message_join VALUES(1, 1);
             INSERT INTO attachment VALUES('Attachments/pitch.pptx');
             INSERT INTO message_attachment_join VALUES(1, 1);",
        )
        .unwrap();
    catalog
        .register_source(
            SourceKind::AppleMessages,
            msg_root.to_str().unwrap(),
            Some("messages"),
        )
        .unwrap();
    let msg_report = catalog
        .sync_source("messages", &InterpreterSuite::native())
        .unwrap();
    assert!(msg_report.errors.is_empty(), "{msg_report:?}");
    let msg_matches = catalog
        .search(&SearchQuery::new("Field Team Quarterly Deck"))
        .unwrap();
    assert_eq!(msg_matches.len(), 1, "msg_matches={msg_matches:?}");
    assert_eq!(msg_matches[0].interpretation_kind, "document_text");
    let msg_peek = catalog
        .peek(&PeekRequest::new(&msg_matches[0].locator))
        .unwrap();
    assert!(
        msg_peek
            .excerpts
            .iter()
            .any(|e| e.kind == "locator_summary" && e.text.contains("Field Team")),
        "expected Messages attachment to keep locator_summary metadata: {:?}",
        msg_peek.excerpts
    );

    // Apple Notes: EPUB attachment in Media/.
    let notes_root = tmp.path().join("notes");
    let notes_media = notes_root.join("Media/att-1");
    fs::create_dir_all(&notes_media).unwrap();
    let notes_db = Connection::open(notes_root.join("NoteStore.sqlite")).unwrap();
    notes_db
        .execute_batch(
            "CREATE TABLE ZICCLOUDSYNCINGOBJECT (
                Z_PK INTEGER PRIMARY KEY,
                ZTITLE1 TEXT,
                ZSNIPPET TEXT,
                ZIDENTIFIER TEXT,
                ZMODIFICATIONDATE1 REAL,
                ZCREATIONDATE1 REAL,
                ZMARKEDFORDELETION INTEGER DEFAULT 0,
                ZISPASSWORDPROTECTED INTEGER DEFAULT 0,
                ZNOTE INTEGER,
                ZFOLDER INTEGER,
                ZNOTEDATA INTEGER
            );
            CREATE TABLE ZICNOTEDATA (Z_PK INTEGER PRIMARY KEY, ZDATA BLOB);",
        )
        .unwrap();
    write_sample_epub(
        &notes_media.join("field-guide.epub"),
        "Notes Attached Book",
        "Mountain Ridge Waypoints",
    );
    catalog
        .register_source(
            SourceKind::AppleNotes,
            notes_root.to_str().unwrap(),
            Some("notes"),
        )
        .unwrap();
    let notes_report = catalog
        .sync_source("notes", &InterpreterSuite::native())
        .unwrap();
    assert!(notes_report.errors.is_empty(), "{notes_report:?}");
    let notes_matches = catalog
        .search(&SearchQuery::new("Mountain Ridge Waypoints"))
        .unwrap();
    assert_eq!(notes_matches.len(), 1, "notes_matches={notes_matches:?}");
    assert_eq!(notes_matches[0].interpretation_kind, "document_text");
}
