use everyindex::catalog::{Catalog, PeekRequest, SearchQuery};
use everyindex::interpreter::{InterpreterError, InterpreterSuite, TextEmbeddingInterpreter};
use rusqlite::Connection;
use std::fs;
use std::sync::{Arc, Mutex};
use tempfile::TempDir;

#[test]
fn markdown_adds_a_searchable_projection_and_keeps_the_original_excerpt() {
    let tmp = TempDir::new().unwrap();
    let vault = tmp.path().join("vault");
    fs::create_dir_all(vault.join(".obsidian")).unwrap();
    fs::write(vault.join(".obsidian/plugin.md"), "# HiddenPlugin").unwrap();
    let body = "---\ntitle: Beacon\nalias: Skybridge\ntags: [#lighthouse]\n---\n## Harbors\nBodyOnly #tax-2025 [[Mainland#Dock|Ferry]]";
    fs::write(vault.join("journal.Md"), body).unwrap();
    fs::write(vault.join("ordinary.txt"), "# OrdinaryText").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(vault.join("ordinary.txt"), vault.join("shortcut.md")).unwrap();
    let mut catalog = Catalog::open(tmp.path().join("catalog.sqlite")).unwrap();
    catalog
        .register_local_source(&vault, Some("vault"))
        .unwrap();
    let report = catalog
        .sync_source("vault", &InterpreterSuite::native())
        .unwrap();
    assert!(report.errors.is_empty(), "{report:?}");
    assert_eq!(report.indexed, 2);
    for query in [
        "Beacon",
        "Skybridge",
        "#lighthouse",
        "Harbors",
        "#tax-2025",
        "Mainland",
        "Ferry",
    ] {
        let hits = catalog.search(&SearchQuery::new(query)).unwrap();
        assert_eq!(hits.len(), 1, "{query}");
        assert_eq!(hits[0].relative_path, "journal.Md");
        assert_eq!(hits[0].interpretation_kind, "markdown", "{query}");
    }
    let hit = &catalog.search(&SearchQuery::new("BodyOnly")).unwrap()[0];
    let excerpts = catalog
        .peek(&PeekRequest::new(&hit.locator))
        .unwrap()
        .excerpts;
    assert_eq!(excerpts.len(), 2);
    assert_eq!(excerpts[0].text, body);
    assert_eq!(excerpts[1].kind, "markdown");
    assert!(!excerpts[1].text.contains("BodyOnly"));
    let plain = &catalog.search(&SearchQuery::new("OrdinaryText")).unwrap()[0];
    assert_eq!(plain.interpretation_kind, "text");
    assert_eq!(
        catalog
            .peek(&PeekRequest::new(&plain.locator))
            .unwrap()
            .excerpts
            .len(),
        1
    );
}

#[derive(Clone, Default)]
struct Embeddings(Arc<Mutex<Vec<Vec<String>>>>);

impl TextEmbeddingInterpreter for Embeddings {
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
        // Only the projected alias shares the query's direction.
        let mut v = vec![0.; self.dimension()];
        v[usize::from(text.contains("= Skybridge") || text == "viaduct")] = 1.;
        Ok(v)
    }
}

