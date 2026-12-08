use everyindex::catalog::{Catalog, CatalogError, PeekRequest, SearchQuery};
use everyindex::connector::{ItemMediaKind, ItemStatus, SourceKind};
use everyindex::interpreter::{
    InterpreterError, InterpreterSuite, OcrInterpreter, PdftotextInterpreter,
};
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use tempfile::TempDir;

struct FakeOcrInterpreter {
    by_filename: HashMap<String, String>,
    calls: Arc<AtomicUsize>,
}

impl FakeOcrInterpreter {
    fn new(entries: &[(&str, &str)]) -> (Self, Arc<AtomicUsize>) {
        let calls = Arc::new(AtomicUsize::new(0));
        let by_filename = entries
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect();
        (
            Self {
                by_filename,
                calls: Arc::clone(&calls),
            },
            calls,
        )
    }
}

impl OcrInterpreter for FakeOcrInterpreter {
    fn name(&self) -> &str {
        "fake_ocr"
    }

    fn version(&self) -> &str {
        "test-1"
    }

    fn extract_text(&self, path: &Path) -> Result<String, InterpreterError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let file_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default();
        Ok(self.by_filename.get(file_name).cloned().unwrap_or_default())
    }
}

/// Builds a minimal valid PDF 1.4 document containing a single line of text.
fn make_minimal_pdf(text: &str) -> Vec<u8> {
    let escaped = text
        .replace('\\', "\\\\")
        .replace('(', "\\(")
        .replace(')', "\\)");
    let stream = format!("BT /F1 12 Tf 72 720 Td ({escaped}) Tj ET\n");

    let mut pdf = Vec::new();
    pdf.extend_from_slice(b"%PDF-1.4\n");

    let mut offsets = Vec::new();
    let objects = [
        "1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n".to_string(),
        "2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n".to_string(),
        "3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>\nendobj\n".to_string(),
        format!(
            "4 0 obj\n<< /Length {} >>\nstream\n{}endstream\nendobj\n",
            stream.len(),
            stream
        ),
        "5 0 obj\n<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>\nendobj\n".to_string(),
    ];

    for obj in &objects {
        offsets.push(pdf.len());
        pdf.extend_from_slice(obj.as_bytes());
    }

    let xref_offset = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 {}\n", objects.len() + 1).as_bytes());
    pdf.extend_from_slice(b"0000000000 65535 f \n");
    for offset in offsets {
        pdf.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_offset}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    pdf
}

#[test]
fn registering_local_folder_source_persists_canonical_locator_and_enables_sqlite_vec() {
    let tmp = TempDir::new().unwrap();
    let catalog_path = tmp.path().join("catalog.sqlite");
    let source_dir = tmp.path().join("Screens");
    std::fs::create_dir_all(&source_dir).unwrap();

    let catalog = Catalog::open(&catalog_path).unwrap();

    let vec_version = catalog.sqlite_vec_version().unwrap();
    assert!(
        !vec_version.trim().is_empty(),
        "expected sqlite-vec version to be reported"
    );

    let registered = catalog
        .register_local_source(&source_dir, Some("screens"))
        .unwrap();
    let expected_root = std::fs::canonicalize(&source_dir)
        .unwrap()
        .to_string_lossy()
        .into_owned();
    assert_eq!(registered.name, "screens");
    assert_eq!(registered.kind, SourceKind::LocalFolder);
    assert_eq!(registered.root_locator, expected_root);

    // Re-registering the same folder returns the existing source idempotently.
    let registered_again = catalog
        .register_local_source(&source_dir, Some("screens"))
        .unwrap();
    assert_eq!(registered_again.id, registered.id);

    let sources = catalog.list_sources().unwrap();
    assert_eq!(sources.len(), 1);
    assert_eq!(sources[0].name, "screens");

    // Registering a missing directory fails cleanly.
    let missing = tmp.path().join("does-not-exist");
    assert!(catalog.register_local_source(&missing, None).is_err());
}

