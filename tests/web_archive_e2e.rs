//! End-to-end tests for pure-Rust saved web page and archive Interpreters
//! (`.html`, `.htm`, `.mhtml`, `.mht`, Safari `.webarchive`, ADR 0031).

use base64::Engine;
use everyindex::catalog::{Catalog, MediaFilter, PeekRequest, SearchQuery};
use everyindex::connector::{DocumentFormat, SourceKind};
use everyindex::interpreter::document::detect_for_text_item;
use everyindex::interpreter::{DocumentInterpreter, InterpreterSuite};
use rusqlite::Connection;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use tempfile::TempDir;

fn build_webarchive_dict(
    html: &[u8],
    mime: &str,
    encoding: &str,
    url: &str,
    subframes: Vec<plist::Value>,
) -> plist::Value {
    let mut main = plist::Dictionary::new();
    main.insert("WebResourceData".into(), plist::Value::Data(html.to_vec()));
    main.insert(
        "WebResourceMIMEType".into(),
        plist::Value::String(mime.into()),
    );
    main.insert(
        "WebResourceTextEncodingName".into(),
        plist::Value::String(encoding.into()),
    );
    main.insert("WebResourceURL".into(), plist::Value::String(url.into()));

    let mut root = plist::Dictionary::new();
    root.insert("WebMainResource".into(), plist::Value::Dictionary(main));
    if !subframes.is_empty() {
        root.insert("WebSubframeArchives".into(), plist::Value::Array(subframes));
    }
    plist::Value::Dictionary(root)
}

fn write_binary_plist(path: &Path, val: &plist::Value) {
    let mut buf = Vec::new();
    plist::to_writer_binary(&mut buf, val).unwrap();
    fs::write(path, buf).unwrap();
}

fn write_xml_plist(path: &Path, val: &plist::Value) {
    let mut buf = Vec::new();
    plist::to_writer_xml(&mut buf, val).unwrap();
    fs::write(path, buf).unwrap();
}

