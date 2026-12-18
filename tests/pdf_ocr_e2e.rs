use everyindex::catalog::{Catalog, PeekRequest, SearchQuery};
use everyindex::connector::{ItemMediaKind, SourceKind};
use everyindex::interpreter::{
    InterpreterError, InterpreterSuite, OcrInterpreter, PdfInterpreter, PdfPageRenderer,
    TEXT_EMBEDDING_DIM, TextEmbeddingInterpreter,
};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

struct MapPdfInterpreter {
    version: String,
    texts: HashMap<String, Result<String, String>>,
    calls: Arc<AtomicUsize>,
}

impl MapPdfInterpreter {
    fn new(
        version: &str,
        texts: HashMap<String, Result<String, String>>,
    ) -> (Self, Arc<AtomicUsize>) {
        let calls = Arc::new(AtomicUsize::new(0));
        (
            Self {
                version: version.to_string(),
                texts,
                calls: Arc::clone(&calls),
            },
            calls,
        )
    }
}

impl PdfInterpreter for MapPdfInterpreter {
    fn name(&self) -> &str {
        "map_pdf"
    }

    fn version(&self) -> &str {
        &self.version
    }

    fn extract_text(&self, path: &Path) -> Result<String, InterpreterError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let name = path.file_name().unwrap().to_string_lossy().to_string();
        match self.texts.get(&name) {
            Some(Ok(text)) => Ok(text.clone()),
            Some(Err(msg)) => Err(InterpreterError::PdfExtraction {
                path: path.display().to_string(),
                message: msg.clone(),
            }),
            None => Ok(String::new()),
        }
    }
}

type RenderCounts = Arc<std::sync::Mutex<HashMap<String, usize>>>;

struct MapPageRenderer {
    available: Arc<AtomicBool>,
    pages_by_file: HashMap<String, Result<Vec<String>, String>>,
    calls_by_file: RenderCounts,
}

impl MapPageRenderer {
    fn new(
        available: bool,
        pages_by_file: HashMap<String, Result<Vec<String>, String>>,
    ) -> (Self, Arc<AtomicBool>, RenderCounts) {
        let avail = Arc::new(AtomicBool::new(available));
        let calls = Arc::new(std::sync::Mutex::new(HashMap::new()));
        (
            Self {
                available: Arc::clone(&avail),
                pages_by_file,
                calls_by_file: Arc::clone(&calls),
            },
            avail,
            calls,
        )
    }
}

impl PdfPageRenderer for MapPageRenderer {
    fn available(&self) -> bool {
        self.available.load(Ordering::SeqCst)
    }

    fn render_pages(
        &self,
        pdf_path: &Path,
        out_dir: &Path,
        max_pages: usize,
    ) -> Result<Vec<PathBuf>, InterpreterError> {
        let name = pdf_path.file_name().unwrap().to_string_lossy().to_string();
        *self
            .calls_by_file
            .lock()
            .unwrap()
            .entry(name.clone())
            .or_insert(0) += 1;
        match self.pages_by_file.get(&name) {
            Some(Ok(pages)) => {
                let mut paths = Vec::new();
                for (idx, content) in pages.iter().take(max_pages).enumerate() {
                    let p = out_dir.join(format!("page-{}.png", idx + 1));
                    fs::write(&p, content)?;
                    paths.push(p);
                }
                Ok(paths)
            }
            Some(Err(msg)) => Err(InterpreterError::OcrFailed {
                path: pdf_path.display().to_string(),
                message: msg.clone(),
            }),
            None => Ok(Vec::new()),
        }
    }
}

struct FileReadingOcr {
    available: Arc<AtomicBool>,
    version: String,
    calls: Arc<AtomicUsize>,
}

impl FileReadingOcr {
    fn new(available: bool, version: &str) -> (Self, Arc<AtomicBool>, Arc<AtomicUsize>) {
        let avail = Arc::new(AtomicBool::new(available));
        let calls = Arc::new(AtomicUsize::new(0));
        (
            Self {
                available: Arc::clone(&avail),
                version: version.to_string(),
                calls: Arc::clone(&calls),
            },
            avail,
            calls,
        )
    }
}