#[test]
fn unchanged_notes_upgrade_once_and_only_changed_output_invalidates_vectors() {
    let tmp = TempDir::new().unwrap();
    let vault = tmp.path().join("vault");
    fs::create_dir(&vault).unwrap();
    let path = tmp.path().join("catalog.sqlite");
    let note = vault.join("entry.MARKDOWN");
    fs::write(
        &note,
        "---\naliases: Skybridge\ntag: lantern\n---\nBodyOnly",
    )
    .unwrap();
    fs::write(
        vault.join("bad.md"),
        "---\ntags: [broken\n---\nFallbackText #unclosed",
    )
    .unwrap();
    let embedder = Embeddings::default();
    let suite = InterpreterSuite::native().with_text_embedding(Box::new(embedder.clone()));
    let mut cat = Catalog::open(&path).unwrap();
    cat.register_local_source(&vault, Some("vault")).unwrap();
    let sync = |cat: &mut Catalog| {
        let report = cat.sync_source("vault", &suite).unwrap();
        assert!(report.errors.is_empty(), "{report:?}");
        report
    };
    assert_eq!(sync(&mut cat).indexed, 2);
    assert_eq!(
        cat.stats().unwrap().schema_version,
        everyindex::catalog::CURRENT_SCHEMA_VERSION
    );
    let fallback = &cat.search(&SearchQuery::new("FallbackText")).unwrap()[0];
    assert_eq!(
        cat.peek(&PeekRequest::new(&fallback.locator))
            .unwrap()
            .excerpts
            .len(),
        1
    );

    // Recreate pre-stage v6 Items with the original text, fingerprints and completed embeddings.
    let db = Connection::open(&path).unwrap();
    db.execute_batch("DELETE FROM interpretations_fts WHERE rowid IN (SELECT id FROM interpretations WHERE kind='markdown');
        DELETE FROM interpretations WHERE kind='markdown';
        DELETE FROM interpreter_runs WHERE stage='markdown';").unwrap();
    embedder.0.lock().unwrap().clear();
    assert_eq!(sync(&mut cat).updated, 1);
    let batches = || embedder.0.lock().unwrap().clone();
    assert_eq!(batches().len(), 1);
    assert!(batches()[0][0].contains("= Skybridge"));
    assert_eq!(batches()[0][1].matches("BodyOnly").count(), 1);
    cat.set_text_interpreter(Some(Box::new(embedder.clone())));
    let hits = cat.search(&SearchQuery::new("viaduct")).unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].relative_path, "entry.MARKDOWN");
    assert!(hits[0].snippet.contains("Skybridge"));
    assert_eq!(sync(&mut cat).skipped, 2);
    assert_eq!(batches().len(), 1);

    // A version change with identical output updates the ledger, never the vectors.
    db.execute(
        "UPDATE interpreter_runs SET interpreter_version='old' WHERE stage='markdown'",
        [],
    )
    .unwrap();
    assert_eq!(sync(&mut cat).skipped, 2);
    let current: i64 = db.query_row(
        "SELECT count(*) FROM interpreter_runs WHERE stage='markdown' AND interpreter_version!='old'",
        [],
        |r| r.get(0),
    ).unwrap();
    assert_eq!(current, 2);
    assert_eq!(batches().len(), 1);

    fs::write(&note, "BodyOnly").unwrap();
    assert_eq!(sync(&mut cat).updated, 1);
    assert_eq!(batches().len(), 2);
    assert_eq!(batches()[1][1], "BodyOnly");
    assert!(cat.search(&SearchQuery::new("viaduct")).unwrap().is_empty());
    cat.set_text_interpreter(None);
    for term in ["lantern", "Skybridge"] {
        assert!(
            cat.search(&SearchQuery::new(term)).unwrap().is_empty(),
            "{term}"
        );
    }
    let hit = &cat.search(&SearchQuery::new("BodyOnly")).unwrap()[0];
    assert_eq!(
        cat.peek(&PeekRequest::new(&hit.locator))
            .unwrap()
            .excerpts
            .len(),
        1
    );
    assert_eq!(sync(&mut cat).skipped, 2);
    assert_eq!(batches().len(), 2);
}

#[test]
fn matching_both_body_and_heading_does_not_crowd_plain_text_out_of_fts() {
    let tmp = TempDir::new().unwrap();
    let vault = tmp.path().join("vault");
    fs::create_dir(&vault).unwrap();
    for n in 0..80 {
        fs::write(
            vault.join(format!("note{n}.md")),
            format!("# Seaglass\nEntry {n}"),
        )
        .unwrap();
    }
    fs::write(
        vault.join("plain.txt"),
        format!("{} Seaglass", "ordinary ".repeat(50)),
    )
    .unwrap();
    let mut cat = Catalog::open(tmp.path().join("catalog.sqlite")).unwrap();
    cat.register_local_source(&vault, Some("vault")).unwrap();
    assert_eq!(
        cat.sync_source("vault", &InterpreterSuite::native())
            .unwrap()
            .indexed,
        81
    );
    let hits = cat
        .search(&SearchQuery::new("Seaglass").with_limit(81))
        .unwrap();
    assert_eq!(hits.len(), 81);
    assert!(hits.iter().any(|m| m.relative_path == "plain.txt"));
}

