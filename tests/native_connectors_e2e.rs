//! Synthetic app stores only. No macOS account, browser, or app is involved.
use everyindex::catalog::{Catalog, MediaFilter, PeekRequest, SearchQuery};
use everyindex::connector::{AppleNotesConnector, Connector, ItemMediaKind, SourceKind};
use everyindex::interpreter::InterpreterSuite;
use rusqlite::Connection;
use std::{fs, io::Write, path::Path};

fn note_data(text: &str) -> Vec<u8> {
    let n = u8::try_from(text.len()).unwrap();
    let mut gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    gzip.write_all(&[0x12, n + 6, 0x08, 1, 0x1a, n + 2, 0x12, n])
        .unwrap();
    gzip.write_all(text.as_bytes()).unwrap();
    gzip.finish().unwrap()
}

const JAN_1_2024: i64 = 1_704_067_200_000_000_000;

fn check_search(catalog: &Catalog, word: &str, locator: &str) {
    let hits = catalog.search(&SearchQuery::new(word)).unwrap();
    let hit = hits
        .iter()
        .find(|m| m.locator == locator)
        .expect("item-level match");
    // A recording's path can also match its transcript Segments.
    assert!(hits.iter().all(|m| m.item_id == hit.item_id));
    let peek = catalog.peek(&PeekRequest::new(locator)).unwrap();
    assert!(
        peek.excerpts.iter().any(|e| e.text.contains(word)),
        "{:?}",
        peek.excerpts
    );
    assert_eq!(peek.media.unwrap().captured_at_ns, Some(JAN_1_2024));
    let day = |start| {
        catalog
            .search(&SearchQuery::from_media_filter(MediaFilter {
                created_after_ns: Some(start),
                created_before_ns: Some(start + 86_400_000_000_000),
                ..Default::default()
            }))
            .unwrap()
            .into_iter()
            .any(|m| m.locator == locator)
    };
    assert!(day(JAN_1_2024));
    assert!(!day(JAN_1_2024 - 86_400_000_000_000));
    assert!(!day(JAN_1_2024 + 86_400_000_000_000));
}

fn snapshot(root: &Path) -> std::collections::BTreeMap<std::path::PathBuf, Vec<u8>> {
    walkdir::WalkDir::new(root)
        .into_iter()
        .map(Result::unwrap)
        .filter(|e| e.file_type().is_file())
        .map(|e| (e.path().to_owned(), fs::read(e.path()).unwrap()))
        .collect()
}