impl OcrInterpreter for FileReadingOcr {
    fn available(&self) -> bool {
        self.available.load(Ordering::SeqCst)
    }

    fn name(&self) -> &str {
        "stub_vision_ocr"
    }

    fn version(&self) -> &str {
        &self.version
    }

    fn extract_text(&self, path: &Path) -> Result<String, InterpreterError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(fs::read_to_string(path)?)
    }
}

#[test]
fn scanned_pdf_ocr_fallback_indexes_empty_text_pdfs_and_skips_native_text_pdfs() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("docs");
    fs::create_dir_all(&src).unwrap();
    fs::write(src.join("digital.pdf"), b"%PDF-1.4 digital").unwrap();
    fs::write(src.join("scan.pdf"), b"%PDF-1.4 scan").unwrap();
    fs::write(src.join("blank.pdf"), b"%PDF-1.4 blank").unwrap();

    let (pdf, _pdf_calls) = MapPdfInterpreter::new(
        "v1",
        HashMap::from([
            (
                "digital.pdf".into(),
                Ok("Quarterly financial report".into()),
            ),
            ("scan.pdf".into(), Ok("  \r\n\x0c  ".into())),
            ("blank.pdf".into(), Ok(String::new())),
        ]),
    );
    let (renderer, _r_avail, render_calls) = MapPageRenderer::new(
        true,
        HashMap::from([
            (
                "scan.pdf".into(),
                Ok(vec![
                    "ACME HARDWARE RECEIPT 9914".into(),
                    "   ".into(),
                    "Paid in full $84.50".into(),
                ]),
            ),
            ("blank.pdf".into(), Ok(vec!["   ".into()])),
        ]),
    );
    let (ocr, _o_avail, ocr_calls) = FileReadingOcr::new(true, "ocr-v1");
    let suite = InterpreterSuite::new(Box::new(ocr), Box::new(pdf))
        .with_pdf_page_renderer(Box::new(renderer));

    let mut catalog = Catalog::open(dir.path().join("catalog.sqlite")).unwrap();
    catalog
        .register_source(
            SourceKind::LocalFolder,
            &src.to_string_lossy(),
            Some("docs"),
        )
        .unwrap();

    let r1 = catalog.sync_source("docs", &suite).unwrap();
    assert_eq!(r1.indexed, 3);
    assert_eq!(r1.errors.len(), 0);

    // Digital PDF never triggered page rendering.
    {
        let calls = render_calls.lock().unwrap();
        assert_eq!(calls.get("digital.pdf").copied().unwrap_or(0), 0);
        assert_eq!(calls.get("scan.pdf").copied().unwrap_or(0), 1);
        assert_eq!(calls.get("blank.pdf").copied().unwrap_or(0), 1);
    }
    assert_eq!(ocr_calls.load(Ordering::SeqCst), 4); // 3 pages for scan + 1 for blank

    // Scanned PDF is searchable by OCR text under `--kind pdf`.
    let mut query = SearchQuery::new("ACME HARDWARE 9914");
    query.media_filter.kinds = vec![ItemMediaKind::Pdf];
    let hits = catalog.search(&query).unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].relative_path, "scan.pdf");
    assert_eq!(hits[0].interpretation_kind, "ocr");

    // Peek shows only the OCR excerpt (no junk empty `pdf_text`) with `+pdf-ocr-v1` version.
    let peeked = catalog.peek(&PeekRequest::new(&hits[0].locator)).unwrap();
    assert_eq!(peeked.excerpts.len(), 1);
    assert_eq!(peeked.excerpts[0].kind, "ocr");
    assert_eq!(peeked.excerpts[0].interpreter_version, "ocr-v1+pdf-ocr-v1");
    assert_eq!(
        peeked.excerpts[0].text,
        "ACME HARDWARE RECEIPT 9914\n\nPaid in full $84.50"
    );

    // Blank scanned PDF stays findable by filename.
    let blank_hits = catalog.search(&SearchQuery::new("blank.pdf")).unwrap();
    assert_eq!(blank_hits.len(), 1);
    assert_eq!(blank_hits[0].relative_path, "blank.pdf");

    // Second Sync is a 100% idle skip with zero rendering and zero OCR calls.
    let r2 = catalog.sync_source("docs", &suite).unwrap();
    assert_eq!(r2.indexed, 0);
    assert_eq!(r2.updated, 0);
    assert_eq!(r2.skipped, 3);
    assert_eq!(r2.errors.len(), 0);
    assert_eq!(ocr_calls.load(Ordering::SeqCst), 4);
}