#[test]
fn icloud_markdown_eviction_drops_metadata_and_never_interprets_the_stub() {
    let tmp = TempDir::new().unwrap();
    let vault = tmp.path().join("vault");
    fs::create_dir_all(vault.join(".obsidian")).unwrap();
    fs::write(vault.join(".obsidian/config.md"), "# Hidden").unwrap();
    let note = vault.join("journal.md");
    fs::write(&note, "# Resident\nBody").unwrap();
    let mut cat = Catalog::open(tmp.path().join("catalog.sqlite")).unwrap();
    cat.register_icloud_source(&vault, Some("vault")).unwrap();
    let embedder = Embeddings::default();
    let suite = InterpreterSuite::native().with_text_embedding(Box::new(embedder.clone()));
    assert_eq!(cat.sync_source("vault", &suite).unwrap().indexed, 1);
    let hit = &cat.search(&SearchQuery::new("Resident")).unwrap()[0];
    assert_eq!(hit.interpretation_kind, "markdown");
    fs::remove_file(&note).unwrap();
    fs::write(vault.join(".journal.md.icloud"), "# InvisibleStub").unwrap();
    for _ in 0..2 {
        let report = cat.sync_source("vault", &suite).unwrap();
        assert!(report.errors.is_empty(), "{report:?}");
        assert!(
            cat.search(&SearchQuery::new("Resident"))
                .unwrap()
                .is_empty()
        );
        assert!(
            cat.search(&SearchQuery::new("InvisibleStub"))
                .unwrap()
                .is_empty()
        );
        let excerpts = cat.peek(&PeekRequest::new(&hit.locator)).unwrap().excerpts;
        assert_eq!(excerpts.len(), 1);
        assert_eq!(excerpts[0].kind, "locator_summary");
        assert_eq!(cat.text_chunk_count().unwrap(), 0);
        assert_eq!(embedder.0.lock().unwrap().len(), 1);
    }
}

#[test]
fn stale_projection_is_removed_before_the_embedder_is_reenabled() {
    let tmp = TempDir::new().unwrap();
    let vault = tmp.path().join("vault");
    fs::create_dir(&vault).unwrap();
    fs::write(vault.join("empty.md"), "Just prose").unwrap();
    let path = tmp.path().join("catalog.sqlite");
    let mut cat = Catalog::open(&path).unwrap();
    cat.register_local_source(&vault, Some("vault")).unwrap();
    let embedder = Embeddings::default();
    let suite = InterpreterSuite::native().with_text_embedding(Box::new(embedder.clone()));
    cat.sync_source("vault", &suite).unwrap();
    assert!(cat.text_chunk_count().unwrap() > 0);

    // Simulate an older extractor that erroneously projected an alias.
    Connection::open(&path).unwrap().execute_batch(
        "INSERT INTO interpretations (item_id,interpreter_name,interpreter_version,kind,content,created_at_ms)
            SELECT id,'markdown','old','markdown','= Spurious',0 FROM items;
         INSERT INTO interpretations_fts (rowid,content,relative_path)
            SELECT id,content,'empty.md' FROM interpretations WHERE kind='markdown';
         UPDATE interpreter_runs SET interpreter_version='old' WHERE stage='markdown';",
    ).unwrap();
    assert_eq!(cat.search(&SearchQuery::new("Spurious")).unwrap().len(), 1);
    let report = cat
        .sync_source("vault", &InterpreterSuite::native())
        .unwrap();
    assert_eq!(report.updated, 1);
    assert!(
        cat.search(&SearchQuery::new("Spurious"))
            .unwrap()
            .is_empty()
    );
    assert_eq!(cat.text_chunk_count().unwrap(), 0);
    assert_eq!(
        cat.backfill_text_embeddings(None, &suite).unwrap()[0].embedded_items,
        1
    );
    assert_eq!(cat.sync_source("vault", &suite).unwrap().skipped, 1);
    assert_eq!(embedder.0.lock().unwrap().len(), 2);
}
