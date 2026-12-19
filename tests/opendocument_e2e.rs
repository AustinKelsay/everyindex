//! End-to-end tests for pure-Rust OpenDocument Interpreters (`.odt`, `.ods`, `.odp`, ADR 0029):
//! Writer text + tables + nested tables + inline notes/annotations/text-boxes + headers/footers +
//! metadata, Calc sheets + value fallbacks + cell annotations + repeat-bomb resistance, Impress
//! slides + speaker notes + page-number filtering, encrypted/malformed/fail-closed rejection,
//! extensionless ZIP sniffing, and Catalog Sync across LocalFolder, rclone, Mail, and iCloud.

use base64::Engine;
use everyindex::catalog::{Catalog, MediaFilter, PeekRequest, SearchQuery};
use everyindex::connector::{DocumentFormat, SourceKind};
use everyindex::interpreter::document::detect_for_text_item;
use everyindex::interpreter::{DocumentInterpreter, InterpreterSuite};
use rusqlite::Connection;
use std::fs::File;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use tempfile::TempDir;
use zip::ZipWriter;
use zip::write::SimpleFileOptions;

fn write_zip(path: &Path, entries: &[(&str, &str)]) {
    let file = File::create(path).unwrap();
    let mut zip = ZipWriter::new(file);
    let opts = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    for (name, body) in entries {
        zip.start_file(*name, opts).unwrap();
        zip.write_all(body.as_bytes()).unwrap();
    }
    zip.finish().unwrap();
}