#[test]
fn notes_sync_filters_decodes_and_tracks_same_size_edits() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let db = root.join("NoteStore.sqlite");
    let writer = Connection::open(&db).unwrap();
    writer.execute_batch("PRAGMA journal_mode=WAL; PRAGMA locking_mode=EXCLUSIVE;
        CREATE TABLE ZICCLOUDSYNCINGOBJECT(Z_PK INTEGER PRIMARY KEY, ZIDENTIFIER TEXT, ZTITLE1 TEXT,
          ZTITLE2 TEXT, ZFOLDER INTEGER, ZNOTEDATA INTEGER, ZSNIPPET TEXT, ZCREATIONDATE3 REAL,
          ZMODIFICATIONDATE1 REAL,ZISPASSWORDPROTECTED REAL,ZMARKEDFORDELETION INTEGER);
        CREATE TABLE ZICNOTEDATA(Z_PK INTEGER PRIMARY KEY,ZDATA BLOB);
        INSERT INTO ZICCLOUDSYNCINGOBJECT(Z_PK,ZTITLE2) VALUES(10,'Planning'),(11,'Recently Deleted');
        INSERT INTO ZICCLOUDSYNCINGOBJECT VALUES
          (1,'n1','Project',NULL,10,1,'old snippet',725760000,725846400,0,0),
          (2,'n2','Damaged',NULL,10,2,'recoverable',NULL,NULL,0,0),
          (3,'n3','Hidden',NULL,10,3,'secret',NULL,NULL,1,0),
          (4,'n4','Trashed',NULL,11,4,'secret',NULL,NULL,0,0),
          (5,'n5','Deleted',NULL,10,5,'secret',NULL,NULL,0,1);
        INSERT INTO ZICNOTEDATA VALUES (2,x'1f8b');").unwrap();
    writer
        .execute(
            "INSERT INTO ZICNOTEDATA VALUES(1,?1)",
            [note_data("firefly café")],
        )
        .unwrap();
    writer.execute_batch("BEGIN EXCLUSIVE").unwrap();
    let before = snapshot(root);
    let notes = AppleNotesConnector::new(root);
    let items = notes.scan().unwrap();
    assert_eq!(items.len(), 2);
    let item = items
        .iter()
        .find(|i| i.locator.ends_with("/note/n1"))
        .unwrap();
    assert_eq!(item.media_kind, ItemMediaKind::Text);
    assert_eq!(item.relative_path, "Planning/Project.txt");
    let file = notes.materialize(&item.locator).unwrap();
    assert!(file.is_temporary());
    let path = file.path().to_owned();
    let text = fs::read_to_string(&path).unwrap();
    assert!(text.contains("firefly café") && text.contains("2024-01-02"));
    drop(file);
    assert!(!path.exists());
    let mut catalog = Catalog::open(":memory:").unwrap();
    catalog
        .register_source(SourceKind::AppleNotes, db.to_str().unwrap(), Some("notes"))
        .unwrap();
    let suite = InterpreterSuite::native();
    assert_eq!(catalog.sync_source("notes", &suite).unwrap().indexed, 2);
    check_search(&catalog, "firefly", &item.locator);
    assert_eq!(
        catalog
            .search(&SearchQuery::new("recoverable"))
            .unwrap()
            .len(),
        1
    );
    assert_eq!(catalog.sync_source("notes", &suite).unwrap().skipped, 2);
    assert_eq!(snapshot(root), before);
    writer
        .execute(
            "UPDATE ZICNOTEDATA SET ZDATA=?1 WHERE Z_PK=1",
            [note_data("orchard café")],
        )
        .unwrap();
    writer
        .execute_batch(
            "UPDATE ZICCLOUDSYNCINGOBJECT SET ZISPASSWORDPROTECTED=1 WHERE Z_PK=2; COMMIT",
        )
        .unwrap();
    let updated = catalog.sync_source("notes", &suite).unwrap();
    assert_eq!((updated.updated, updated.marked_stale), (1, 1));
    check_search(&catalog, "orchard", &item.locator);
    let locked = items
        .iter()
        .find(|i| i.locator.ends_with("/note/n2"))
        .unwrap();
    assert!(
        catalog
            .peek(&PeekRequest::new(&locked.locator))
            .unwrap()
            .excerpts
            .is_empty()
    );
    assert!(
        catalog
            .search(&SearchQuery::new("recoverable"))
            .unwrap()
            .is_empty()
    );
}

#[test]
fn notes_only_borrow_local_media_of_active_notes() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    Connection::open(root.join("NoteStore.sqlite")).unwrap().execute_batch("
        CREATE TABLE ZICCLOUDSYNCINGOBJECT(Z_PK INTEGER PRIMARY KEY,ZIDENTIFIER TEXT,ZTITLE1 TEXT,
            ZTITLE2 TEXT,ZFOLDER INTEGER,ZNOTEDATA INTEGER,ZNOTE INTEGER,ZMEDIA INTEGER,ZISPASSWORDPROTECTED INTEGER);
        INSERT INTO ZICCLOUDSYNCINGOBJECT VALUES
            (1,'folder',NULL,'Trips',NULL,NULL,NULL,NULL,0),
            (2,'note','Austin',NULL,1,7,NULL,NULL,0),
            (3,'locked','Private',NULL,1,8,NULL,NULL,1),
            (4,'att1',NULL,NULL,NULL,NULL,2,5,0),
            (5,'media1',NULL,NULL,NULL,NULL,NULL,NULL,0),
            (6,'att2',NULL,NULL,NULL,NULL,3,NULL,0),
            (7,'att3',NULL,NULL,NULL,NULL,2,NULL,0),
            (8,'missing',NULL,NULL,NULL,NULL,2,NULL,0);").unwrap();
    for path in [
        "Accounts/account/Media/media1/1/receipt.pdf",
        "FallbackImages/att3.png",
        "Media/att2/hidden.jpg",
        "Media/att1/ignored.mp4",
    ] {
        let file = root.join(path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, b"fixture").unwrap();
    }
    std::os::unix::fs::symlink(
        root.join("FallbackImages/att3.png"),
        root.join("Media/att1/link.png"),
    )
    .unwrap();
    let notes = AppleNotesConnector::new(root);
    let items = notes.scan().unwrap();
    assert_eq!(items.len(), 3, "{items:?}");
    for (media, name) in [
        (ItemMediaKind::Image, "att3.png"),
        (ItemMediaKind::Pdf, "receipt.pdf"),
    ] {
        let item = items.iter().find(|i| i.media_kind == media).unwrap();
        assert_eq!(item.relative_path, format!("Trips/Austin/{name}"));
        assert!(item.locator.contains("/attachment/"));
        let borrowed = AppleNotesConnector::new(root)
            .materialize_preview(&item.locator)
            .unwrap();
        assert!(!borrowed.is_temporary());
        assert!(borrowed.path().ends_with(name));
    }
}