#[test]
fn html_mhtml_and_webarchive_sync_search_peek_and_filter_by_format() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path().join("saved_pages");
    fs::create_dir(&root).unwrap();

    // 1. Saved HTML5 page (SingleFile-style giant data URI attribute, scripts/styles/SVG/noscript,
    //    HTML5 entities, metadata, canonical URL, table).
    let giant_data_uri = "A".repeat(128 * 1024);
    let html_page = format!(
        r#"<!DOCTYPE html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <title>Off-Grid Cabin Wiring &amp; Inverters &#151; Field Manual</title>
  <meta name="author" content="Elena Vance">
  <meta name="keywords" content="solar, lithium, inverter">
  <meta name="description" content="Practical sizing notes for 48V battery banks">
  <link rel="canonical" href="https://example.org/manual/offgrid-wiring">
  <style>.hero {{ background: url(data:image/png;base64,AAA); }} /* <p>STYLE_LEAK</p> */</style>
  <script>
    if (voltage < 48 && current > 10) {{
      const tpl = "<p>SCRIPT_LEAK_TOKEN</p>";
    }}
  </script>
</head>
<body>
  <article>
    <h1>Battery Bank Sizing</h1>
    <img src="data:image/png;base64,{giant_data_uri}" alt="diagram">
    <svg viewBox="0 0 100 100"><g><rect width="50"><text>SVG_LEAK_TOKEN</text></g></svg>
    <noscript><p>NOSCRIPT_LEAK_TOKEN</p></noscript>
    <template><p>TEMPLATE_LEAK_TOKEN</p></template>
    <p title="a > b">Use 4/0 AWG copper cable &mdash; keep voltage drop below 2%.</p>
    <table>
      <tr><th>Component</th><th>Spec</th></tr>
      <tr><td>Inverter</td><td>6kW split-phase</td></tr>
    </table>
  </article>
</body>
</html>"#
    );
    fs::write(root.join("wiring.html"), html_page).unwrap();

    // 2. `.htm` with Windows-1252 `<meta charset>` and OpenGraph fallback metadata.
    let mut htm_bytes = b"<html><head><meta http-equiv=\"Content-Type\" content=\"text/html; charset=windows-1252\"><meta property=\"og:title\" content=\"Caf\xe9 Roasters\"><meta property=\"og:description\" content=\"Single-origin beans\"></head><body><p>Freshly roasted espresso \x97 daily batch.</p></body></html>".to_vec();
    let _ = &mut htm_bytes;
    fs::write(root.join("roasters.htm"), htm_bytes).unwrap();

    // 3. RFC 2557 `.mhtml` with leading UTF-8 BOM, `start="<root@example>"` pointing to the
    //    second part, `Content-Location: cid:...` on root part (must fall back to outer HTTP
    //    `Snapshot-Content-Location`!), and quoted-printable transfer encoding.
    let mhtml = concat!(
        "\u{feff}",
        "MIME-Version: 1.0\r\n",
        "Subject: Fallback MHTML Subject\r\n",
        "Snapshot-Content-Location: https://archive.example.org/articles/geothermal\r\n",
        "Content-Type: multipart/related; boundary=\"MHTML-BOUND\"; start=\"<root@example>\"\r\n",
        "\r\n",
        "--MHTML-BOUND\r\n",
        "Content-Type: text/html; charset=utf-8\r\n",
        "Content-ID: <sidebar@example>\r\n",
        "\r\n",
        "<html><body><p>NON_ROOT_SIDEBAR_PART</p></body></html>\r\n",
        "--MHTML-BOUND\r\n",
        "Content-Type: text/html; charset=utf-8\r\n",
        "Content-ID: <root@example>\r\n",
        "Content-Location: cid:frame-1@mhtml.blink\r\n",
        "Content-Transfer-Encoding: quoted-printable\r\n",
        "\r\n",
        "<html><head><title>Geothermal Loop Depth</title></head><body><p>Horizontal slinky=\r\n loops reach 2=20meters below frost line.</p></body></html>\r\n",
        "--MHTML-BOUND--\r\n"
    );
    fs::write(root.join("geothermal.mhtml"), mhtml).unwrap();

    // 4. Safari binary `.webarchive` with nested `WebSubframeArchives` iframe text.
    let subframe = build_webarchive_dict(
        b"<html><body><p>Embedded iframe warranty addendum: ten-year coverage.</p></body></html>",
        "text/html",
        "UTF-8",
        "https://cdn.example.org/embed/warranty",
        vec![],
    );
    let main_webarchive = build_webarchive_dict(
        b"<!DOCTYPE html><html><head><title>Heat Pump Sizing Guide</title></head><body><h1>Cold Climate COP</h1><p>Maintains rated capacity down to minus fifteen Celsius.</p></body></html>",
        "text/html",
        "UTF-8",
        "https://safari.example.org/guides/heat-pump",
        vec![subframe],
    );
    write_binary_plist(&root.join("heat_pump.webarchive"), &main_webarchive);

    let db = tmp.path().join("catalog.sqlite");
    let mut catalog = Catalog::open(&db).unwrap();
    catalog
        .register_source(SourceKind::LocalFolder, root.to_str().unwrap(), Some("web"))
        .unwrap();
    let report = catalog
        .sync_source("web", &InterpreterSuite::native())
        .unwrap();
    assert_eq!(report.indexed, 4, "{report:?}");
    assert!(report.errors.is_empty(), "{report:?}");

    // Idle Sync must be a strict no-op.
    let idle = catalog
        .sync_source("web", &InterpreterSuite::native())
        .unwrap();
    assert_eq!(idle.indexed, 0);
    assert_eq!(idle.updated, 0);

    // Verify HTML search, Peek metadata, table formatting, and noise suppression.
    let html_hits = catalog
        .search(
            &SearchQuery::new("split-phase inverter").with_media_filter(MediaFilter {
                formats: vec!["html".into()],
                ..Default::default()
            }),
        )
        .unwrap();
    assert_eq!(html_hits.len(), 1);
    assert_eq!(html_hits[0].relative_path, "wiring.html");
    let html_peek = catalog
        .peek(&PeekRequest::new(&html_hits[0].locator).with_max_chars(4000))
        .unwrap();
    let html_text = &html_peek.excerpts[0].text;
    assert!(
        html_text.contains("Title: Off-Grid Cabin Wiring & Inverters — Field Manual"),
        "{html_text}"
    );
    assert!(
        html_text.contains("URL: https://example.org/manual/offgrid-wiring"),
        "{html_text}"
    );
    assert!(html_text.contains("Author: Elena Vance"), "{html_text}");
    assert!(
        html_text.contains("Use 4/0 AWG copper cable — keep voltage drop below 2%."),
        "{html_text}"
    );
    assert!(
        html_text.contains("Inverter\t6kW split-phase"),
        "{html_text}"
    );
    for banned in [
        "SCRIPT_LEAK_TOKEN",
        "STYLE_LEAK",
        "SVG_LEAK_TOKEN",
        "NOSCRIPT_LEAK_TOKEN",
        "TEMPLATE_LEAK_TOKEN",
        "AAAAAAAAAAAA",
    ] {
        assert!(
            !html_text.contains(banned),
            "leaked {banned} in {html_text}"
        );
    }

    // Verify `.htm` folds under `format:html` (as well as `format:htm`), Windows-1252 decoding,
    // and OpenGraph metadata fallback.
    let htm_hits = catalog
        .search(
            &SearchQuery::new("roasters espresso").with_media_filter(MediaFilter {
                formats: vec!["html".into()],
                ..Default::default()
            }),
        )
        .unwrap();
    assert_eq!(htm_hits.len(), 1);
    assert_eq!(htm_hits[0].relative_path, "roasters.htm");
    let htm_alias_hits = catalog
        .search(
            &SearchQuery::new("roasters espresso").with_media_filter(MediaFilter {
                formats: vec!["htm".into()],
                ..Default::default()
            }),
        )
        .unwrap();
    assert_eq!(htm_alias_hits.len(), 1);
    let htm_peek = catalog
        .peek(&PeekRequest::new(&htm_hits[0].locator).with_max_chars(4000))
        .unwrap();
    assert!(
        htm_peek.excerpts[0].text.contains("Title: Café Roasters"),
        "{}",
        htm_peek.excerpts[0].text
    );
    assert!(
        htm_peek.excerpts[0]
            .text
            .contains("Freshly roasted espresso — daily batch."),
        "{}",
        htm_peek.excerpts[0].text
    );

    // Verify `.mhtml` start-CID selection, quoted-printable decoding, and URL metadata.
    let mhtml_hits = catalog
        .search(
            &SearchQuery::new("slinky frost line").with_media_filter(MediaFilter {
                formats: vec!["mhtml".into()],
                ..Default::default()
            }),
        )
        .unwrap();
    assert_eq!(mhtml_hits.len(), 1);
    let mhtml_peek = catalog
        .peek(&PeekRequest::new(&mhtml_hits[0].locator).with_max_chars(4000))
        .unwrap();
    let mhtml_text = &mhtml_peek.excerpts[0].text;
    assert!(
        mhtml_text.contains("Title: Geothermal Loop Depth"),
        "{mhtml_text}"
    );
    assert!(
        mhtml_text.contains("URL: https://archive.example.org/articles/geothermal"),
        "{mhtml_text}"
    );
    assert!(
        mhtml_text.contains("Horizontal slinky loops reach 2 meters below frost line."),
        "{mhtml_text}"
    );
    assert!(
        !mhtml_text.contains("NON_ROOT_SIDEBAR_PART"),
        "{mhtml_text}"
    );

    // Verify Safari `.webarchive` main resource + URL + nested iframe subframe text.
    let wa_hits = catalog
        .search(
            &SearchQuery::new("ten-year coverage").with_media_filter(MediaFilter {
                formats: vec!["webarchive".into()],
                ..Default::default()
            }),
        )
        .unwrap();
    assert_eq!(wa_hits.len(), 1);
    assert_eq!(wa_hits[0].relative_path, "heat_pump.webarchive");
    let wa_peek = catalog
        .peek(&PeekRequest::new(&wa_hits[0].locator).with_max_chars(4000))
        .unwrap();
    let wa_text = &wa_peek.excerpts[0].text;
    assert!(
        wa_text.contains("Title: Heat Pump Sizing Guide"),
        "{wa_text}"
    );
    assert!(
        wa_text.contains("URL: https://safari.example.org/guides/heat-pump"),
        "{wa_text}"
    );
    assert!(
        wa_text.contains("Maintains rated capacity down to minus fifteen Celsius."),
        "{wa_text}"
    );
    assert!(
        wa_text.contains("Embedded iframe warranty addendum: ten-year coverage."),
        "{wa_text}"
    );
}