#[test]
fn odt_ods_and_odp_sync_search_peek_and_filter_by_format() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path().join("libreoffice");
    std::fs::create_dir(&root).unwrap();

    // 1. ODT with metadata (including nested inline markup), headings, paragraphs, repeated spaces,
    //    table, visible + hidden headers/footers, tracked deletion (skipped), and binary blob (skipped).
    write_zip(
        &root.join("proposal.odt"),
        &[
            ("mimetype", "application/vnd.oasis.opendocument.text"),
            (
                "meta.xml",
                r#"<?xml version="1.0" encoding="UTF-8"?>
<office:document-meta xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"
  xmlns:dc="http://purl.org/dc/elements/1.1/"
  xmlns:meta="urn:oasis:names:tc:opendocument:xmlns:meta:1.0">
  <office:meta>
    <dc:title>Cedar Cabin &amp; <b>Solar</b> Proposal</dc:title>
    <dc:creator>Elena Vance</dc:creator>
    <meta:keyword>solar</meta:keyword>
    <meta:keyword>offgrid</meta:keyword>
  </office:meta>
</office:document-meta>"#,
            ),
            (
                "content.xml",
                r#"<?xml version="1.0" encoding="UTF-8"?>
<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"
  xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0"
  xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0">
  <office:body>
    <office:text>
      <text:tracked-changes>
        <text:changed-region text:id="ct1">
          <text:deletion><text:p>REDACTED_DELETED_PHRASE</text:p></text:deletion>
        </text:changed-region>
      </text:tracked-changes>
      <text:h text:outline-level="1">Executive Overview</text:h>
      <text:p>Install<text:s text:c="999999999"/>battery inverter &#x2014; phase one.<text:line-break/>Budget approved.</text:p>
      <office:binary-data>QUFBQUFBQUFBQkFCQUFBQUFBQUFBQUFBQUFBQUFB</office:binary-data>
      <table:table table:name="Costs">
        <table:table-row>
          <table:table-cell><text:p>Panels</text:p></table:table-cell>
          <table:table-cell><text:p>$4,800</text:p></table:table-cell>
        </table:table-row>
      </table:table>
    </office:text>
  </office:body>
</office:document-content>"#,
            ),
            (
                "styles.xml",
                r#"<?xml version="1.0" encoding="UTF-8"?>
<office:document-styles xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"
  xmlns:style="urn:oasis:names:tc:opendocument:xmlns:style:1.0"
  xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0">
  <office:master-styles>
    <style:master-page style:name="Standard">
      <style:header><text:p>HEADER_PROJECT_ORION</text:p></style:header>
      <style:header-left style:display="false"><text:p>HIDDEN_HEADER_SECRET</text:p></style:header-left>
      <style:footer><text:p>FOOTER_CONFIDENTIAL_DRAFT</text:p></style:footer>
    </style:master-page>
  </office:master-styles>
</office:document-styles>"#,
            ),
        ],
    );

    // 2. ODS with two sheets, self-closing office:value fallback, and massive Calc repeat bombs.
    write_zip(
        &root.join("ledger.ods"),
        &[
            ("mimetype", "application/vnd.oasis.opendocument.spreadsheet"),
            (
                "content.xml",
                r#"<?xml version="1.0" encoding="UTF-8"?>
<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"
  xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0"
  xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0">
  <office:body>
    <office:spreadsheet>
      <table:table table:name="Q4 Budget">
        <table:table-row>
          <table:table-cell><text:p>Category</text:p></table:table-cell>
          <table:table-cell office:value-type="float" office:value="12950.75"/>
          <table:table-cell table:number-columns-repeated="16384"/>
        </table:table-row>
        <table:table-row table:number-rows-repeated="1048576">
          <table:table-cell table:number-columns-repeated="16384"/>
        </table:table-row>
      </table:table>
      <table:table table:name="Vendors">
        <table:table-row>
          <table:table-cell><text:p>Northwind Inverter Supply</text:p></table:table-cell>
          <table:table-cell office:value-type="date" office:date-value="2026-11-15"/>
        </table:table-row>
      </table:table>
    </office:spreadsheet>
  </office:body>
</office:document-content>"#,
            ),
        ],
    );

    // 3. ODP with two slides and speaker notes.
    write_zip(
        &root.join("roadmap.odp"),
        &[
            (
                "mimetype",
                "application/vnd.oasis.opendocument.presentation",
            ),
            (
                "content.xml",
                r#"<?xml version="1.0" encoding="UTF-8"?>
<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"
  xmlns:draw="urn:oasis:names:tc:opendocument:xmlns:drawing:1.0"
  xmlns:presentation="urn:oasis:names:tc:opendocument:xmlns:presentation:1.0"
  xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0">
  <office:body>
    <office:presentation>
      <draw:page draw:name="page1">
        <draw:frame><draw:text-box><text:p>Kickoff Milestones</text:p></draw:text-box></draw:frame>
        <presentation:notes>
          <draw:frame><draw:text-box><text:p>Remember to demo offline search latency.</text:p></draw:text-box></draw:frame>
        </presentation:notes>
      </draw:page>
      <draw:page draw:name="Architecture">
        <draw:frame><draw:text-box><text:p>Zero external tools required</text:p></draw:text-box></draw:frame>
      </draw:page>
    </office:presentation>
  </office:body>
</office:document-content>"#,
            ),
        ],
    );

    // 4. Valid textless ODT to verify Ok("") + idle sync idempotency.
    write_zip(
        &root.join("blank.odt"),
        &[
            ("mimetype", "application/vnd.oasis.opendocument.text"),
            (
                "content.xml",
                r#"<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"><office:body><office:text/></office:body></office:document-content>"#,
            ),
        ],
    );

    let db = tmp.path().join("catalog.sqlite");
    let mut catalog = Catalog::open(&db).unwrap();
    catalog
        .register_source(SourceKind::LocalFolder, root.to_str().unwrap(), Some("odf"))
        .unwrap();
    let report = catalog
        .sync_source("odf", &InterpreterSuite::native())
        .unwrap();
    assert_eq!(report.indexed, 4);
    assert!(report.errors.is_empty(), "{:?}", report.errors);

    // Idle Sync must be a strict no-op (including for the valid textless ODT).
    let idle = catalog
        .sync_source("odf", &InterpreterSuite::native())
        .unwrap();
    assert_eq!(idle.indexed, 0);
    assert_eq!(idle.updated, 0);
    assert!(idle.errors.is_empty(), "{:?}", idle.errors);

    // Search ODT body, metadata, header/footer, and verify hidden header, tracked deletion, and binary blob are absent.
    let odt_hits = catalog
        .search(
            &SearchQuery::new("HEADER_PROJECT_ORION").with_media_filter(MediaFilter {
                formats: vec!["odt".into()],
                ..Default::default()
            }),
        )
        .unwrap();
    assert_eq!(odt_hits.len(), 1);
    assert_eq!(odt_hits[0].relative_path, "proposal.odt");

    let peek = catalog
        .peek(&PeekRequest::new(odt_hits[0].locator.clone()).with_max_chars(4000))
        .unwrap();
    let body = &peek.excerpts[0].text;
    assert!(
        body.contains("Title: Cedar Cabin & Solar Proposal"),
        "{body}"
    );
    assert!(body.contains("Author: Elena Vance"), "{body}");
    assert!(body.contains("Keywords: solar, offgrid"), "{body}");
    assert!(
        body.contains("Install battery inverter — phase one."),
        "{body}"
    );
    assert!(body.contains("Panels\t$4,800"), "{body}");
    assert!(body.contains("FOOTER_CONFIDENTIAL_DRAFT"), "{body}");
    assert!(!body.contains("HIDDEN_HEADER_SECRET"), "{body}");
    assert!(!body.contains("REDACTED_DELETED_PHRASE"), "{body}");
    assert!(!body.contains("QUFBQUFB"), "{body}");

    // Search ODS sheet name, cell text, and attribute value fallback.
    let ods_hits = catalog
        .search(
            &SearchQuery::new("Northwind 12950.75").with_media_filter(MediaFilter {
                formats: vec!["ods".into()],
                ..Default::default()
            }),
        )
        .unwrap();
    assert_eq!(ods_hits.len(), 1);
    assert_eq!(ods_hits[0].relative_path, "ledger.ods");
    let ods_peek = catalog
        .peek(&PeekRequest::new(ods_hits[0].locator.clone()).with_max_chars(4000))
        .unwrap();
    assert!(ods_peek.excerpts[0].text.contains("Sheet: Q4 Budget"));
    assert!(ods_peek.excerpts[0].text.contains("2026-11-15"));

    // Search ODP slide + speaker notes.
    let odp_hits = catalog
        .search(
            &SearchQuery::new("demo offline search latency").with_media_filter(MediaFilter {
                formats: vec!["odp".into()],
                ..Default::default()
            }),
        )
        .unwrap();
    assert_eq!(odp_hits.len(), 1);
    assert_eq!(odp_hits[0].relative_path, "roadmap.odp");
    let odp_peek = catalog
        .peek(&PeekRequest::new(odp_hits[0].locator.clone()).with_max_chars(4000))
        .unwrap();
    let odp_text = &odp_peek.excerpts[0].text;
    assert!(
        odp_text.contains("Slide 1\nKickoff Milestones"),
        "{odp_text}"
    );
    assert!(
        odp_text.contains("Notes:\nRemember to demo offline search latency."),
        "{odp_text}"
    );
    assert!(
        odp_text.contains("Slide 2: Architecture\nZero external tools required"),
        "{odp_text}"
    );
}