#[test]
fn scanned_pdf_backfill_upgrades_existing_catalog_without_reworking_digital_pdfs() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("docs");
    fs::create_dir_all(&src).unwrap();
    fs::write(src.join("digital.pdf"), b"%PDF-1.4 digital").unwrap();
    fs::write(src.join("scan.pdf"), b"%PDF-1.4 scan").unwrap();

    // Step 1: Initial Sync without PDF page renderer (simulates pre-v0.7.0 Catalog).
    let (pdf1, _) = MapPdfInterpreter::new(
        "v1",
        HashMap::from([
            ("digital.pdf".into(), Ok("Native embedded text".into())),
            ("scan.pdf".into(), Ok(String::new())),
        ]),
    );
    let (ocr1, _, _) = FileReadingOcr::new(true, "ocr-v1");
    let suite_v060 = InterpreterSuite::new(Box::new(ocr1), Box::new(pdf1));

    let mut catalog = Catalog::open(dir.path().join("catalog.sqlite")).unwrap();
    catalog
        .register_source(
            SourceKind::LocalFolder,
            &src.to_string_lossy(),
            Some("docs"),
        )
        .unwrap();
    let r1 = catalog.sync_source("docs", &suite_v060).unwrap();
    assert_eq!(r1.indexed, 2);
    assert!(
        catalog
            .search(&SearchQuery::new("signed lease addendum"))
            .unwrap()
            .is_empty()
    );

    // Step 2: Upgrade Sync with PDF page renderer enabled.
    let (pdf2, pdf2_calls) = MapPdfInterpreter::new(
        "v1",
        HashMap::from([
            ("digital.pdf".into(), Ok("Native embedded text".into())),
            ("scan.pdf".into(), Ok(String::new())),
        ]),
    );
    let (renderer, _, render_calls) = MapPageRenderer::new(
        true,
        HashMap::from([(
            "scan.pdf".into(),
            Ok(vec!["Signed lease addendum for cabin".into()]),
        )]),
    );
    let (ocr2, _, ocr2_calls) = FileReadingOcr::new(true, "ocr-v1");
    let suite_v070 = InterpreterSuite::new(Box::new(ocr2), Box::new(pdf2))
        .with_pdf_page_renderer(Box::new(renderer));

    let r2 = catalog.sync_source("docs", &suite_v070).unwrap();
    assert_eq!(r2.indexed, 0);
    assert_eq!(r2.updated, 1, "only scan.pdf should update on backfill");
    assert_eq!(r2.skipped, 1, "digital.pdf should skip without rework");
    assert_eq!(r2.errors.len(), 0);
    assert_eq!(pdf2_calls.load(Ordering::SeqCst), 0);
    assert_eq!(
        render_calls
            .lock()
            .unwrap()
            .get("digital.pdf")
            .copied()
            .unwrap_or(0),
        0
    );
    assert_eq!(
        render_calls
            .lock()
            .unwrap()
            .get("scan.pdf")
            .copied()
            .unwrap_or(0),
        1
    );
    assert_eq!(ocr2_calls.load(Ordering::SeqCst), 1);

    let hits = catalog
        .search(&SearchQuery::new("signed lease addendum"))
        .unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].relative_path, "scan.pdf");
    // Empty `pdf_text` row was cleaned up when OCR succeeded.
    let peeked = catalog.peek(&PeekRequest::new(&hits[0].locator)).unwrap();
    assert_eq!(peeked.excerpts.len(), 1);
    assert_eq!(peeked.excerpts[0].kind, "ocr");

    // Step 3: Next Sync is completely idle.
    let r3 = catalog.sync_source("docs", &suite_v070).unwrap();
    assert_eq!(r3.updated, 0);
    assert_eq!(r3.skipped, 2);
    assert_eq!(ocr2_calls.load(Ordering::SeqCst), 1);

    // Step 4: If a newer PdfInterpreter version now extracts text from `scan.pdf`,
    // the stale `ocr` interpretation is cleared cleanly without re-running OCR.
    let (pdf3, _) = MapPdfInterpreter::new(
        "v2",
        HashMap::from([
            ("digital.pdf".into(), Ok("Native embedded text".into())),
            (
                "scan.pdf".into(),
                Ok("Now natively extracted lease text".into()),
            ),
        ]),
    );
    let (renderer3, _, render3_calls) = MapPageRenderer::new(true, HashMap::new());
    let (ocr3, _, ocr3_calls) = FileReadingOcr::new(true, "ocr-v1");
    let suite_v2 = InterpreterSuite::new(Box::new(ocr3), Box::new(pdf3))
        .with_pdf_page_renderer(Box::new(renderer3));

    let r4 = catalog.sync_source("docs", &suite_v2).unwrap();
    assert_eq!(r4.updated, 2);
    assert_eq!(r4.errors.len(), 0);
    assert_eq!(render3_calls.lock().unwrap().values().sum::<usize>(), 0);
    assert_eq!(ocr3_calls.load(Ordering::SeqCst), 0);

    let scan_peek = catalog.peek(&PeekRequest::new(&hits[0].locator)).unwrap();
    assert_eq!(scan_peek.excerpts.len(), 1);
    assert_eq!(scan_peek.excerpts[0].kind, "pdf_text");
    assert_eq!(
        scan_peek.excerpts[0].text,
        "Now natively extracted lease text"
    );
}