#[test]
fn rejects_corrupt_archives_and_sniffs_extensionless_web_formats_safely() {
    let tmp = TempDir::new().unwrap();
    let interp = DocumentInterpreter::new();

    // 1. Corrupt / HTML-less MHTML fails closed.
    let bad_mhtml = tmp.path().join("garbage.mhtml");
    fs::write(&bad_mhtml, b"not a mime message at all").unwrap();
    assert!(
        interp
            .extract_text(&bad_mhtml, DocumentFormat::Mhtml)
            .is_err()
    );

    let no_html_mhtml = tmp.path().join("only_css.mht");
    fs::write(
        &no_html_mhtml,
        "MIME-Version: 1.0\r\nContent-Type: multipart/related; boundary=\"B\"\r\n\r\n--B\r\nContent-Type: text/css\r\n\r\nbody { color: blue; }\r\n--B--\r\n",
    )
    .unwrap();
    assert!(
        interp
            .extract_text(&no_html_mhtml, DocumentFormat::Mhtml)
            .is_err()
    );

    // 2. Corrupt plist and binary-image WebMainResource fail closed.
    let bad_wa = tmp.path().join("broken.webarchive");
    fs::write(&bad_wa, b"not a plist").unwrap();
    assert!(
        interp
            .extract_text(&bad_wa, DocumentFormat::WebArchive)
            .is_err()
    );

    let img_wa = tmp.path().join("image_only.webarchive");
    let img_dict = build_webarchive_dict(
        b"\x89PNG\r\n\x1a\n",
        "image/png",
        "UTF-8",
        "https://example.org/pic.png",
        vec![],
    );
    write_binary_plist(&img_wa, &img_dict);
    assert!(
        interp
            .extract_text(&img_wa, DocumentFormat::WebArchive)
            .is_err()
    );

    // 3. Valid XML-format `.webarchive` with `text/plain` main resource works too.
    let xml_wa = tmp.path().join("plain_xml.webarchive");
    let plain_dict = build_webarchive_dict(
        b"Plain archived notes line one.",
        "text/plain",
        "UTF-8",
        "https://example.org/notes.txt",
        vec![],
    );
    write_xml_plist(&xml_wa, &plain_dict);
    let plain_text = interp
        .extract_text(&xml_wa, DocumentFormat::WebArchive)
        .unwrap();
    assert!(
        plain_text.contains("URL: https://example.org/notes.txt"),
        "{plain_text}"
    );
    assert!(
        plain_text.contains("Plain archived notes line one."),
        "{plain_text}"
    );

    // 4. Extensionless sniffing for HTML (including Mark-of-the-Web leading comment), MHTML,
    //    binary WebArchive, and XML WebArchive.
    let no_ext_html = tmp.path().join("saved_html");
    fs::write(
        &no_ext_html,
        "<!-- saved from url=(0022)https://example.org -->\n<!DOCTYPE html><html><body><p>hi</p></body></html>",
    )
    .unwrap();
    assert_eq!(
        detect_for_text_item(&no_ext_html),
        Some(DocumentFormat::Html)
    );

    // Boundary-count bomb in MHTML must be rejected before mailparse explodes.
    let bomb_mhtml = tmp.path().join("bomb.mhtml");
    let mut bomb =
        String::from("MIME-Version: 1.0\r\nContent-Type: multipart/related; boundary=x\r\n\r\n");
    for _ in 0..5000 {
        bomb.push_str("--x\n\n");
    }
    bomb.push_str("--x--\n");
    fs::write(&bomb_mhtml, bomb).unwrap();
    assert!(
        interp
            .extract_text(&bomb_mhtml, DocumentFormat::Mhtml)
            .is_err()
    );

    let no_ext_mhtml = tmp.path().join("saved_mhtml");
    fs::write(
        &no_ext_mhtml,
        "MIME-Version: 1.0\r\nContent-Type: multipart/related; boundary=\"B\"\r\n\r\n--B\r\nContent-Type: text/html\r\n\r\n<p>hi</p>\r\n--B--\r\n",
    )
    .unwrap();
    assert_eq!(
        detect_for_text_item(&no_ext_mhtml),
        Some(DocumentFormat::Mhtml)
    );

    let no_ext_bplist_wa = tmp.path().join("saved_bplist_wa");
    let html_dict = build_webarchive_dict(
        b"<p>hi</p>",
        "text/html",
        "UTF-8",
        "https://example.org/",
        vec![],
    );
    write_binary_plist(&no_ext_bplist_wa, &html_dict);
    assert_eq!(
        detect_for_text_item(&no_ext_bplist_wa),
        Some(DocumentFormat::WebArchive)
    );

    let no_ext_xml_wa = tmp.path().join("saved_xml_wa");
    write_xml_plist(&no_ext_xml_wa, &html_dict);
    assert_eq!(
        detect_for_text_item(&no_ext_xml_wa),
        Some(DocumentFormat::WebArchive)
    );

    // 5. Negative sniffing: explicit `.txt`/`.md`, generic `bplist00` containing `"WebMainResource"`
    //    only inside a value (not a top-level key), and prose mentioning MHTML terms.
    let literal_txt = tmp.path().join("sample.txt");
    fs::copy(&no_ext_html, &literal_txt).unwrap();
    assert_eq!(detect_for_text_item(&literal_txt), None);

    let generic_plist = tmp.path().join("prefs_noext");
    let mut prefs = plist::Dictionary::new();
    prefs.insert(
        "Note".into(),
        plist::Value::String("Discusses WebMainResource".into()),
    );
    write_binary_plist(&generic_plist, &plist::Value::Dictionary(prefs));
    assert_eq!(detect_for_text_item(&generic_plist), None);

    let prose_file = tmp.path().join("notes_noext");
    fs::write(
        &prose_file,
        "RFC 2557 discusses MIME-Version: 1.0 and multipart/related packaging.\n\nSecond paragraph.",
    )
    .unwrap();
    assert_eq!(detect_for_text_item(&prose_file), None);
}