#[test]
fn odt_inline_notes_annotations_nested_tables_and_non_empty_controls() {
    let tmp = TempDir::new().unwrap();
    let interp = DocumentInterpreter::new();

    let odt = tmp.path().join("complex.odt");
    write_zip(
        &odt,
        &[
            ("mimetype", "application/vnd.oasis.opendocument.text"),
            (
                "content.xml",
                r#"<?xml version="1.0" encoding="UTF-8"?>
<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"
  xmlns:dc="http://purl.org/dc/elements/1.1/"
  xmlns:draw="urn:oasis:names:tc:opendocument:xmlns:drawing:1.0"
  xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0"
  xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0">
  <office:body>
    <office:text>
      <text:p>Revenue grew<text:note text:note-class="footnote"><text:note-citation>1</text:note-citation><text:note-body><text:p>Audited by KPMG</text:p></text:note-body></text:note> significantly.</text:p>
      <text:p>Launch date<office:annotation><dc:creator>Alice</dc:creator><dc:date>2026-10-01</dc:date><text:p>Legal approved</text:p></office:annotation> is Friday.</text:p>
      <text:p>Figure<draw:frame><draw:text-box><text:p>Caption alpha</text:p></draw:text-box></draw:frame> below.</text:p>
      <text:p>Hello<text:s text:c="3"></text:s>world<text:tab></text:tab>next<text:line-break></text:line-break>line</text:p>
      <table:table table:name="Outer">
        <table:table-row>
          <table:table-cell><text:p>ColA</text:p></table:table-cell>
          <table:table-cell>
            <text:p>Before</text:p>
            <table:table table:name="Inner">
              <table:table-row>
                <table:table-cell><text:p>NestedCell</text:p></table:table-cell>
              </table:table-row>
            </table:table>
            <text:p>After</text:p>
          </table:table-cell>
          <table:table-cell><text:p>ColC</text:p></table:table-cell>
        </table:table-row>
      </table:table>
    </office:text>
  </office:body>
</office:document-content>"#,
            ),
        ],
    );

    let out = interp.extract_text(&odt, DocumentFormat::Odt).unwrap();
    assert!(out.contains("Revenue grew\nAudited by KPMG\n"), "{out}");
    assert!(out.contains("significantly."), "{out}");
    assert!(!out.contains("grew1Audited"), "{out}");
    assert!(out.contains("Launch date\nLegal approved\n"), "{out}");
    assert!(!out.contains("Alice2026"), "{out}");
    assert!(out.contains("Figure\nCaption alpha\n"), "{out}");
    assert!(out.contains("Hello world\tnext\nline"), "{out}");
    assert!(out.contains("ColA\tBefore NestedCell After\tColC"), "{out}");
}