#[test]
fn unavailable_ocr_or_renderer_skips_cleanly_and_backfills_once_available() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("docs");
    fs::create_dir_all(&src).unwrap();
    fs::write(src.join("scan.pdf"), b"%PDF-1.4 scan").unwrap();

    let (pdf, _) = MapPdfInterpreter::new(
        "v1",
        HashMap::from([("scan.pdf".into(), Ok(String::new()))]),
    );
    let (renderer, renderer_avail, _) = MapPageRenderer::new(
        false,
        HashMap::from([("scan.pdf".into(), Ok(vec!["Tax form 1099-INT".into()]))]),
    );
    let (ocr, ocr_avail, _) = FileReadingOcr::new(false, "ocr-v1");
    let suite = InterpreterSuite::new(Box::new(ocr), Box::new(pdf))
        .with_pdf_page_renderer(Box::new(renderer));

    let mut catalog = Catalog::open(dir.path().join("catalog.sqlite")).unwrap();
    catalog
        .register_source(
            SourceKind::LocalFolder,
            &src.to_string_lossy(),
            Some("docs"),
        )
        .unwrap();

    // Neither OCR nor renderer available -> Sync succeeds with 0 errors and no OCR marker.
    let r1 = catalog.sync_source("docs", &suite).unwrap();
    assert_eq!(r1.indexed, 1);
    assert_eq!(r1.errors.len(), 0);
    assert!(
        catalog
            .search(&SearchQuery::new("1099-INT"))
            .unwrap()
            .is_empty()
    );

    // Enable OCR only (renderer still missing, e.g. Poppler not installed) -> still skips cleanly.
    ocr_avail.store(true, Ordering::SeqCst);
    let r2 = catalog.sync_source("docs", &suite).unwrap();
    assert_eq!(r2.updated, 0);
    assert_eq!(r2.skipped, 1);
    assert_eq!(r2.errors.len(), 0);

    // Enable renderer too -> next Sync automatically backfills OCR.
    renderer_avail.store(true, Ordering::SeqCst);
    let r3 = catalog.sync_source("docs", &suite).unwrap();
    assert_eq!(r3.updated, 1);
    assert_eq!(r3.errors.len(), 0);
    let hits = catalog.search(&SearchQuery::new("1099-INT")).unwrap();
    assert_eq!(hits.len(), 1);
}