#[test]
fn memos_apply_metadata_and_never_resurrect_deleted_audio() {
    use everyindex::connector::AppleVoiceMemosConnector;
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let audio = root.join("one.m4a");
    assert!(
        std::process::Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:duration=1",
                "-c:a",
                "aac"
            ])
            .arg(&audio)
            .status()
            .unwrap()
            .success()
    );
    let memos = AppleVoiceMemosConnector::new(root);
    assert_eq!(memos.scan().unwrap()[0].relative_path, "one.m4a");
    for f in ["trashed file.m4a", "evicted.m4a", "other.M4A"] {
        fs::write(root.join(f), b"placeholder").unwrap();
    }
    let db = Connection::open(root.join("CloudRecordings.db")).unwrap();
    db.execute_batch("CREATE TABLE ZCLOUDRECORDING(ZUNIQUEID TEXT, ZPATH TEXT,ZCUSTOMLABEL TEXT, ZCUSTOMLABELFORSORTING TEXT, ZDATE REAL,ZDURATION REAL,ZDELETED INTEGER,ZEVICTIONDATE REAL);
        INSERT INTO ZCLOUDRECORDING VALUES
            ('unique','/backup/one.m4a',NULL,'Harmonica',725760000,1.125,0,NULL),
            ('missing','two.m4a',NULL,NULL,NULL,NULL,0,NULL),
            ('deleted','file:///backup/trashed%20file.m4a',NULL,NULL,NULL,NULL,1,NULL),
            ('evicted','evicted.m4a',NULL,NULL,NULL,NULL,0,123);").unwrap();
    let items = memos.scan().unwrap();
    assert_eq!(items.len(), 2);
    let memo = items
        .iter()
        .find(|i| i.relative_path == "Harmonica.m4a")
        .unwrap();
    assert_eq!(memo.media_kind, ItemMediaKind::Audio);
    assert!(memo.locator.starts_with("voicememos://"));
    assert_eq!(memos.materialize(&memo.locator).unwrap().path(), audio);
    assert_eq!(
        memos.media_hints().unwrap()[&memo.locator].duration_ms,
        Some(1125)
    );
    fs::remove_file(root.join("other.M4A")).unwrap();
    let before = snapshot(root);
    let mut catalog = Catalog::open(":memory:").unwrap();
    catalog
        .register_source(
            SourceKind::AppleVoiceMemos,
            root.to_str().unwrap(),
            Some("memos"),
        )
        .unwrap();
    use everyindex::interpreter::{InterpreterError, SpeechInterpreter, TranscriptSpan};
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    struct Speech(Arc<AtomicUsize>);
    impl SpeechInterpreter for Speech {
        fn name(&self) -> &str {
            "fake"
        }
        fn version(&self) -> &str {
            "1"
        }
        fn transcribe_audio(&self, path: &Path) -> Result<Vec<TranscriptSpan>, InterpreterError> {
            assert!(path.is_file());
            self.0.fetch_add(1, Ordering::Relaxed);
            Ok(vec![TranscriptSpan {
                start_ms: 0,
                end_ms: 900,
                text: "Quartet rehearsal".into(),
            }])
        }
    }
    let calls = Arc::new(AtomicUsize::new(0));
    let suite = InterpreterSuite::native().with_speech(Box::new(Speech(calls.clone())));
    let first = catalog.sync_source("memos", &suite).unwrap();
    assert_eq!(first.indexed, 1, "{first:?}");
    check_search(&catalog, "Harmonica", &memo.locator);
    assert_eq!(
        catalog
            .peek(&PeekRequest::new(&memo.locator))
            .unwrap()
            .media
            .unwrap()
            .duration_ms,
        Some(1125)
    );
    assert_eq!(catalog.sync_source("memos", &suite).unwrap().skipped, 1);
    assert_eq!(before, snapshot(root));
    db.execute_batch(
        "UPDATE ZCLOUDRECORDING SET ZCUSTOMLABEL='Resonance' WHERE ZUNIQUEID='unique'",
    )
    .unwrap();
    assert_eq!(catalog.sync_source("memos", &suite).unwrap().updated, 1);
    check_search(&catalog, "Resonance", &memo.locator);
    let transcript = catalog.search(&SearchQuery::new("Quartet")).unwrap();
    assert!(
        transcript
            .iter()
            .any(|m| m.locator.starts_with(&memo.locator))
    );
    assert_eq!(calls.load(Ordering::Relaxed), 1);
    db.execute_batch("UPDATE ZCLOUDRECORDING SET ZDELETED=1")
        .unwrap();
    assert_eq!(
        catalog.sync_source("memos", &suite).unwrap().marked_stale,
        1
    );
    assert!(memos.scan().unwrap().is_empty());
}