#[test]
fn ods_annotations_preserve_attr_fallbacks_and_odp_handles_empty_slides_and_page_numbers() {
    let tmp = TempDir::new().unwrap();
    let interp = DocumentInterpreter::new();

    // ODS: numeric cell with no display <text:p>, only office:value + <office:annotation>,
    // plus non-self-closing <text:s></text:s>.
    let ods = tmp.path().join("annotated.ods");
    write_zip(
        &ods,
        &[
            ("mimetype", "application/vnd.oasis.opendocument.spreadsheet"),
            (
                "content.xml",
                r#"<?xml version="1.0" encoding="UTF-8"?>
<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"
  xmlns:dc="http://purl.org/dc/elements/1.1/"
  xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0"
  xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0">
  <office:body>
    <office:spreadsheet>
      <table:table table:name="Taxes">
        <table:table-row>
          <table:table-cell><text:p>Rate<text:s></text:s>A</text:p></table:table-cell>
          <table:table-cell office:value-type="float" office:value="42.5">
            <office:annotation>
              <dc:creator>Bob</dc:creator>
              <dc:date>2026-10-01</dc:date>
              <text:p>Verify quarterly tax rate</text:p>
            </office:annotation>
          </table:table-cell>
        </table:table-row>
      </table:table>
    </office:spreadsheet>
  </office:body>
</office:document-content>"#,
            ),
        ],
    );
    let ods_out = interp.extract_text(&ods, DocumentFormat::Ods).unwrap();
    assert!(ods_out.contains("Sheet: Taxes\nRate A\t42.5"), "{ods_out}");
    assert!(ods_out.contains("Verify quarterly tax rate"), "{ods_out}");
    assert!(!ods_out.contains("Bob"), "{ods_out}");

    // ODP: self-closing empty Slide 1, Slide 2 with only <text:page-number> in notes (no spurious
    // "Notes:\n2"), Slide 3 with real speaker notes + <text:page-number> + non-self-closing <text:s>.
    let odp = tmp.path().join("slides.odp");
    write_zip(
        &odp,
        &[
            (
                "mimetype",
                "application/vnd.oasis.opendocument.presentation",
            ),
            (
                "content.xml",
                r#"<?xml version="1.0" encoding="UTF-8"?>
<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"
  xmlns:draw="urn:oasis:names:tc:opendocument:xmlns:drawing:1.0"
  xmlns:presentation="urn:oasis:names:tc:opendocument:xmlns:presentation:1.0"
  xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0">
  <office:body>
    <office:presentation>
      <draw:page draw:name="page1"/>
      <draw:page draw:name="page2">
        <draw:frame><draw:text-box><text:p>Second<text:s></text:s>Slide</text:p></draw:text-box></draw:frame>
        <presentation:notes>
          <draw:frame><draw:text-box><text:p><text:page-number>2</text:page-number></text:p></draw:text-box></draw:frame>
        </presentation:notes>
      </draw:page>
      <draw:page draw:name="Closing">
        <draw:frame><draw:text-box><text:p>Q&amp;A</text:p></draw:text-box></draw:frame>
        <presentation:notes>
          <draw:frame><draw:text-box><text:p><text:page-number>3</text:page-number></text:p><text:p>Hand out summary</text:p></draw:text-box></draw:frame>
        </presentation:notes>
      </draw:page>
    </office:presentation>
  </office:body>
</office:document-content>"#,
            ),
        ],
    );
    let odp_out = interp.extract_text(&odp, DocumentFormat::Odp).unwrap();
    assert!(odp_out.contains("Slide 2\nSecond Slide"), "{odp_out}");
    assert!(!odp_out.contains("Slide 1"), "{odp_out}");
    assert!(!odp_out.contains("Notes:\n2"), "{odp_out}");
    assert!(
        odp_out.contains("Slide 3: Closing\nQ&A\nNotes:\nHand out summary"),
        "{odp_out}"
    );
}