#[test]
fn renderer_error_reports_per_item_error_without_blocking_other_pdfs() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("docs");
    fs::create_dir_all(&src).unwrap();
    fs::write(src.join("good.pdf"), b"%PDF-1.4 good").unwrap();
    fs::write(src.join("broken.pdf"), b"%PDF-1.4 broken").unwrap();

    let (pdf, _) = MapPdfInterpreter::new(
        "v1",
        HashMap::from([
            ("good.pdf".into(), Ok("Healthy text".into())),
            ("broken.pdf".into(), Ok(String::new())),
        ]),
    );
    let (renderer, _, _) = MapPageRenderer::new(
        true,
        HashMap::from([("broken.pdf".into(), Err("pdftoppm crashed".into()))]),
    );
    let (ocr, _, _) = FileReadingOcr::new(true, "ocr-v1");
    let suite = InterpreterSuite::new(Box::new(ocr), Box::new(pdf))
        .with_pdf_page_renderer(Box::new(renderer));

    let mut catalog = Catalog::open(dir.path().join("catalog.sqlite")).unwrap();
    catalog
        .register_source(
            SourceKind::LocalFolder,
            &src.to_string_lossy(),
            Some("docs"),
        )
        .unwrap();

    let r1 = catalog.sync_source("docs", &suite).unwrap();
    assert_eq!(r1.indexed, 1);
    assert_eq!(r1.errors.len(), 1);
    assert!(r1.errors[0].locator.ends_with("broken.pdf"));
    assert!(r1.errors[0].message.contains("pdftoppm crashed"));
}

#[test]
fn pdf_extraction_error_skips_renderer_and_ocr_completely() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("docs");
    fs::create_dir_all(&src).unwrap();
    fs::write(src.join("encrypted.pdf"), b"%PDF-1.4 encrypted").unwrap();

    let (pdf, _) = MapPdfInterpreter::new(
        "v1",
        HashMap::from([("encrypted.pdf".into(), Err("Incorrect password".into()))]),
    );
    let (renderer, _, render_calls) = MapPageRenderer::new(
        true,
        HashMap::from([("encrypted.pdf".into(), Ok(vec!["Should never run".into()]))]),
    );
    let (ocr, _, ocr_calls) = FileReadingOcr::new(true, "ocr-v1");
    let suite = InterpreterSuite::new(Box::new(ocr), Box::new(pdf))
        .with_pdf_page_renderer(Box::new(renderer));

    let mut catalog = Catalog::open(dir.path().join("catalog.sqlite")).unwrap();
    catalog
        .register_source(
            SourceKind::LocalFolder,
            &src.to_string_lossy(),
            Some("docs"),
        )
        .unwrap();

    let report = catalog.sync_source("docs", &suite).unwrap();
    assert_eq!(report.indexed, 0);
    assert_eq!(report.errors.len(), 1);
    assert!(report.errors[0].message.contains("Incorrect password"));
    assert_eq!(render_calls.lock().unwrap().values().sum::<usize>(), 0);
    assert_eq!(ocr_calls.load(Ordering::SeqCst), 0);
}