#[test]
fn browser_merges_bookmarks_and_locked_history_by_url() {
    use everyindex::connector::BrowserConnector;
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    fs::write(root.join("Bookmarks"),serde_json::json!({"roots":{
        "bookmark_bar":{"name":"Favorites","children":[{"name":"Research","children":[
            {"name":"Nebula","url":"https://EXAMPLE.org:443/chart#star","date_added":"13348540800000000"},
            {"name":"bad","url":"javascript:alert(1)"}]}]},
        "other":{"children":[{"name":"local","url":"file:///private"}]},
        "synced":{"children":[{"name":"inline","url":"data:,example"}]}
    }}).to_string()).unwrap();
    let db = Connection::open(root.join("History")).unwrap();
    db.execute_batch(
        "PRAGMA journal_mode=WAL; PRAGMA locking_mode=EXCLUSIVE;
        CREATE TABLE urls(url TEXT,title TEXT,visit_count INTEGER,last_visit_time INTEGER);
        INSERT INTO urls VALUES
        ('https://example.org/chart','Stale label',3,13348540801000000),
        ('https://visit.example','Glacier',8,13348540800000000),
        ('https://redirect.example','  ',1,0), ('chrome://settings','Settings',1,0),
        ('about:blank','About',1,0); BEGIN EXCLUSIVE;",
    )
    .unwrap();
    let before = snapshot(root);
    let profile = BrowserConnector::new(root);
    let items = profile.scan().unwrap();
    assert_eq!(items.len(), 2);
    let bookmark = items
        .iter()
        .find(|i| i.relative_path.ends_with("Research/Nebula.txt"))
        .unwrap();
    let history = items
        .iter()
        .find(|i| i.relative_path.ends_with("Glacier.txt"))
        .unwrap();
    assert!(bookmark.locator.starts_with("browser://"));
    let file = profile.materialize(&bookmark.locator).unwrap();
    assert!(file.is_temporary());
    let rendered = fs::read_to_string(file.path()).unwrap();
    assert!(
        rendered.contains("Kind: bookmark")
            && rendered.contains("Domain: example.org")
            && !rendered.contains("Stale label")
    );
    let mut catalog = Catalog::open(":memory:").unwrap();
    catalog
        .register_source(SourceKind::Browser, root.to_str().unwrap(), Some("web"))
        .unwrap();
    let suite = InterpreterSuite::native();
    assert_eq!(catalog.sync_source("web", &suite).unwrap().indexed, 2);
    check_search(&catalog, "Nebula", &bookmark.locator);
    check_search(&catalog, "Glacier", &history.locator);
    assert_eq!(catalog.sync_source("web", &suite).unwrap().skipped, 2);
    assert_eq!(snapshot(root), before);
    db.execute_batch("UPDATE urls SET title='Crystal' WHERE title='Glacier'; DELETE FROM urls WHERE title='Stale label'; COMMIT;").unwrap();
    fs::write(root.join("Bookmarks"), r#"{"roots":{}}"#).unwrap();
    let report = catalog.sync_source("web", &suite).unwrap();
    assert_eq!((report.updated, report.marked_stale), (1, 1));
    check_search(&catalog, "Crystal", &history.locator);
}

#[test]
fn safari_binary_and_xml_bookmarks_and_latest_titled_visit() {
    use everyindex::connector::BrowserConnector;
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let db = Connection::open(root.join("History.db")).unwrap();
    db.execute_batch("CREATE TABLE history_items(id INTEGER PRIMARY KEY,url TEXT,visit_count INTEGER);
        CREATE TABLE history_visits(id INTEGER PRIMARY KEY,history_item INTEGER,title TEXT,visit_time REAL);
        INSERT INTO history_items VALUES(1,'https://fern.example/page',3),(2,'https://reed.example',1);
        INSERT INTO history_visits VALUES (1,1,'Earlier',1000),(2,1,'Botanical',725760000),
          (3,1,NULL,725761000),(4,2,'Overridden',123);").unwrap();
    let library = plist::Value::from_reader_xml(
        br#"<plist version="1.0"><dict><key>Children</key><array>
        <dict><key>Title</key><string>Favorites</string><key>Children</key><array>
        <dict><key>URLString</key><string>https://reed.example/</string>
        <key>DateAdded</key><date>2024-01-01T00:00:00Z</date>
        <key>URIDictionary</key><dict><key>title</key><string>Woodwind</string></dict></dict>
        </array></dict></array></dict></plist>"#
            .as_slice(),
    )
    .unwrap();
    let path = root.join("Bookmarks.plist");
    library.to_file_xml(&path).unwrap();
    let browser = BrowserConnector::new(root);
    let items = browser.scan().unwrap();
    assert_eq!(items.len(), 2);
    library.to_file_binary(&path).unwrap();
    assert_eq!(browser.scan().unwrap(), items);
    let mut catalog = Catalog::open(":memory:").unwrap();
    catalog
        .register_source(SourceKind::Browser, root.to_str().unwrap(), Some("safari"))
        .unwrap();
    let suite = InterpreterSuite::native();
    assert_eq!(catalog.sync_source("safari", &suite).unwrap().indexed, 2);
    for name in ["Woodwind", "Botanical"] {
        let item = items
            .iter()
            .find(|i| i.relative_path.contains(name))
            .unwrap();
        check_search(&catalog, name, &item.locator);
    }
    assert_eq!(catalog.sync_source("safari", &suite).unwrap().skipped, 2);
    db.execute_batch("DELETE FROM history_visits WHERE history_item=1;")
        .unwrap();
    assert_eq!(
        catalog.sync_source("safari", &suite).unwrap().marked_stale,
        1
    );
}

mod common;
#[cfg(target_os = "macos")]
#[test]
fn cli_default_roots_aliases_and_date_filters_use_only_a_fake_home() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    let library = home.join("Library");
    let notes = library.join("Group Containers/group.com.apple.notes");
    let memos = library.join("Group Containers/group.com.apple.VoiceMemos.shared/Recordings");
    let old_memos = library.join("Application Support/com.apple.voicememos/Recordings");
    let ardia = library.join("Application Support/Ardia/Default");
    let safari = library.join("Safari");
    for dir in [&notes, &old_memos, &safari] {
        fs::create_dir_all(dir).unwrap();
    }
    Connection::open(notes.join("NoteStore.sqlite")).unwrap().execute_batch(
        "CREATE TABLE ZICCLOUDSYNCINGOBJECT (Z_PK INTEGER PRIMARY KEY,ZTITLE1 TEXT,ZCREATIONDATE REAL);
         INSERT INTO ZICCLOUDSYNCINGOBJECT VALUES (1,'Moonstone',725760000)").unwrap();
    fs::write(
        safari.join("Bookmarks.plist"),
        b"<plist version=\"1.0\"><dict><key>Children</key><array/></dict></plist>",
    )
    .unwrap();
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
    let add = |alias: &str, expected: &Path| {
        let source = run(&["source", "add", "--kind", alias, "--name", alias]);
        assert_eq!(source["kind"], SourceKind::parse(alias).unwrap().as_str());
        assert_eq!(
            source["root_locator"],
            expected.canonicalize().unwrap().to_str().unwrap()
        );
    };
    add("notes", &notes);
    add("apple-notes", &notes);
    add("safari", &safari);
    add("voice-memos", &old_memos);
    fs::create_dir_all(&memos).unwrap();
    fs::create_dir_all(&ardia).unwrap();
    fs::write(ardia.join("Bookmarks"), r#"{"roots":{}}"#).unwrap();
    add("voicememos", &memos);
    add("apple-voice-memos", &memos);
    add("browser", &ardia);
    add("ardia", &ardia);
    run(&["sync"]);
    let hits = run(&[
        "search",
        "Moonstone",
        "--after",
        "2024-01-01",
        "--before",
        "2024-01-02",
    ]);
    assert_eq!(hits.as_array().unwrap().len(), 1);
    assert_eq!(
        run(&["peek", hits[0]["locator"].as_str().unwrap()])["relative_path"],
        "Notes/Moonstone.txt"
    );
    assert_eq!(
        run(&["search", "Moonstone", "--before", "2024-01-01"]),
        serde_json::json!([])
    );
}

#[test]
fn visual_rerank_borrows_only_notes_images() {
    use everyindex::interpreter::{InterpreterError, OcrInterpreter, RerankInterpreter};
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    struct Ocr;
    impl OcrInterpreter for Ocr {
        fn name(&self) -> &str {
            "fake"
        }
        fn version(&self) -> &str {
            "1"
        }
        fn extract_text(&self, _: &Path) -> Result<String, InterpreterError> {
            Ok("carillon".into())
        }
    }
    struct Rerank(Arc<AtomicBool>);
    impl RerankInterpreter for Rerank {
        fn rerank(&self, _: &str, docs: &[String]) -> Result<Vec<f64>, InterpreterError> {
            Ok(vec![0.1; docs.len()])
        }
        fn supports_visual_rerank(&self) -> bool {
            true
        }
        fn rerank_images(
            &self,
            _: &str,
            paths: &[std::path::PathBuf],
        ) -> Result<Option<Vec<f64>>, InterpreterError> {
            assert_eq!(paths.len(), 2);
            assert!(
                paths
                    .iter()
                    .all(|p| p.is_file() && p.parent().unwrap().ends_with("Media/att"))
            );
            self.0.store(true, Ordering::Relaxed);
            Ok(Some(vec![0.2, 0.8]))
        }
    }
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    Connection::open(root.join("NoteStore.sqlite")).unwrap().execute_batch(
        "CREATE TABLE ZICCLOUDSYNCINGOBJECT (Z_PK INTEGER PRIMARY KEY,ZTITLE1 TEXT,ZIDENTIFIER TEXT,ZNOTE INTEGER);
         INSERT INTO ZICCLOUDSYNCINGOBJECT VALUES (1,'carillon','note',NULL),(2,NULL,'att',1)").unwrap();
    fs::create_dir_all(root.join("Media/att")).unwrap();
    for color in ["red", "blue"] {
        assert!(
            std::process::Command::new("ffmpeg")
                .args([
                    "-v",
                    "error",
                    "-f",
                    "lavfi",
                    "-i",
                    &format!("color={color}:s=16x16"),
                    "-frames:v",
                    "1"
                ])
                .arg(root.join(format!("Media/att/{color}.png")))
                .status()
                .unwrap()
                .success()
        );
    }
    let called = Arc::new(AtomicBool::new(false));
    let mut catalog = Catalog::open(":memory:")
        .unwrap()
        .with_reranker(Box::new(Rerank(called.clone())));
    catalog
        .register_source(
            SourceKind::AppleNotes,
            root.to_str().unwrap(),
            Some("notes"),
        )
        .unwrap();
    let suite = InterpreterSuite::new(Box::new(Ocr), Box::new(common::NoopPdf));
    assert_eq!(catalog.sync_source("notes", &suite).unwrap().indexed, 3);
    assert_eq!(
        catalog.search(&SearchQuery::new("carillon")).unwrap().len(),
        3
    );
    assert!(called.load(Ordering::Relaxed));
}

#[test]
fn firefox_and_zen_places_sync_search_update_and_stale_removal() {
    use everyindex::connector::BrowserConnector;

    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let db = Connection::open(root.join("places.sqlite")).unwrap();
    db.execute_batch(
        "PRAGMA journal_mode=WAL; PRAGMA locking_mode=EXCLUSIVE;
         CREATE TABLE moz_places(
             id INTEGER PRIMARY KEY,
             url LONGVARCHAR,
             title LONGVARCHAR,
             visit_count INTEGER DEFAULT 0,
             hidden INTEGER DEFAULT 0,
             last_visit_date INTEGER
         );
         CREATE TABLE moz_bookmarks(
             id INTEGER PRIMARY KEY,
             type INTEGER,
             fk INTEGER,
             parent INTEGER,
             title LONGVARCHAR,
             dateAdded INTEGER,
             lastModified INTEGER,
             guid TEXT
         );
         INSERT INTO moz_places VALUES
             (1, 'https://docs.example.org/rust-book#ch1', 'Old Title', 5, 0, 1704067200000000),
             (2, 'https://zen.example.org/guide', 'Zen Keyboard Guide', 3, 0, 1704067200000000),
             (3, 'https://hidden.example.org/bounce', 'Bounce', 1, 1, 1704153600000000),
             (4, 'https://unvisited.example.org/only', 'Unvisited', 0, 0, NULL);
         INSERT INTO moz_bookmarks VALUES
             (1, 2, NULL, 0, '', NULL, NULL, 'root________'),
             (2, 2, NULL, 1, 'Bookmarks Menu', NULL, NULL, 'menu________'),
             (3, 2, NULL, 2, 'Engineering', NULL, NULL, 'eng_folder__'),
             (4, 2, NULL, 1, 'tags', NULL, NULL, 'tags________'),
             (5, 2, NULL, 4, 'rust', NULL, NULL, 'tag_rust____'),
             (6, 1, 1, 3, 'Rust Book Handbook', 1704067200000000, NULL, 'bm_rust_____'),
             (7, 1, 1, 5, NULL, 1704067200000000, NULL, 'bm_tag_copy_');
         BEGIN EXCLUSIVE;",
    )
    .unwrap();

    let before = snapshot(root);
    let browser = BrowserConnector::new(root);
    let items = browser.scan().unwrap();
    assert_eq!(items.len(), 2);
    let bm = items
        .iter()
        .find(|i| {
            i.relative_path
                .ends_with("Engineering/Rust Book Handbook.txt")
        })
        .unwrap();
    let hist = items
        .iter()
        .find(|i| i.relative_path.ends_with("Zen Keyboard Guide.txt"))
        .unwrap();

    let mut catalog = Catalog::open(":memory:").unwrap();
    catalog
        .register_source(SourceKind::Browser, root.to_str().unwrap(), Some("firefox"))
        .unwrap();
    let suite = InterpreterSuite::native();
    assert_eq!(catalog.sync_source("firefox", &suite).unwrap().indexed, 2);
    check_search(&catalog, "Rust Book Handbook", &bm.locator);
    check_search(&catalog, "Zen Keyboard Guide", &hist.locator);
    assert_eq!(catalog.sync_source("firefox", &suite).unwrap().skipped, 2);
    assert_eq!(snapshot(root), before);

    db.execute_batch(
        "UPDATE moz_places SET title='Zen Shortcuts Reference' WHERE id=2;
         DELETE FROM moz_bookmarks WHERE id=6;
         DELETE FROM moz_places WHERE id=1;
         COMMIT;",
    )
    .unwrap();
    let report = catalog.sync_source("firefox", &suite).unwrap();
    assert_eq!((report.updated, report.marked_stale), (1, 1));
    check_search(&catalog, "Shortcuts Reference", &hist.locator);
}

#[test]
fn cli_browser_aliases_target_each_installed_browser_without_name_collisions() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();

    let write_chromium = |dir: &Path, title: &str, url: &str| {
        fs::create_dir_all(dir).unwrap();
        fs::write(
            dir.join("Bookmarks"),
            serde_json::json!({
                "roots": {
                    "bookmark_bar": {
                        "name": "Bookmarks",
                        "children": [{"name": title, "url": url, "date_added": "13348540800000000"}]
                    }
                }
            })
            .to_string(),
        )
        .unwrap();
    };
    let write_gecko = |dir: &Path, title: &str, url: &str| {
        fs::create_dir_all(dir).unwrap();
        let db = Connection::open(dir.join("places.sqlite")).unwrap();
        db.execute_batch(&format!(
            "CREATE TABLE moz_places(id INTEGER PRIMARY KEY, url TEXT, title TEXT, visit_count INTEGER, hidden INTEGER, last_visit_date INTEGER);
             CREATE TABLE moz_bookmarks(id INTEGER PRIMARY KEY, type INTEGER, fk INTEGER, parent INTEGER, title TEXT, dateAdded INTEGER, lastModified INTEGER, guid TEXT);
             INSERT INTO moz_places VALUES (1, '{url}', '{title}', 2, 0, 1704067200000000);"
        ))
        .unwrap();
    };

    let (chrome_dir, brave_dir, edge_dir, vivaldi_dir, firefox_dir, zen_dir) =
        if cfg!(target_os = "macos") {
            let app = home.join("Library/Application Support");
            (
                app.join("Google/Chrome/Default"),
                app.join("BraveSoftware/Brave-Browser/Default"),
                app.join("Microsoft Edge/Default"),
                app.join("Vivaldi/Default"),
                app.join("Firefox/Profiles/ff1.default-release"),
                app.join("zen/Profiles/zen1.default"),
            )
        } else {
            let cfg = home.join(".config");
            (
                cfg.join("google-chrome/Default"),
                cfg.join("BraveSoftware/Brave-Browser/Default"),
                cfg.join("microsoft-edge/Default"),
                cfg.join("vivaldi/Default"),
                home.join(".mozilla/firefox/ff1.default-release"),
                home.join(".zen/zen1.default"),
            )
        };

    write_chromium(
        &chrome_dir,
        "Chrome Quasar",
        "https://chrome.example/quasar",
    );
    write_chromium(&brave_dir, "Brave Nebula", "https://brave.example/nebula");
    write_chromium(&edge_dir, "Edge Pulsar", "https://edge.example/pulsar");
    write_chromium(
        &vivaldi_dir,
        "Vivaldi Comet",
        "https://vivaldi.example/comet",
    );
    write_gecko(
        &firefox_dir,
        "Firefox Aurora",
        "https://firefox.example/aurora",
    );
    write_gecko(&zen_dir, "Zen Solstice", "https://zen.example/solstice");

    let mut expected: Vec<(&str, std::path::PathBuf, &str)> = vec![
        ("chrome", chrome_dir, "Chrome Quasar"),
        ("brave", brave_dir, "Brave Nebula"),
        ("edge", edge_dir, "Edge Pulsar"),
        ("vivaldi", vivaldi_dir, "Vivaldi Comet"),
        ("firefox", firefox_dir, "Firefox Aurora"),
        ("zen", zen_dir, "Zen Solstice"),
    ];

    if cfg!(target_os = "macos") {
        let app = home.join("Library/Application Support");
        let arc_dir = app.join("Arc/User Data/Default");
        let dia_dir = app.join("Dia/User Data/Default");
        write_chromium(&arc_dir, "Arc Horizon", "https://arc.example/horizon");
        write_chromium(&dia_dir, "Dia Meridian", "https://dia.example/meridian");
        expected.push(("arc", arc_dir, "Arc Horizon"));
        expected.push(("dia", dia_dir, "Dia Meridian"));
    }

    let run = |args: &[&str]| {
        let out = common::eidx_bin()
            .env_clear()
            .env("HOME", home)
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .arg("--catalog")
            .arg(home.join("catalog.sqlite"))
            .arg("--no-semantic")
            .arg("--no-rerank")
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

    for (alias, dir, _) in &expected {
        let src = run(&["source", "add", "--kind", alias]);
        assert_eq!(src["kind"], "browser");
        assert_eq!(src["name"], *alias);
        assert_eq!(
            src["root_locator"],
            dir.canonicalize().unwrap().to_str().unwrap()
        );
    }

    run(&["sync"]);

    for (alias, _, query) in &expected {
        let hits = run(&["search", query, "--source-kind", alias]);
        let arr = hits.as_array().unwrap();
        assert_eq!(
            arr.len(),
            1,
            "expected 1 hit for {alias} query {query}: {hits}"
        );
        assert_eq!(arr[0]["source_name"], *alias);
    }
}