#[test]
fn rejects_encrypted_malformed_missing_body_and_sniffs_fallbacks_safely() {
    let tmp = TempDir::new().unwrap();
    let interp = DocumentInterpreter::new();

    // 1. Encrypted ODF declared in META-INF/manifest.xml on content.xml.
    let encrypted = tmp.path().join("locked.odt");
    write_zip(
        &encrypted,
        &[
            ("mimetype", "application/vnd.oasis.opendocument.text"),
            (
                "META-INF/manifest.xml",
                r#"<?xml version="1.0" encoding="UTF-8"?>
<manifest:manifest xmlns:manifest="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0">
  <manifest:file-entry manifest:full-path="/" manifest:media-type="application/vnd.oasis.opendocument.text"/>
  <manifest:file-entry manifest:full-path="content.xml" manifest:media-type="text/xml">
    <manifest:encryption-data manifest:checksum-type="SHA1/1K" manifest:checksum="abc="/>
  </manifest:file-entry>
</manifest:manifest>"#,
            ),
            ("content.xml", "opaque-ciphertext"),
        ],
    );
    let enc_err = interp
        .extract_text(&encrypted, DocumentFormat::Odt)
        .unwrap_err()
        .to_string();
    assert!(
        enc_err.to_ascii_lowercase().contains("encrypted"),
        "{enc_err}"
    );

    // 2. Encryption on an unread picture entry does NOT block readable content.xml.
    let encrypted_img_only = tmp.path().join("encrypted_img_only.odt");
    write_zip(
        &encrypted_img_only,
        &[
            ("mimetype", "application/vnd.oasis.opendocument.text"),
            (
                "META-INF/manifest.xml",
                r#"<?xml version="1.0" encoding="UTF-8"?>
<manifest:manifest xmlns:manifest="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0">
  <manifest:file-entry manifest:full-path="/" manifest:media-type="application/vnd.oasis.opendocument.text"/>
  <manifest:file-entry manifest:full-path="Pictures/logo.png" manifest:media-type="image/png">
    <manifest:encryption-data manifest:checksum-type="SHA1/1K" manifest:checksum="abc="/>
  </manifest:file-entry>
</manifest:manifest>"#,
            ),
            (
                "content.xml",
                r#"<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0"><office:body><office:text><text:p>Readable body</text:p></office:text></office:body></office:document-content>"#,
            ),
        ],
    );
    assert_eq!(
        interp
            .extract_text(&encrypted_img_only, DocumentFormat::Odt)
            .unwrap(),
        "Readable body"
    );

    // 3. Fail-closed checks: truncated XML, missing content.xml, ciphertext/non-XML content.xml
    //    without <office:body>, and non-XML META-INF/manifest.xml.
    let truncated = tmp.path().join("broken.odt");
    write_zip(
        &truncated,
        &[
            ("mimetype", "application/vnd.oasis.opendocument.text"),
            (
                "content.xml",
                r#"<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0"><office:body><office:text><text:p>partial"#,
            ),
        ],
    );
    assert!(
        interp
            .extract_text(&truncated, DocumentFormat::Odt)
            .is_err()
    );

    let missing_content = tmp.path().join("no_content.odt");
    write_zip(
        &missing_content,
        &[("mimetype", "application/vnd.oasis.opendocument.text")],
    );
    assert!(
        interp
            .extract_text(&missing_content, DocumentFormat::Odt)
            .is_err()
    );

    let ciphertext_no_manifest = tmp.path().join("ciphertext.odt");
    write_zip(
        &ciphertext_no_manifest,
        &[("content.xml", "raw non-xml bytes without angle brackets")],
    );
    assert!(
        interp
            .extract_text(&ciphertext_no_manifest, DocumentFormat::Odt)
            .is_err()
    );

    let bogus_manifest = tmp.path().join("bad_manifest.odt");
    write_zip(
        &bogus_manifest,
        &[
            ("META-INF/manifest.xml", "not xml at all"),
            (
                "content.xml",
                r#"<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"><office:body><office:text/></office:body></office:document-content>"#,
            ),
        ],
    );
    assert!(
        interp
            .extract_text(&bogus_manifest, DocumentFormat::Odt)
            .is_err()
    );

    // 4. Extensionless ODF sniffing: mimetype, manifest.xml fallback, and content.xml fallback.
    let no_ext_mime = tmp.path().join("odf_by_mime");
    write_zip(
        &no_ext_mime,
        &[
            ("mimetype", "application/vnd.oasis.opendocument.spreadsheet"),
            ("content.xml", "<office:document-content/>"),
        ],
    );
    assert_eq!(
        detect_for_text_item(&no_ext_mime),
        Some(DocumentFormat::Ods)
    );

    let no_ext_manifest = tmp.path().join("odf_by_manifest");
    write_zip(
        &no_ext_manifest,
        &[(
            "META-INF/manifest.xml",
            r#"<manifest:manifest xmlns:manifest="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0">
  <manifest:file-entry manifest:full-path="/" manifest:media-type="application/vnd.oasis.opendocument.text"/>
</manifest:manifest>"#,
        )],
    );
    assert_eq!(
        detect_for_text_item(&no_ext_manifest),
        Some(DocumentFormat::Odt)
    );

    let no_ext_content = tmp.path().join("odf_by_body");
    write_zip(
        &no_ext_content,
        &[(
            "content.xml",
            r#"<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"><office:body><office:presentation/></office:body></office:document-content>"#,
        )],
    );
    assert_eq!(
        detect_for_text_item(&no_ext_content),
        Some(DocumentFormat::Odp)
    );

    // 5. Negative sniffing: non-ODF ZIP with HTML content.xml, self-closing <office:body/>, and .txt.
    let non_odf_zip = tmp.path().join("generic_zip");
    write_zip(
        &non_odf_zip,
        &[(
            "content.xml",
            "<html><body><text>not odf</text></body></html>",
        )],
    );
    assert_eq!(detect_for_text_item(&non_odf_zip), None);

    let self_closing_body = tmp.path().join("self_closing_body");
    write_zip(
        &self_closing_body,
        &[(
            "content.xml",
            r#"<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"><office:body/><office:text/></office:document-content>"#,
        )],
    );
    assert_eq!(detect_for_text_item(&self_closing_body), None);

    let literal_txt = tmp.path().join("zip_bytes.txt");
    std::fs::copy(&no_ext_mime, &literal_txt).unwrap();
    assert_eq!(detect_for_text_item(&literal_txt), None);
}