#[test]
fn upgraded_pdf_text_clears_stale_ocr_even_when_pdf_ocr_is_unavailable() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("docs");
    fs::create_dir_all(&src).unwrap();
    fs::write(src.join("scan.pdf"), b"%PDF-1.4 scan").unwrap();

    // First sync on a host with PDF OCR: stores `ocr`.
    let (pdf1, _) = MapPdfInterpreter::new(
        "v1",
        HashMap::from([("scan.pdf".into(), Ok(String::new()))]),
    );
    let (renderer1, _, _) = MapPageRenderer::new(
        true,
        HashMap::from([("scan.pdf".into(), Ok(vec!["Old scanned OCR text".into()]))]),
    );
    let (ocr1, _, _) = FileReadingOcr::new(true, "ocr-v1");
    let suite_with_ocr = InterpreterSuite::new(Box::new(ocr1), Box::new(pdf1))
        .with_pdf_page_renderer(Box::new(renderer1));

    let mut catalog = Catalog::open(dir.path().join("catalog.sqlite")).unwrap();
    catalog
        .register_source(
            SourceKind::LocalFolder,
            &src.to_string_lossy(),
            Some("docs"),
        )
        .unwrap();
    let r1 = catalog.sync_source("docs", &suite_with_ocr).unwrap();
    assert_eq!(r1.indexed, 1);
    let hits = catalog
        .search(&SearchQuery::new("Old scanned OCR"))
        .unwrap();
    assert_eq!(hits.len(), 1);
    let locator = hits[0].locator.clone();

    // Second sync upgrades PdfInterpreter so native `pdf_text` now succeeds on a host
    // WITHOUT PDF OCR available (e.g. Linux or missing pdftoppm). Stale `ocr` must be cleared.
    let (pdf2, _) = MapPdfInterpreter::new(
        "v2",
        HashMap::from([("scan.pdf".into(), Ok("Fresh native PDF text layer".into()))]),
    );
    let (ocr2, _, _) = FileReadingOcr::new(false, "ocr-v1");
    let suite_no_ocr = InterpreterSuite::new(Box::new(ocr2), Box::new(pdf2));

    let r2 = catalog.sync_source("docs", &suite_no_ocr).unwrap();
    assert_eq!(r2.updated, 1);
    assert_eq!(r2.errors.len(), 0);
    assert!(
        catalog
            .search(&SearchQuery::new("Old scanned OCR"))
            .unwrap()
            .is_empty(),
        "stale OCR text must be removed from FTS5"
    );
    let peeked = catalog.peek(&PeekRequest::new(&locator)).unwrap();
    assert_eq!(peeked.excerpts.len(), 1);
    assert_eq!(peeked.excerpts[0].kind, "pdf_text");
    assert_eq!(peeked.excerpts[0].text, "Fresh native PDF text layer");
}

struct CountingTextEmbedder {
    embedded_texts: Arc<std::sync::Mutex<Vec<String>>>,
}

impl CountingTextEmbedder {
    fn new() -> (Self, Arc<std::sync::Mutex<Vec<String>>>) {
        let texts = Arc::new(std::sync::Mutex::new(Vec::new()));
        (
            Self {
                embedded_texts: Arc::clone(&texts),
            },
            texts,
        )
    }
}

impl TextEmbeddingInterpreter for CountingTextEmbedder {
    fn name(&self) -> &str {
        "stub_text_embed"
    }

    fn version(&self) -> &str {
        "1"
    }

    fn embed_documents(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, InterpreterError> {
        let mut log = self.embedded_texts.lock().unwrap();
        for t in texts {
            log.push(t.clone());
        }
        Ok(texts
            .iter()
            .map(|_| {
                let mut v = vec![0.0f32; TEXT_EMBEDDING_DIM];
                v[0] = 1.0;
                v
            })
            .collect())
    }

    fn embed_query(&self, _query: &str) -> Result<Vec<f32>, InterpreterError> {
        let mut v = vec![0.0f32; TEXT_EMBEDDING_DIM];
        v[0] = 1.0;
        Ok(v)
    }
}

#[test]
fn scanned_pdf_backfill_reembeds_scanned_pdf_without_reembedding_digital_pdf() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("docs");
    fs::create_dir_all(&src).unwrap();
    fs::write(src.join("digital.pdf"), b"%PDF-1.4 digital").unwrap();
    fs::write(src.join("scan.pdf"), b"%PDF-1.4 scan").unwrap();

    // Sync 1 without PDF OCR renderer: digital.pdf gets text embedded, scan.pdf has no text.
    let (pdf1, _) = MapPdfInterpreter::new(
        "v1",
        HashMap::from([
            ("digital.pdf".into(), Ok("Annual tax return summary".into())),
            ("scan.pdf".into(), Ok(String::new())),
        ]),
    );
    let (ocr1, _, _) = FileReadingOcr::new(true, "ocr-v1");
    let (emb1, emb1_log) = CountingTextEmbedder::new();
    let suite1 =
        InterpreterSuite::new(Box::new(ocr1), Box::new(pdf1)).with_text_embedding(Box::new(emb1));