#[test]
fn indexing_local_folder_supports_text_pdf_and_ocr_in_place_with_compact_search_matches() {
    let tmp = TempDir::new().unwrap();
    let catalog_dir = tmp.path().join("catalog_store");
    let catalog_path = catalog_dir.join("catalog.sqlite");
    let source_dir = tmp.path().join("Inbox");
    std::fs::create_dir_all(source_dir.join("nested")).unwrap();

    // Long markdown note to verify search snippets stay compact and bounded.
    let filler = "padding context sentence repeated to inflate body size. ".repeat(80);
    let md_path = source_dir.join("notes.md");
    std::fs::write(
        &md_path,
        format!("# Release Plan\n\n{filler}\nCritical canary rollback procedure for aurora cluster.\n{filler}"),
    )
    .unwrap();

    // Real PDF parsed via pdftotext.
    let pdf_path = source_dir.join("nested/receipt.pdf");
    std::fs::write(
        &pdf_path,
        make_minimal_pdf("Quarterly Invoice 9042 Acme Robotics"),
    )
    .unwrap();

    // Image whose text comes through the OcrInterpreter seam.
    let img_path = source_dir.join("screenshot.png");
    std::fs::write(&img_path, b"\x89PNG\r\n\x1a\nfakepngbytes").unwrap();

    let (fake_ocr, ocr_calls) = FakeOcrInterpreter::new(&[(
        "screenshot.png",
        "Deployment Dashboard: ERROR_CODE_7712 failed canary on node-4",
    )]);
    let suite = InterpreterSuite::new(Box::new(fake_ocr), Box::new(PdftotextInterpreter::new()));

    let mut catalog = Catalog::open(&catalog_path).unwrap();
    catalog
        .register_local_source(&source_dir, Some("inbox"))
        .unwrap();

    let report = catalog.sync_source("inbox", &suite).unwrap();
    assert_eq!(report.indexed, 3);
    assert_eq!(report.updated, 0);
    assert_eq!(report.skipped, 0);
    assert_eq!(report.marked_stale, 0);
    assert!(report.errors.is_empty());
    assert_eq!(ocr_calls.load(Ordering::SeqCst), 1);

    // Verify ADR 0002: catalog directory contains only sqlite files, never copied source files.
    let catalog_entries: Vec<String> = std::fs::read_dir(&catalog_dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert!(
        catalog_entries
            .iter()
            .all(|name| name.starts_with("catalog.sqlite")),
        "catalog dir should contain only sqlite files, found: {catalog_entries:?}"
    );

    // Search text/markdown item: compact bounded snippet, never full body.
    let md_matches = catalog
        .search(&SearchQuery::new("aurora rollback"))
        .unwrap();
    assert_eq!(md_matches.len(), 1);
    let m = &md_matches[0];
    assert_eq!(m.source_name, "inbox");
    assert_eq!(m.media_kind, ItemMediaKind::Text);
    assert_eq!(
        m.locator,
        std::fs::canonicalize(&md_path)
            .unwrap()
            .to_string_lossy()
            .as_ref()
    );
    assert!(m.score > 0.0);
    assert!(
        m.snippet.chars().count() <= 180,
        "snippet must be compact, got {} chars: {}",
        m.snippet.chars().count(),
        m.snippet
    );
    assert!(m.snippet.to_lowercase().contains("aurora"));

    // Search PDF item.
    let pdf_matches = catalog.search(&SearchQuery::new("Invoice 9042")).unwrap();
    assert_eq!(pdf_matches.len(), 1);
    assert_eq!(pdf_matches[0].media_kind, ItemMediaKind::Pdf);
    assert_eq!(pdf_matches[0].relative_path, "nested/receipt.pdf");
    assert!(pdf_matches[0].snippet.contains("9042"));

    // Search OCR image item (including punctuation/underscore token).
    let ocr_matches = catalog
        .search(&SearchQuery::new("ERROR_CODE_7712 canary"))
        .unwrap();
    assert_eq!(ocr_matches.len(), 1);
    assert_eq!(ocr_matches[0].media_kind, ItemMediaKind::Image);
    assert_eq!(ocr_matches[0].interpretation_kind, "ocr");
    assert!(ocr_matches[0].snippet.contains("ERROR_CODE_7712"));
}

#[test]
fn incremental_sync_skips_unchanged_reindexes_modified_and_marks_removed_or_moved_items_stale() {
    let tmp = TempDir::new().unwrap();
    let catalog_path = tmp.path().join("catalog.sqlite");
    let source_dir = tmp.path().join("Docs");
    std::fs::create_dir_all(&source_dir).unwrap();

    let note_path = source_dir.join("plan.md");
    let doomed_path = source_dir.join("obsolete.txt");
    let img_path = source_dir.join("screen_a.png");

    std::fs::write(&note_path, "Original roadmap containing alpha_token").unwrap();
    std::fs::write(&doomed_path, "Legacy memo with vanished_keyword").unwrap();
    std::fs::write(&img_path, b"\x89PNG\r\n\x1a\nimg1").unwrap();

    let (fake_ocr, ocr_calls) = FakeOcrInterpreter::new(&[
        ("screen_a.png", "Receipt number OCR_9911"),
        ("screen_b.png", "Receipt number OCR_9911"),
    ]);
    let suite = InterpreterSuite::new(Box::new(fake_ocr), Box::new(PdftotextInterpreter::new()));

    let mut catalog = Catalog::open(&catalog_path).unwrap();
    catalog
        .register_local_source(&source_dir, Some("docs"))
        .unwrap();

    let first = catalog.sync_source("docs", &suite).unwrap();
    assert_eq!(first.indexed, 3);
    assert_eq!(ocr_calls.load(Ordering::SeqCst), 1);

    // Re-running sync with no changes skips everything and avoids redundant OCR calls.
    let second = catalog.sync_source("docs", &suite).unwrap();
    assert_eq!(second.indexed, 0);
    assert_eq!(second.updated, 0);
    assert_eq!(second.skipped, 3);
    assert_eq!(second.marked_stale, 0);
    assert_eq!(ocr_calls.load(Ordering::SeqCst), 1);

    // Modify plan.md, delete obsolete.txt, move screen_a.png -> screen_b.png.
    std::fs::write(&note_path, "Revised roadmap containing beta_token instead").unwrap();
    std::fs::remove_file(&doomed_path).unwrap();
    let moved_img_path = source_dir.join("screen_b.png");
    std::fs::rename(&img_path, &moved_img_path).unwrap();

    let third = catalog.sync_source("docs", &suite).unwrap();
    assert_eq!(
        third.indexed, 1,
        "moved image should be indexed at new locator"
    );
    assert_eq!(third.updated, 1, "modified markdown should be re-indexed");
    assert_eq!(third.skipped, 0);
    assert_eq!(
        third.marked_stale, 2,
        "deleted file and old moved locator should be marked stale"
    );
    assert_eq!(ocr_calls.load(Ordering::SeqCst), 2);

    // Old content and stale locators must not pollute live search.
    assert!(
        catalog
            .search(&SearchQuery::new("alpha_token"))
            .unwrap()
            .is_empty()
    );
    assert!(
        catalog
            .search(&SearchQuery::new("vanished_keyword"))
            .unwrap()
            .is_empty()
    );

    let beta_matches = catalog.search(&SearchQuery::new("beta_token")).unwrap();
    assert_eq!(beta_matches.len(), 1);
    assert_eq!(beta_matches[0].relative_path, "plan.md");

    let ocr_matches = catalog.search(&SearchQuery::new("OCR_9911")).unwrap();
    assert_eq!(ocr_matches.len(), 1);
    assert_eq!(ocr_matches[0].relative_path, "screen_b.png");

    // Re-syncing again does not double-count already-stale items.
    let fourth = catalog.sync_source("docs", &suite).unwrap();
    assert_eq!(fourth.skipped, 2);
    assert_eq!(fourth.marked_stale, 0);
}

#[test]
fn search_can_filter_matches_to_a_specific_source() {
    let tmp = TempDir::new().unwrap();
    let catalog_path = tmp.path().join("catalog.sqlite");
    let screens_dir = tmp.path().join("Screens");
    let downloads_dir = tmp.path().join("Downloads");
    std::fs::create_dir_all(&screens_dir).unwrap();
    std::fs::create_dir_all(&downloads_dir).unwrap();

    std::fs::write(
        screens_dir.join("a.txt"),
        "Shared keyword zeppelin in screens",
    )
    .unwrap();
    std::fs::write(
        downloads_dir.join("b.txt"),
        "Shared keyword zeppelin in downloads",
    )
    .unwrap();

    let (fake_ocr, _) = FakeOcrInterpreter::new(&[]);
    let suite = InterpreterSuite::new(Box::new(fake_ocr), Box::new(PdftotextInterpreter::new()));

    let mut catalog = Catalog::open(&catalog_path).unwrap();
    catalog
        .register_local_source(&screens_dir, Some("screens"))
        .unwrap();
    catalog
        .register_local_source(&downloads_dir, Some("downloads"))
        .unwrap();
    catalog.sync_all_sources(&suite).unwrap();

    let all = catalog.search(&SearchQuery::new("zeppelin")).unwrap();
    assert_eq!(all.len(), 2);

    let filtered = catalog
        .search(&SearchQuery::new("zeppelin").with_source("downloads"))
        .unwrap();
    assert_eq!(filtered.len(), 1);
    assert_eq!(filtered[0].source_name, "downloads");
    assert_eq!(filtered[0].relative_path, "b.txt");
}

#[test]
fn peek_returns_bounded_text_and_ocr_excerpts_with_metadata_and_pagination() {
    let tmp = TempDir::new().unwrap();
    let catalog_path = tmp.path().join("catalog.sqlite");
    let source_dir = tmp.path().join("Notes");
    std::fs::create_dir_all(&source_dir).unwrap();

    let body = format!(
        "HEADER_START {} MIDDLE_MARKER {} FOOTER_END",
        "A".repeat(220),
        "B".repeat(220)
    );
    let doc_path = source_dir.join("long_doc.txt");
    let img_path = source_dir.join("ui.png");
    std::fs::write(&doc_path, &body).unwrap();
    std::fs::write(&img_path, b"\x89PNG\r\n\x1a\nui").unwrap();

    let (fake_ocr, _) = FakeOcrInterpreter::new(&[("ui.png", "Settings > Privacy > Local Only")]);
    let suite = InterpreterSuite::new(Box::new(fake_ocr), Box::new(PdftotextInterpreter::new()));

    let mut catalog = Catalog::open(&catalog_path).unwrap();
    catalog
        .register_local_source(&source_dir, Some("notes"))
        .unwrap();
    catalog.sync_source("notes", &suite).unwrap();

    // First stage: search -> compact Match locator.
    let matches = catalog.search(&SearchQuery::new("MIDDLE_MARKER")).unwrap();
    assert_eq!(matches.len(), 1);
    let locator = &matches[0].locator;

    // Second stage: peek with strict max_chars bound.
    let page1 = catalog
        .peek(&PeekRequest::new(locator).with_max_chars(120))
        .unwrap();
    assert_eq!(page1.locator, *locator);
    assert_eq!(page1.source_name, "notes");
    assert_eq!(page1.media_kind, ItemMediaKind::Text);
    assert_eq!(page1.status, ItemStatus::Active);
    assert_eq!(page1.size_bytes, body.len() as u64);
    assert_eq!(page1.excerpts.len(), 1);
    assert_eq!(page1.excerpts[0].kind, "text");
    assert_eq!(page1.excerpts[0].interpreter_name, "plain_text");
    assert_eq!(page1.excerpts[0].text.chars().count(), 120);
    assert!(page1.excerpts[0].truncated);
    assert_eq!(page1.excerpts[0].total_chars, body.chars().count());
    assert!(page1.excerpts[0].text.starts_with("HEADER_START"));

    // Offset pagination retrieves the next bounded slice cleanly.
    let page2 = catalog
        .peek(
            &PeekRequest::new(locator)
                .with_offset(120)
                .with_max_chars(150),
        )
        .unwrap();
    assert_eq!(page2.excerpts[0].text.chars().count(), 150);
    assert!(page2.excerpts[0].text.contains("MIDDLE_MARKER"));

    // Peek on OCR image returns OCR excerpt and metadata.
    let ocr_matches = catalog.search(&SearchQuery::new("Privacy")).unwrap();
    assert_eq!(ocr_matches.len(), 1);
    let ocr_peek = catalog
        .peek(&PeekRequest::new(&ocr_matches[0].locator))
        .unwrap();
    assert_eq!(ocr_peek.media_kind, ItemMediaKind::Image);
    assert_eq!(ocr_peek.excerpts.len(), 1);
    assert_eq!(ocr_peek.excerpts[0].kind, "ocr");
    assert_eq!(ocr_peek.excerpts[0].text, "Settings > Privacy > Local Only");
    assert!(!ocr_peek.excerpts[0].truncated);

    // Peek on a removed (stale) item reports stale status explicitly.
    std::fs::remove_file(&img_path).unwrap();
    catalog.sync_source("notes", &suite).unwrap();
    let stale_peek = catalog
        .peek(&PeekRequest::new(&ocr_matches[0].locator))
        .unwrap();
    assert_eq!(stale_peek.status, ItemStatus::Stale);

    // Peek on an unknown locator returns ItemNotFound.
    let err = catalog
        .peek(&PeekRequest::new("/nonexistent/item.txt"))
        .unwrap_err();
    assert!(matches!(err, CatalogError::ItemNotFound(_)));
}

struct VersionedOcr {
    version: String,
    text: String,
    calls: Arc<AtomicUsize>,
}

impl OcrInterpreter for VersionedOcr {
    fn name(&self) -> &str {
        "versioned_ocr"
    }

    fn version(&self) -> &str {
        &self.version
    }

    fn extract_text(&self, _path: &Path) -> Result<String, InterpreterError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(self.text.clone())
    }
}