#[test]
fn rclone_mail_and_icloud_connectors_handle_odf_documents() {
    let tmp = TempDir::new().unwrap();

    // 1. rclone extensionless ODF with MIME parameters (`; charset=binary`) + textless ODF backfill.
    let remote_store = tmp.path().join("remote-files");
    std::fs::create_dir(&remote_store).unwrap();
    let remote_odt = remote_store.join("remote-spec");
    write_zip(
        &remote_odt,
        &[(
            "content.xml",
            r#"<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0"><office:body><office:text><text:p>Remote Rclone ODF Specification</text:p></office:text></office:body></office:document-content>"#,
        )],
    );
    let odt_size = std::fs::metadata(&remote_odt).unwrap().len();

    let remote_empty = remote_store.join("remote-empty-odt");
    write_zip(
        &remote_empty,
        &[(
            "content.xml",
            r#"<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"><office:body><office:text/></office:body></office:document-content>"#,
        )],
    );
    let empty_size = std::fs::metadata(&remote_empty).unwrap().len();

    let fake_rclone = tmp.path().join("fake-rclone");
    let script = format!(
        r#"#!/bin/sh
if [ "$1" = "lsjson" ]; then
  cat <<'JSON'
[
  {{"Path":"remote-spec","Name":"remote-spec","Size":{odt_size},"MimeType":"application/vnd.oasis.opendocument.text; charset=binary","ModTime":"2026-12-01T12:00:00Z","IsDir":false,"Hashes":{{"sha256":"odf111"}}}},
  {{"Path":"remote-empty-odt","Name":"remote-empty-odt","Size":{empty_size},"MimeType":"application/vnd.oasis.opendocument.text","ModTime":"2026-12-01T12:00:00Z","IsDir":false,"Hashes":{{"sha256":"odf222"}}}}
]
JSON
  exit 0
fi
if [ "$1" = "copyto" ]; then
  case "$2" in
    *remote-spec) cp "{}" "$3" ;;
    *remote-empty-odt) cp "{}" "$3" ;;
    *) exit 1 ;;
  esac
  exit 0