    let mut catalog = Catalog::open(dir.path().join("catalog.sqlite")).unwrap();
    catalog
        .register_source(
            SourceKind::LocalFolder,
            &src.to_string_lossy(),
            Some("docs"),
        )
        .unwrap();
    let r1 = catalog.sync_source("docs", &suite1).unwrap();
    assert_eq!(r1.indexed, 2);
    assert!(
        emb1_log
            .lock()
            .unwrap()
            .iter()
            .any(|t| t.contains("Annual tax return summary"))
    );

    // Sync 2 enables PDF OCR renderer: ONLY scan.pdf is OCR'd and embedded; digital.pdf is not re-embedded.
    let (pdf2, _) = MapPdfInterpreter::new(
        "v1",
        HashMap::from([
            ("digital.pdf".into(), Ok("Annual tax return summary".into())),
            ("scan.pdf".into(), Ok(String::new())),
        ]),
    );
    let (renderer2, _, _) = MapPageRenderer::new(
        true,
        HashMap::from([(
            "scan.pdf".into(),
            Ok(vec!["Scanned contractor W-9 form".into()]),
        )]),
    );
    let (ocr2, _, _) = FileReadingOcr::new(true, "ocr-v1");
    let (emb2, emb2_log) = CountingTextEmbedder::new();
    let suite2 = InterpreterSuite::new(Box::new(ocr2), Box::new(pdf2))
        .with_pdf_page_renderer(Box::new(renderer2))
        .with_text_embedding(Box::new(emb2));

    let r2 = catalog.sync_source("docs", &suite2).unwrap();
    assert_eq!(r2.updated, 1);
    assert_eq!(r2.skipped, 1);
    assert_eq!(r2.errors.len(), 0);
    let embedded_in_r2 = emb2_log.lock().unwrap();
    assert!(
        embedded_in_r2
            .iter()
            .any(|t| t.contains("Scanned contractor W-9 form")),
        "backfilled scanned PDF OCR text must be embedded"
    );
    assert!(
        !embedded_in_r2
            .iter()
            .any(|t| t.contains("Annual tax return summary")),
        "digital PDF must NOT be re-embedded during scanned-PDF backfill"
    );
}

#[test]
fn doctor_json_reports_pdftoppm_check() {
    let dir = tempfile::tempdir().unwrap();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_eidx"))
        .args([
            "--json",
            "--catalog",
            dir.path().join("missing.sqlite").to_str().unwrap(),
            "doctor",
        ])
        .output()
        .unwrap();
    assert!(out.status.success(), "doctor exited {:?}", out.status);
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let checks = json["checks"].as_array().unwrap();
    assert!(
        checks.iter().any(|c| c["name"] == "pdftoppm"),
        "doctor JSON must report pdftoppm readiness check"
    );
}

