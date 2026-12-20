//! End-to-end tests for reading highlights (Apple Books, Kindle), portable bookmark exports
//! (Netscape HTML, Raindrop CSV, Pocket CSV, Instapaper CSV), and the synthetic seed scenario
//! generator (ADR 0037).

mod common;

use common::{eidx_bin, fast_stub_interpreters, repo_root};
use everyindex::catalog::{Catalog, PeekRequest, SearchQuery};
use everyindex::connector::{AppleNotesConnector, BrowserConnector, Connector};
use rusqlite::Connection;
use serde_json::Value;
use std::fs;
use std::process::Command;

fn run_json(cmd: &mut Command) -> Value {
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

#[test]
fn seed_scenarios_end_to_end_indexes_kindle_apple_books_bookmarks_and_chats() {
    let tmp = tempfile::tempdir().unwrap();
    let seed_dir = tmp.path().join("seed");
    let seed_run = Command::new("python3")
        .arg(repo_root().join("evals/seed_scenarios.py"))
        .args(["--out", seed_dir.to_str().unwrap()])
        .output()
        .expect("run seed_scenarios.py");
    assert!(
        seed_run.status.success(),
        "seed generator failed: {}",
        String::from_utf8_lossy(&seed_run.stderr)
    );

    let cat_path = tmp.path().join("catalog.sqlite");
    let manifest: Value =
        serde_json::from_str(&fs::read_to_string(seed_dir.join("scenarios.json")).unwrap())
            .unwrap();

    // Register every seeded source via the real CLI `--kind` aliases.
    for src in manifest["sources"].as_array().unwrap() {
        let name = src["name"].as_str().unwrap();
        let kind = src["kind"].as_str().unwrap();
        let path = seed_dir.join(src["path"].as_str().unwrap());
        let out = eidx_bin()
            .args([
                "--catalog",
                cat_path.to_str().unwrap(),
                "source",
                "add",
                "--kind",
                kind,
                "--name",
                name,
                path.to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "source add {name} ({kind}) failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    let sync_out = eidx_bin()
        .args(["--catalog", cat_path.to_str().unwrap(), "sync"])
        .output()
        .unwrap();
    assert!(
        sync_out.status.success(),
        "sync failed: {}",
        String::from_utf8_lossy(&sync_out.stderr)
    );

    // Second sync is completely idle (zero churn).
    let idle =
        run_json(eidx_bin().args(["--catalog", cat_path.to_str().unwrap(), "--json", "sync"]));
    for report in idle.as_array().unwrap() {
        assert_eq!(report["indexed"], 0, "{report}");
        assert_eq!(report["updated"], 0, "{report}");
        assert_eq!(report["marked_stale"], 0, "{report}");
    }

    // Verify every query scenario in `scenarios.json` hits its expected source and content!
    let catalog = Catalog::open(&cat_path).unwrap();
    for case in manifest["queries"].as_array().unwrap() {
        let q = case["query"].as_str().unwrap();
        let expect_source = case["expect_source"].as_str().unwrap();
        let expect_sub = case["expect_substring"].as_str().unwrap();
        let hits = catalog
            .search(&SearchQuery::new(q).with_source(expect_source))
            .unwrap();
        assert!(
            !hits.is_empty(),
            "expected match for query '{q}' in source '{expect_source}'"
        );
        let peek = catalog.peek(&PeekRequest::new(&hits[0].locator)).unwrap();
        let body = &peek.excerpts[0].text;
        assert!(
            body.contains(expect_sub),
            "expected '{expect_sub}' in Peek for '{q}':\n{body}"
        );
    }

    // Deleted Apple Books annotation (ZANNOTATIONDELETED = 1) must NEVER be indexed.
    assert!(
        catalog
            .search(&SearchQuery::new("Deleted highlight sentinel"))
            .unwrap()
            .is_empty()
    );

    // Kindle duplicate clipping is deduplicated (1 highlight + 1 note on page 182 = 1 highlight match).
    let dup_hits = catalog
        .search(&SearchQuery::new("LSM-trees sequential appends").with_source("kindle"))
        .unwrap();
    assert_eq!(dup_hits.len(), 1);
    assert!(dup_hits[0].locator.contains("/reading/kindle/"));

    // Bookmark locators use `browser://<root>/<sha256(url)>` matching Raycast URL verification.
    let bm_hits = catalog
        .search(&SearchQuery::new("FTS5 BM25 custom tokenizers").with_source("bookmarks"))
        .unwrap();
    assert_eq!(bm_hits.len(), 1);
    assert!(bm_hits[0].locator.starts_with("browser://"));
    let bm_peek = catalog
        .peek(&PeekRequest::new(&bm_hits[0].locator))
        .unwrap();
    assert!(
        bm_peek.excerpts[0]
            .text
            .contains("URL: https://www.sqlite.org/fts5.html")
    );
    assert!(
        bm_peek.excerpts[0]
            .text
            .contains("Folder: Engineering/Databases")
    );
    assert!(
        bm_peek.excerpts[0]
            .text
            .contains("Tags: sqlite,search,bm25")
    );
}

#[test]
fn platform_validation_single_file_registration_view_dos_and_security_guards() {
    let tmp = tempfile::tempdir().unwrap();
    let cat_path = tmp.path().join("guard.sqlite");

    // 1. Single-file Raindrop CSV + Pocket CSV + Instapaper CSV + Kindle txt registration.
    let raindrop = tmp.path().join("raindrop.csv");
    fs::write(
        &raindrop,
        "id,title,note,excerpt,url,folder,tags,created,cover,highlights,favorite\n\
         1,\"Rust Async \"\"Pin\"\" Guide\",\"Great mental model\",\"Pinning prevents moves\",https://user:secret@example.org/pin#frag,\"Rust/Async\",\"rust,async\",2025-04-01T10:00:00Z,,\"Unpin is auto-implemented\",true\n\
         2,\"Evil JS\",,,javascript:alert(1),Bad,xss,2025-04-01T10:00:00Z,,,false\n",
    )
    .unwrap();

    let add_rd = eidx_bin()
        .args([
            "--catalog",
            cat_path.to_str().unwrap(),
            "source",
            "add",
            "--kind",
            "raindrop",
            "--name",
            "rd",
            raindrop.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        add_rd.status.success(),
        "{}",
        String::from_utf8_lossy(&add_rd.stderr)
    );

    // Passing Raindrop CSV to `--kind pocket` fails closed with platform mismatch error!
    let mismatch = eidx_bin()
        .args([
            "--catalog",
            cat_path.to_str().unwrap(),
            "source",
            "add",
            "--kind",
            "pocket",
            raindrop.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(!mismatch.status.success());
    assert!(
        String::from_utf8_lossy(&mismatch.stderr).contains("no Pocket bookmark export found"),
        "{}",
        String::from_utf8_lossy(&mismatch.stderr)
    );

    let mut catalog = Catalog::open(&cat_path).unwrap();
    let interp = fast_stub_interpreters();
    let report = catalog.sync_source("rd", &interp).unwrap();
    assert_eq!(report.indexed, 1, "javascript: URL must be rejected");
    let hits = catalog
        .search(&SearchQuery::new("Pinning prevents moves"))
        .unwrap();
    assert_eq!(hits.len(), 1);
    let peek = catalog.peek(&PeekRequest::new(&hits[0].locator)).unwrap();
    let text = &peek.excerpts[0].text;
    assert!(text.contains("URL: https://example.org/pin"));
    assert!(!text.contains("secret"), "URL credentials must be stripped");
    assert!(!text.contains("#frag"), "URL fragment must be stripped");

    // 2. Recursive-CTE VIEW disguised as Apple Books `ZAEANNOTATION` must be rejected!
    let evil_db = tmp.path().join("evil_books.sqlite");
    let conn = Connection::open(&evil_db).unwrap();
    conn.execute_batch(
        "CREATE VIEW ZAEANNOTATION AS WITH RECURSIVE c(n) AS (SELECT 1 UNION ALL SELECT n+1 FROM c) \
         SELECT 'u' AS ZANNOTATIONUUID, 'a' AS ZANNOTATIONASSETID, 'boom' AS ZANNOTATIONSELECTEDTEXT, \
         NULL AS ZANNOTATIONNOTE, 0 AS ZANNOTATIONDELETED FROM c;",
    )
    .unwrap();
    assert!(!everyindex::connector::reading::is_reading_root(&evil_db));

    // 3. Symlinked reading / bookmark root fails closed on scan.
    #[cfg(unix)]
    {
        let link = tmp.path().join("rd_link.csv");
        std::os::unix::fs::symlink(&raindrop, &link).unwrap();
        assert!(BrowserConnector::new(&link).scan().is_err());

        let kindle = tmp.path().join("My Clippings.txt");
        fs::write(
            &kindle,
            "Book (Author)\n- Your Highlight on Location 1-2 | Added on Monday, January 1, 2025 10:00:00 AM\n\nQuote text\n==========\n",
        )
        .unwrap();
        let klink = tmp.path().join("k_link.txt");
        std::os::unix::fs::symlink(&kindle, &klink).unwrap();
        assert!(AppleNotesConnector::new(&klink).scan().is_err());
    }
}

#[test]
fn date_filters_incremental_staleness_highlights_validation_and_seed_determinism() {
    let tmp = tempfile::tempdir().unwrap();

    // 1. Determinism: two runs of `evals/seed_scenarios.py` produce identical file trees & bytes.
    let seed_a = tmp.path().join("seed_a");
    let seed_b = tmp.path().join("seed_b");
    for out in [&seed_a, &seed_b] {
        let status = Command::new("python3")
            .arg(repo_root().join("evals/seed_scenarios.py"))
            .args(["--out", out.to_str().unwrap()])
            .status()
            .expect("run seed_scenarios.py");
        assert!(status.success());
    }
    for rel in [
        "reading/kindle/My Clippings.txt",
        "reading/apple-books/AEAnnotation/AEAnnotation_seed.sqlite",
        "reading/apple-books/BKLibrary/BKLibrary_seed.sqlite",
        "bookmarks/netscape_bookmarks.html",
        "bookmarks/raindrop_export.csv",
        "bookmarks/pocket_export.csv",
        "bookmarks/instapaper_export.csv",
        "chats/signal-exports/signal_messages.jsonl",
        "scenarios.json",
    ] {
        assert_eq!(
            fs::read(seed_a.join(rel)).unwrap(),
            fs::read(seed_b.join(rel)).unwrap(),
            "non-deterministic seed output for {rel}"
        );
    }

    // 2. `--kind highlights` rejects an Apple Notes directory (`NoteStore.sqlite`).
    let cat_path = tmp.path().join("extra.sqlite");
    let fake_notes = tmp.path().join("AppleNotesDir");
    fs::create_dir_all(&fake_notes).unwrap();
    fs::write(fake_notes.join("NoteStore.sqlite"), b"not-highlights").unwrap();
    let bad_hl = eidx_bin()
        .args([
            "--catalog",
            cat_path.to_str().unwrap(),
            "source",
            "add",
            "--kind",
            "highlights",
            fake_notes.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(!bad_hl.status.success());
    assert!(
        String::from_utf8_lossy(&bad_hl.stderr).contains("no Apple Books or Kindle highlights"),
        "{}",
        String::from_utf8_lossy(&bad_hl.stderr)
    );

    // 3. Single-file Pocket CSV, Instapaper CSV, Kindle, plus `--after`/`--before` & deletion staleness.
    let kindle_path = tmp.path().join("My Clippings.txt");
    fs::write(
        &kindle_path,
        "Book One (Author One)\n- Your Highlight on Location 10-20 | Added on January 10, 2025 10:00:00 AM\n\nEarly winter highlight alpha.\n==========\n\
         Book Two (Author Two)\n- Your Highlight on Location 30-40 | Added on April 20, 2025 10:00:00 AM\n\nSpring highlight beta.\n==========\n",
    )
    .unwrap();
    let pocket_path = seed_a.join("bookmarks/pocket_export.csv");
    let instapaper_path = seed_a.join("bookmarks/instapaper_export.csv");

    for (kind, name, path) in [
        ("kindle", "my-kindle", kindle_path.as_path()),
        ("pocket", "my-pocket", pocket_path.as_path()),
        ("instapaper", "my-instapaper", instapaper_path.as_path()),
    ] {
        let out = eidx_bin()
            .args([
                "--catalog",
                cat_path.to_str().unwrap(),
                "source",
                "add",
                "--kind",
                kind,
                "--name",
                name,
                path.to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "add {kind} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    let sync1 = eidx_bin()
        .args(["--catalog", cat_path.to_str().unwrap(), "sync"])
        .output()
        .unwrap();
    assert!(sync1.status.success());

    // Date-filtered CLI search (`--source-kind kindle --after ... --before ...`).
    let after_hits = run_json(eidx_bin().args([
        "--catalog",
        cat_path.to_str().unwrap(),
        "--json",
        "search",
        "--source-kind",
        "kindle",
        "--after",
        "2025-03-01",
        "highlight",
    ]));
    let arr = after_hits.as_array().unwrap();
    assert_eq!(
        arr.len(),
        1,
        "only April highlight should match --after 2025-03-01: {after_hits}"
    );
    assert!(arr[0]["snippet"].as_str().unwrap().contains("beta"));

    // Search via `--source-kind instapaper` hits Instapaper bookmark.
    let insta_hits = run_json(eidx_bin().args([
        "--catalog",
        cat_path.to_str().unwrap(),
        "--json",
        "search",
        "--source-kind",
        "instapaper",
        "ARCHITECTURE.md",
    ]));
    assert!(!insta_hits.as_array().unwrap().is_empty());

    // Incremental deletion: remove the January highlight and re-sync -> marked stale and hidden from search.
    fs::write(
        &kindle_path,
        "Book Two (Author Two)\n- Your Highlight on Location 30-40 | Added on April 20, 2025 10:00:00 AM\n\nSpring highlight beta.\n==========\n",
    )
    .unwrap();
    let sync2 = run_json(eidx_bin().args([
        "--catalog",
        cat_path.to_str().unwrap(),
        "--json",
        "sync",
        "--source",
        "my-kindle",
    ]));
    assert_eq!(sync2[0]["marked_stale"], 1, "{sync2}");
    let gone = run_json(eidx_bin().args([
        "--catalog",
        cat_path.to_str().unwrap(),
        "--json",
        "search",
        "Early winter highlight alpha",
    ]));
    assert!(gone.as_array().unwrap().is_empty(), "{gone}");

    // 4. On macOS, default `--kind apple-books` (no explicit root) registers with name `"apple-books"` (not `"Documents"`!).
    #[cfg(target_os = "macos")]
    {
        let fake_home = tmp.path().join("fake_home");
        let books_docs = fake_home.join("Library/Containers/com.apple.iBooksX/Data/Documents");
        fs::create_dir_all(books_docs.join("AEAnnotation")).unwrap();
        fs::copy(
            seed_a.join("reading/apple-books/AEAnnotation/AEAnnotation_seed.sqlite"),
            books_docs.join("AEAnnotation/AEAnnotation_seed.sqlite"),
        )
        .unwrap();
        let added = run_json(eidx_bin().env("HOME", &fake_home).args([
            "--catalog",
            cat_path.to_str().unwrap(),
            "--json",
            "source",
            "add",
            "--kind",
            "apple-books",
        ]));
        assert_eq!(
            added["name"].as_str(),
            Some("apple-books"),
            "default apple-books source name must not collide with Documents: {added}"
        );
    }
}