#[test]
fn mail_keeps_inline_html_bodies_deduped_while_indexing_html_and_webarchive_attachments_and_rclone()
{
    let tmp = TempDir::new().unwrap();

    // 1. Apple Mail: inline `text/html` body MUST NOT create a duplicate `attachment.html` Item,
    //    while explicit `.html` attachment and `.webarchive` attachment DO index cleanly.
    let mail_root = tmp.path().join("mail");
    let mbox = mail_root.join("V10/INBOX.mbox/Messages");
    fs::create_dir_all(&mbox).unwrap();

    let attached_html = b"<html><head><title>Saved Receipt</title></head><body><p>Attached HTML Invoice #9921</p></body></html>";
    let wa_path = tmp.path().join("clip.webarchive");
    let wa_dict = build_webarchive_dict(
        b"<html><head><title>Safari Clip</title></head><body><p>Attached Safari WebArchive Article</p></body></html>",
        "text/html",
        "UTF-8",
        "https://clip.example.org/story",
        vec![],
    );
    write_binary_plist(&wa_path, &wa_dict);

    let b64_html = base64::engine::general_purpose::STANDARD.encode(attached_html);
    let b64_wa = base64::engine::general_purpose::STANDARD.encode(fs::read(&wa_path).unwrap());

    let raw_msg = format!(
        "From: alice@example.com\r\nTo: bob@example.com\r\nSubject: Web Clips\r\nDate: Tue, 01 Dec 2026 10:00:00 +0000\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"MIX\"\r\n\r\n--MIX\r\nContent-Type: multipart/alternative; boundary=\"ALT\"\r\n\r\n--ALT\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nPlain email body text.\r\n--ALT\r\nContent-Type: text/html; charset=utf-8; name=\"body.html\"\r\nContent-Disposition: inline; filename=\"body.html\"\r\n\r\n<html><body><p>Inline HTML email body text.</p></body></html>\r\n--ALT--\r\n--MIX\r\nContent-Type: multipart/related; boundary=\"TRUNC\"\r\n\r\ntruncated container body without boundary\r\n--MIX\r\nContent-Type: text/html; name=\"receipt.html\"\r\nContent-Disposition: attachment; filename=\"receipt.html\"\r\nContent-Transfer-Encoding: base64\r\n\r\n{b64_html}\r\n--MIX\r\nContent-Type: application/x-webarchive\r\nContent-Disposition: attachment; filename=\"story.webarchive\"\r\nContent-Transfer-Encoding: base64\r\n\r\n{b64_wa}\r\n--MIX--\r\n"
    );
    let emlx = format!("{}\n{}", raw_msg.len(), raw_msg);
    fs::write(mbox.join("7.emlx"), emlx).unwrap();

    let db = tmp.path().join("catalog.sqlite");
    let mut catalog = Catalog::open(&db).unwrap();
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
    // Exactly 3 Items: 1 message + 2 explicit attachments (NO duplicate inline `attachment.html`!).
    assert_eq!(mail_report.indexed, 3, "{mail_report:?}");
    assert!(mail_report.errors.is_empty(), "{mail_report:?}");

    for needle in [
        "Attached HTML Invoice #9921",
        "Attached Safari WebArchive Article",
    ] {
        let hits = catalog.search(&SearchQuery::new(needle)).unwrap();
        assert_eq!(hits.len(), 1, "missing attachment hit for {needle}");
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

    // 2. rclone extensionless `text/html; charset=utf-8` + `application/x-webarchive`.
    let remote_store = tmp.path().join("remote-web");
    fs::create_dir(&remote_store).unwrap();
    let remote_html = remote_store.join("saved-guide");
    fs::write(
        &remote_html,
        "<!DOCTYPE html><html><head><title>Remote HTML Page</title></head><body><script>BAD_JS</script><p>Remote Rclone Web Snapshot</p></body></html>",
    )
    .unwrap();
    let html_size = fs::metadata(&remote_html).unwrap().len();
    let remote_wa = remote_store.join("saved-wa");
    fs::copy(&wa_path, &remote_wa).unwrap();
    let wa_size = fs::metadata(&remote_wa).unwrap().len();

    let fake_rclone = tmp.path().join("fake-rclone");
    let script = format!(
        r#"#!/bin/sh
if [ "$1" = "lsjson" ]; then
  cat <<'JSON'
[
  {{"Path":"saved-guide","Name":"saved-guide","Size":{html_size},"MimeType":"text/html; charset=utf-8","ModTime":"2026-12-01T12:00:00Z","IsDir":false,"Hashes":{{"sha256":"web111"}}}},
  {{"Path":"saved-wa","Name":"saved-wa","Size":{wa_size},"MimeType":"application/x-webarchive","ModTime":"2026-12-01T12:00:00Z","IsDir":false,"Hashes":{{"sha256":"web222"}}}}
]
JSON
  exit 0
fi
if [ "$1" = "copyto" ]; then
  case "$2" in
    *saved-guide) cp "{}" "$3" ;;
    *saved-wa) cp "{}" "$3" ;;
    *) exit 1 ;;
  esac
  exit 0