#[cfg(target_os = "macos")]
#[test]
fn macos_real_scanned_pdf_end_to_end_with_pdftotext_pdftoppm_and_apple_vision() {
    use everyindex::interpreter::render_bounded_image_jpeg;

    let suite = InterpreterSuite::native();
    assert!(
        suite.pdf_ocr_available(),
        "expected Apple Vision OCR and pdftoppm on macOS"
    );

    // Wrap the committed synthetic receipt scan PNG (re-encoded as JPEG) into a real 1-page
    // raster-only PDF with zero text operators so `pdftotext` returns empty text.
    let receipt_png = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("evals/corpus/screenshots/Receipt Scan 2026-10-14.png");
    let jpeg = render_bounded_image_jpeg(&receipt_png, 1200).unwrap();
    let pdf_bytes = build_single_jpeg_page_pdf(&jpeg.bytes, jpeg.width, jpeg.height);

    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("scans");
    fs::create_dir_all(&src).unwrap();
    let pdf_path = src.join("scanned-receipt.pdf");
    fs::write(&pdf_path, &pdf_bytes).unwrap();
    let before_bytes = fs::read(&pdf_path).unwrap();

    // Confirm real `pdftotext` sees zero embedded text.
    let extracted = suite.pdf().extract_text(&pdf_path).unwrap();
    assert!(
        extracted.trim().is_empty(),
        "expected empty pdftotext output for image-only PDF, got: {extracted:?}"
    );

    let mut catalog = Catalog::open(dir.path().join("catalog.sqlite")).unwrap();
    catalog
        .register_source(
            SourceKind::LocalFolder,
            &src.to_string_lossy(),
            Some("scans"),
        )
        .unwrap();

    let r1 = catalog.sync_source("scans", &suite).unwrap();
    assert_eq!(r1.indexed, 1);
    assert_eq!(r1.errors.len(), 0);

    let mut query = SearchQuery::new("receipt");
    query.media_filter.kinds = vec![ItemMediaKind::Pdf];
    let hits = catalog.search(&query).unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].relative_path, "scanned-receipt.pdf");
    assert_eq!(hits[0].interpretation_kind, "ocr");

    let peeked = catalog.peek(&PeekRequest::new(&hits[0].locator)).unwrap();
    assert_eq!(peeked.excerpts.len(), 1);
    assert_eq!(peeked.excerpts[0].kind, "ocr");
    assert!(
        peeked.excerpts[0]
            .interpreter_version
            .ends_with("+pdf-ocr-v1")
    );
    assert!(
        !peeked.excerpts[0].text.trim().is_empty(),
        "real Apple Vision OCR must extract text from the scanned PDF"
    );

    // Idle Sync skips cleanly and never modifies the Source PDF.
    let r2 = catalog.sync_source("scans", &suite).unwrap();
    assert_eq!(r2.indexed, 0);
    assert_eq!(r2.updated, 0);
    assert_eq!(r2.skipped, 1);
    assert_eq!(r2.errors.len(), 0);
    assert_eq!(fs::read(&pdf_path).unwrap(), before_bytes);
}

#[cfg(target_os = "macos")]
fn build_single_jpeg_page_pdf(jpeg: &[u8], width: u32, height: u32) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n");
    let mut offsets = vec![0usize];

    let push_obj = |out: &mut Vec<u8>, offsets: &mut Vec<usize>, id: usize, body: &[u8]| {
        offsets.push(out.len());
        out.extend_from_slice(format!("{id} 0 obj\n").as_bytes());
        out.extend_from_slice(body);
        out.extend_from_slice(b"\nendobj\n");
    };

    push_obj(
        &mut out,
        &mut offsets,
        1,
        b"<< /Type /Catalog /Pages 2 0 R >>",
    );
    push_obj(
        &mut out,
        &mut offsets,
        2,
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
    );
    let page_dict = format!(
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {width} {height}] /Resources << /XObject << /Im0 4 0 R >> >> /Contents 5 0 R >>"
    );
    push_obj(&mut out, &mut offsets, 3, page_dict.as_bytes());

    let mut img_obj = format!(
        "<< /Type /XObject /Subtype /Image /Width {width} /Height {height} /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /DCTDecode /Length {} >>\nstream\n",
        jpeg.len()
    )
    .into_bytes();
    img_obj.extend_from_slice(jpeg);
    img_obj.extend_from_slice(b"\nendstream");
    push_obj(&mut out, &mut offsets, 4, &img_obj);

    let content_stream = format!("q {width} 0 0 {height} 0 0 cm /Im0 Do Q");
    let content_obj = format!(
        "<< /Length {} >>\nstream\n{content_stream}\nendstream",
        content_stream.len()
    );
    push_obj(&mut out, &mut offsets, 5, content_obj.as_bytes());

    let xref_offset = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n", offsets.len()).as_bytes());
    out.extend_from_slice(b"0000000000 65535 f \n");
    for &off in &offsets[1..] {
        out.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_offset}\n%%EOF\n",
            offsets.len()
        )
        .as_bytes(),
    );
    out
}