fi
exit 1
"#,
        remote_odt.display(),
        remote_empty.display(),
    );
    std::fs::write(&fake_rclone, script).unwrap();
    let mut perms = std::fs::metadata(&fake_rclone).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&fake_rclone, perms).unwrap();

    let db_path = tmp.path().join("catalog.sqlite");
    let mut catalog = Catalog::open(&db_path)
        .unwrap()
        .with_rclone_bin(&fake_rclone);
    catalog
        .register_rclone_source("gdrive:odf", Some("gdrive"))
        .unwrap();
    let report = catalog
        .sync_source("gdrive", &InterpreterSuite::native())
        .unwrap();
    assert_eq!(report.indexed, 2, "{report:?}");
    assert!(report.errors.is_empty(), "{report:?}");

    let rclone_hits = catalog
        .search(&SearchQuery::new("Remote Rclone ODF Specification"))
        .unwrap();
    assert_eq!(rclone_hits.len(), 1);
    assert_eq!(rclone_hits[0].interpretation_kind, "document_text");

    // Idle Sync and version-bump backfill on extensionless textless ODF.
    let idle = catalog
        .sync_source("gdrive", &InterpreterSuite::native())
        .unwrap();
    assert_eq!(idle.updated, 0);
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute(
            "UPDATE interpreter_runs SET interpreter_version = '0' WHERE stage = 'document'",
            [],
        )
        .unwrap();
    }
    let backfill = catalog
        .sync_source("gdrive", &InterpreterSuite::native())
        .unwrap();
    assert!(backfill.errors.is_empty(), "{backfill:?}");
    let upgraded_count: i64 = Connection::open(&db_path)
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM interpreter_runs WHERE stage = 'document' AND interpreter_version = '1'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(upgraded_count, 2);

    // 2. Apple Mail embedded ODF attachments (named `.odt` + extensionless MIME `.ods`).
    let mail_root = tmp.path().join("mail");
    let mbox = mail_root.join("V10/INBOX.mbox/Messages");
    std::fs::create_dir_all(&mbox).unwrap();
    let attached_odt = tmp.path().join("board-minutes.odt");
    write_zip(
        &attached_odt,
        &[
            ("mimetype", "application/vnd.oasis.opendocument.text"),
            (
                "content.xml",
                r#"<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0"><office:body><office:text><text:p>Board Minutes Quorum Confirmed</text:p></office:text></office:body></office:document-content>"#,
            ),
        ],
    );
    let attached_ods = tmp.path().join("budget_noext");
    write_zip(
        &attached_ods,
        &[(
            "content.xml",
            r#"<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0"><office:body><office:spreadsheet><table:table table:name="Summary"><table:table-row><table:table-cell><text:p>Extensionless Mail Calc Figure</text:p></table:table-cell></table:table-row></table:table></office:spreadsheet></office:body></office:document-content>"#,
        )],
    );
    let b64_odt =
        base64::engine::general_purpose::STANDARD.encode(std::fs::read(&attached_odt).unwrap());
    let b64_ods =
        base64::engine::general_purpose::STANDARD.encode(std::fs::read(&attached_ods).unwrap());
    let raw_msg = format!(
        "From: alice@example.com\r\nTo: bob@example.com\r\nSubject: ODF Packet\r\nDate: Tue, 01 Dec 2026 10:00:00 +0000\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"B\"\r\n\r\n--B\r\nContent-Type: text/plain\r\n\r\nAttached ODF files.\r\n--B\r\nContent-Type: application/octet-stream; name=\"board-minutes.odt\"\r\nContent-Disposition: attachment; filename=\"board-minutes.odt\"\r\nContent-Transfer-Encoding: base64\r\n\r\n{b64_odt}\r\n--B\r\nContent-Type: application/vnd.oasis.opendocument.spreadsheet\r\nContent-Disposition: attachment; filename=\"budget-noext\"\r\nContent-Transfer-Encoding: base64\r\n\r\n{b64_ods}\r\n--B--\r\n"
    );
    let emlx = format!("{}\n{}", raw_msg.len(), raw_msg);
    std::fs::write(mbox.join("42.emlx"), emlx).unwrap();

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

    for needle in [
        "Board Minutes Quorum Confirmed",
        "Extensionless Mail Calc Figure",
    ] {
        let hits = catalog.search(&SearchQuery::new(needle)).unwrap();
        assert_eq!(hits.len(), 1, "missing mail attachment hit for {needle}");
        let peek = catalog
            .peek(&PeekRequest::new(&hits[0].locator).with_max_chars(4000))
            .unwrap();
        assert!(
            peek.excerpts.iter().any(|e| e.kind == "document_text"),
            "{peek:?}"
        );
        assert!(
            peek.excerpts.iter().any(|e| e.kind == "locator_summary"),
            "{peek:?}"
        );
    }

    // 3. iCloud Drive evicted `.odt` placeholder stays cloud_only (`locator_summary`).
    let icloud = tmp.path().join("iCloud");
    std::fs::create_dir(&icloud).unwrap();
    std::fs::write(icloud.join(".proposal.odt.icloud"), b"placeholder").unwrap();
    catalog
        .register_source(
            SourceKind::IcloudDrive,
            icloud.to_str().unwrap(),
            Some("icloud"),
        )
        .unwrap();
    let icloud_report = catalog
        .sync_source("icloud", &InterpreterSuite::native())
        .unwrap();
    assert_eq!(icloud_report.indexed, 1);
    assert!(icloud_report.errors.is_empty(), "{icloud_report:?}");
    let icloud_hits = catalog.search(&SearchQuery::new("proposal.odt")).unwrap();
    assert_eq!(icloud_hits.len(), 1);
    assert_eq!(icloud_hits[0].interpretation_kind, "locator_summary");
}