fi
exit 1
"#,
        remote_html.display(),
        remote_wa.display(),
    );
    fs::write(&fake_rclone, script).unwrap();
    let mut perms = fs::metadata(&fake_rclone).unwrap().permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&fake_rclone, perms).unwrap();

    let mut rc_catalog = Catalog::open(&db).unwrap().with_rclone_bin(&fake_rclone);
    rc_catalog
        .register_rclone_source("gdrive:web", Some("gdrive"))
        .unwrap();
    let rc_report = rc_catalog
        .sync_source("gdrive", &InterpreterSuite::native())
        .unwrap();
    assert_eq!(rc_report.indexed, 2, "{rc_report:?}");
    assert!(rc_report.errors.is_empty(), "{rc_report:?}");

    let rc_hits = rc_catalog
        .search(&SearchQuery::new("Remote Rclone Web Snapshot"))
        .unwrap();
    assert_eq!(rc_hits.len(), 1);
    assert_eq!(rc_hits[0].interpretation_kind, "document_text");

    // Simulate a pre-ADR-0031 legacy rclone text/html row (`kind='text'`, no `document` stage)
    // and verify backfill upgrades it to clean `document_text` and stays idle thereafter.
    {
        let conn = Connection::open(&db).unwrap();
        let item_id: i64 = conn
            .query_row(
                "SELECT id FROM items WHERE relative_path = 'saved-guide'",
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
            "UPDATE interpretations SET kind = 'text', interpreter_name = 'plain_text', interpreter_version = '1.0', content = '<html><script>BAD_JS</script></html>' WHERE item_id = ?1",
            [item_id],
        )
        .unwrap();
    }
    let upgraded = rc_catalog
        .sync_source("gdrive", &InterpreterSuite::native())
        .unwrap();
    assert_eq!(upgraded.updated, 1, "{upgraded:?}");
    assert!(upgraded.errors.is_empty(), "{upgraded:?}");
    let after_idle = rc_catalog
        .sync_source("gdrive", &InterpreterSuite::native())
        .unwrap();
    assert_eq!(after_idle.updated, 0);
    let upgraded_hits = rc_catalog
        .search(&SearchQuery::new("Remote Rclone Web Snapshot"))
        .unwrap();
    assert_eq!(upgraded_hits.len(), 1);
    assert_eq!(upgraded_hits[0].interpretation_kind, "document_text");

    // 3. iCloud Drive evicted `.webarchive` placeholder stays `cloud_only`.
    let icloud = tmp.path().join("iCloud");
    fs::create_dir(&icloud).unwrap();
    fs::write(icloud.join(".article.webarchive.icloud"), b"placeholder").unwrap();
    rc_catalog
        .register_source(
            SourceKind::IcloudDrive,
            icloud.to_str().unwrap(),
            Some("icloud"),
        )
        .unwrap();
    let ic_report = rc_catalog
        .sync_source("icloud", &InterpreterSuite::native())
        .unwrap();
    assert_eq!(ic_report.indexed, 1);
    let ic_hits = rc_catalog
        .search(&SearchQuery::new("article.webarchive"))
        .unwrap();
    assert_eq!(ic_hits.len(), 1);
    assert_eq!(ic_hits[0].interpretation_kind, "locator_summary");
}