struct VersionedPdf {
    version: String,
    text: String,
    calls: Arc<AtomicUsize>,
}

impl everyindex::interpreter::PdfInterpreter for VersionedPdf {
    fn name(&self) -> &str {
        "versioned_pdf"
    }

    fn version(&self) -> &str {
        &self.version
    }

    fn extract_text(&self, _path: &Path) -> Result<String, InterpreterError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(self.text.clone())
    }
}

#[test]
fn upgraded_ocr_or_pdf_interpreter_selectively_backfills_only_that_interpreter() {
    let tmp = TempDir::new().unwrap();
    let catalog_path = tmp.path().join("catalog.sqlite");
    let source_dir = tmp.path().join("Docs");
    std::fs::create_dir_all(&source_dir).unwrap();

    std::fs::write(source_dir.join("note.md"), "Unchanged plain text note").unwrap();
    std::fs::write(
        source_dir.join("doc.pdf"),
        make_minimal_pdf("Initial PDF bytes"),
    )
    .unwrap();
    std::fs::write(source_dir.join("snap.png"), b"\x89PNG\r\n\x1a\nfakeimg").unwrap();

    let ocr_v1_calls = Arc::new(AtomicUsize::new(0));
    let pdf_v1_calls = Arc::new(AtomicUsize::new(0));
    let suite_v1 = InterpreterSuite::new(
        Box::new(VersionedOcr {
            version: "1".to_string(),
            text: "OCR_TOKEN_V1".to_string(),
            calls: Arc::clone(&ocr_v1_calls),
        }),
        Box::new(VersionedPdf {
            version: "1".to_string(),
            text: "PDF_TOKEN_V1".to_string(),
            calls: Arc::clone(&pdf_v1_calls),
        }),
    );

    let mut catalog = Catalog::open(&catalog_path).unwrap();
    catalog
        .register_local_source(&source_dir, Some("docs"))
        .unwrap();
    let r1 = catalog.sync_source("docs", &suite_v1).unwrap();
    assert_eq!(r1.indexed, 3);
    assert_eq!(ocr_v1_calls.load(Ordering::SeqCst), 1);
    assert_eq!(pdf_v1_calls.load(Ordering::SeqCst), 1);

    // Upgrade ONLY OCR to v2 (PDF remains v1). Unchanged PDF must NOT re-run!
    let ocr_v2_calls = Arc::new(AtomicUsize::new(0));
    let pdf_v1_again_calls = Arc::new(AtomicUsize::new(0));
    let suite_ocr_v2 = InterpreterSuite::new(
        Box::new(VersionedOcr {
            version: "2".to_string(),
            text: "OCR_TOKEN_V2".to_string(),
            calls: Arc::clone(&ocr_v2_calls),
        }),
        Box::new(VersionedPdf {
            version: "1".to_string(),
            text: "PDF_TOKEN_V1".to_string(),
            calls: Arc::clone(&pdf_v1_again_calls),
        }),
    );

    let r2 = catalog.sync_source("docs", &suite_ocr_v2).unwrap();
    assert_eq!(
        r2.updated, 1,
        "only PNG should update when OCR upgrades: {r2:?}"
    );
    assert_eq!(r2.skipped, 2);
    assert_eq!(ocr_v2_calls.load(Ordering::SeqCst), 1);
    assert_eq!(pdf_v1_again_calls.load(Ordering::SeqCst), 0);
    assert!(
        catalog
            .search(&SearchQuery::new("OCR_TOKEN_V1"))
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        catalog
            .search(&SearchQuery::new("OCR_TOKEN_V2"))
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        catalog
            .search(&SearchQuery::new("PDF_TOKEN_V1"))
            .unwrap()
            .len(),
        1
    );

    // Upgrade ONLY PDF to v2 (OCR remains v2). Unchanged PNG must NOT re-run!
    let ocr_v2_again_calls = Arc::new(AtomicUsize::new(0));
    let pdf_v2_calls = Arc::new(AtomicUsize::new(0));
    let suite_pdf_v2 = InterpreterSuite::new(
        Box::new(VersionedOcr {
            version: "2".to_string(),
            text: "OCR_TOKEN_V2".to_string(),
            calls: Arc::clone(&ocr_v2_again_calls),
        }),
        Box::new(VersionedPdf {
            version: "2".to_string(),
            text: "PDF_TOKEN_V2".to_string(),
            calls: Arc::clone(&pdf_v2_calls),
        }),
    );

    let r3 = catalog.sync_source("docs", &suite_pdf_v2).unwrap();
    assert_eq!(
        r3.updated, 1,
        "only PDF should update when PDF upgrades: {r3:?}"
    );
    assert_eq!(r3.skipped, 2);
    assert_eq!(pdf_v2_calls.load(Ordering::SeqCst), 1);
    assert_eq!(ocr_v2_again_calls.load(Ordering::SeqCst), 0);
    assert!(
        catalog
            .search(&SearchQuery::new("PDF_TOKEN_V1"))
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        catalog
            .search(&SearchQuery::new("PDF_TOKEN_V2"))
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        catalog
            .search(&SearchQuery::new("OCR_TOKEN_V2"))
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn exact_duplicate_files_are_pushed_after_distinct_search_results() {
    let dir = TempDir::new().unwrap();
    let src_dir = dir.path().join("notes");
    std::fs::create_dir_all(src_dir.join("copies")).unwrap();

    // Two exact byte-identical copies with dense query-term matches so they rank #1 and #2 before dedup.
    let repeated = "lantern festival lantern festival lantern festival Kyoto";
    std::fs::write(src_dir.join("copy_a.txt"), repeated).unwrap();
    std::fs::write(src_dir.join("copies/copy_b.txt"), repeated).unwrap();
    // A distinct file with a single mention (ranks below both exact copies in raw BM25).
    std::fs::write(
        src_dir.join("distinct.txt"),
        "Travel journal notes mentioning lantern once alongside many unrelated filler words about trains, tea, and temples.",
    )
    .unwrap();

    let catalog_path = dir.path().join("catalog.sqlite");
    let mut catalog = Catalog::open(&catalog_path).unwrap();
    catalog
        .register_local_source(&src_dir, Some("notes"))
        .unwrap();
    let (ocr, _) = FakeOcrInterpreter::new(&[]);
    let suite = InterpreterSuite::new(Box::new(ocr), Box::new(PdftotextInterpreter));
    let report = catalog.sync_source("notes", &suite).unwrap();
    assert_eq!(report.indexed, 3);

    // With limit=2, both distinct files appear before the exact duplicate copy.
    let top2 = catalog
        .search(&SearchQuery::new("lantern").with_limit(2))
        .unwrap();
    assert_eq!(top2.len(), 2);
    assert!(
        top2.iter().any(|m| m.relative_path == "distinct.txt"),
        "distinct file should surface in top 2 ahead of exact copy: {top2:?}"
    );
    let copy_count_in_top2 = top2
        .iter()
        .filter(|m| m.relative_path.contains("copy_"))
        .count();
    assert_eq!(copy_count_in_top2, 1);

    // With limit=10, nothing is hidden — the exact copy still appears at the end.
    let all = catalog
        .search(&SearchQuery::new("lantern").with_limit(10))
        .unwrap();
    assert_eq!(all.len(), 3);
    assert_eq!(all[1].relative_path, "distinct.txt");
    assert!(all[2].relative_path.contains("copy_"));
}
