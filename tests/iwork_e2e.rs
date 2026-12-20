//! End-to-end tests for pure-Rust Apple iWork Interpreters (`.pages`, `.numbers`, `.key` — ADR 0034).
mod common;

use everyindex::catalog::Catalog;
use everyindex::connector::{Connector, DocumentFormat, IcloudDriveConnector};
use everyindex::interpreter::InterpreterSuite;
use everyindex::interpreter::document::{DocumentInterpreter, resolve_format_for_text_item};
use everyindex::interpreter::encode_base64;
use flate2::Compression;
use flate2::write::GzEncoder;
use serde_json::Value;
use std::fs::{self, File};
use std::io::{Cursor, Write};
use std::path::Path;
use zip::ZipWriter;
use zip::write::SimpleFileOptions;

fn encode_varint(mut v: u64, out: &mut Vec<u8>) {
    loop {
        let byte = (v & 0x7F) as u8;
        v >>= 7;
        if v == 0 {
            out.push(byte);
            break;
        } else {
            out.push(byte | 0x80);
        }
    }
}

fn pb_varint(field: u32, v: u64, out: &mut Vec<u8>) {
    encode_varint((field as u64) << 3, out);
    encode_varint(v, out);
}

fn pb_bytes(field: u32, data: &[u8], out: &mut Vec<u8>) {
    encode_varint(((field as u64) << 3) | 2, out);
    encode_varint(data.len() as u64, out);
    out.extend_from_slice(data);
}

fn snappy_encode_literals(input: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    encode_varint(input.len() as u64, &mut out);
    let mut pos = 0usize;
    while pos < input.len() {
        let chunk = (input.len() - pos).min(60);
        let tag = ((chunk - 1) as u8) << 2;
        out.push(tag);
        out.extend_from_slice(&input[pos..pos + chunk]);
        pos += chunk;
    }
    out
}

fn wrap_iwa_chunk(uncompressed_proto: &[u8]) -> Vec<u8> {
    let compressed = snappy_encode_literals(uncompressed_proto);
    let len_bytes = (compressed.len() as u32).to_le_bytes();
    let mut out = Vec::with_capacity(4 + compressed.len());
    out.push(0x00);
    out.extend_from_slice(&len_bytes[..3]);
    out.extend_from_slice(&compressed);
    out
}

fn build_iwa_record(id: u64, messages: &[(u32, Vec<u8>)]) -> Vec<u8> {
    let mut archive_info = Vec::new();
    pb_varint(1, id, &mut archive_info);
    for (ty, payload) in messages {
        let mut msg_info = Vec::new();
        pb_varint(1, *ty as u64, &mut msg_info);
        pb_varint(3, payload.len() as u64, &mut msg_info);
        pb_bytes(2, &msg_info, &mut archive_info);
    }
    let mut out = Vec::new();
    encode_varint(archive_info.len() as u64, &mut out);
    out.extend_from_slice(&archive_info);
    for (_, payload) in messages {
        out.extend_from_slice(payload);
    }
    out
}

fn tswp_storage(texts: &[&str]) -> Vec<u8> {
    let mut p = Vec::new();
    for t in texts {
        pb_bytes(3, t.as_bytes(), &mut p);
    }
    p
}

fn tst_string_list(list_type: u64, entries: &[(u32, u32, &str)]) -> Vec<u8> {
    let mut p = Vec::new();
    pb_varint(1, list_type, &mut p);
    pb_varint(2, entries.len() as u64 + 1, &mut p);
    for (key, refcount, text) in entries {
        let mut entry = Vec::new();
        pb_varint(1, *key as u64, &mut entry);
        pb_varint(2, *refcount as u64, &mut entry);
        pb_bytes(3, text.as_bytes(), &mut entry);
        pb_bytes(3, &entry, &mut p);
    }
    p
}

fn write_zip_file(path: &Path, entries: &[(&str, &[u8])]) {
    let file = File::create(path).unwrap();
    let mut writer = ZipWriter::new(file);
    let opts = SimpleFileOptions::default();
    for (name, bytes) in entries {
        writer.start_file(*name, opts).unwrap();
        writer.write_all(bytes).unwrap();
    }
    writer.finish().unwrap();
}

fn build_zip_bytes(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut cursor = Cursor::new(Vec::new());
    {
        let mut writer = ZipWriter::new(&mut cursor);
        let opts = SimpleFileOptions::default();
        for (name, bytes) in entries {
            writer.start_file(*name, opts).unwrap();
            writer.write_all(bytes).unwrap();
        }
        writer.finish().unwrap();
    }
    cursor.into_inner()
}

fn gzip_bytes(raw: &[u8]) -> Vec<u8> {
    let mut enc = GzEncoder::new(Vec::new(), Compression::default());
    enc.write_all(raw).unwrap();
    enc.finish().unwrap()
}

#[test]
fn extracts_modern_pages_numbers_and_keynote_iwa_plus_nested_index_zip_and_iwork09_xml() {
    let tmp = tempfile::tempdir().unwrap();
    let interp = DocumentInterpreter::new();

    // 1. Modern `.pages` (TSWP.StorageArchive + comment + skipped stylesheet)
    let pages_doc_iwa = wrap_iwa_chunk(&build_iwa_record(
        1,
        &[
            (
                2001,
                tswp_storage(&["Annual Strategy Memo\u{FFFC}Zero-cloud roadmap"]),
            ),
            (3056, {
                let mut c = Vec::new();
                pb_bytes(1, b"Margin comment from Austin", &mut c);
                c
            }),
        ],
    ));
    let stylesheet_iwa = wrap_iwa_chunk(&build_iwa_record(
        2,
        &[(2001, tswp_storage(&["STYLESHEET_BOILERPLATE_SKIP"]))],
    ));
    let pages_path = tmp.path().join("strategy.pages");
    write_zip_file(
        &pages_path,
        &[
            (
                "Metadata/BuildVersionHistory.plist",
                b"<plist><array><string>Pages 14.4</string></array></plist>",
            ),
            ("Index/Document.iwa", &pages_doc_iwa),
            ("Index/DocumentStylesheet.iwa", &stylesheet_iwa),
        ],
    );
    let pages_text = interp
        .extract_text(&pages_path, DocumentFormat::Pages)
        .unwrap();
    assert!(pages_text.contains("Annual Strategy Memo"), "{pages_text}");
    assert!(pages_text.contains("Zero-cloud roadmap"), "{pages_text}");
    assert!(
        pages_text.contains("Margin comment from Austin"),
        "{pages_text}"
    );
    assert!(
        !pages_text.contains("STYLESHEET_BOILERPLATE_SKIP"),
        "{pages_text}"
    );

    // 2. Modern `.numbers` (SheetArchive + TableModelArchive + TableDataList + TableDataListSegment)
    let mut sheet = Vec::new();
    pb_bytes(1, b"Expenses 2026", &mut sheet);
    let mut tmodel = Vec::new();
    pb_bytes(8, b"Hardware Ledger", &mut tmodel);
    let num_doc_iwa = wrap_iwa_chunk(&build_iwa_record(1, &[(2, sheet), (6001, tmodel)]));
    let datalist_iwa = wrap_iwa_chunk(&build_iwa_record(
        2,
        &[
            (
                6005,
                tst_string_list(1, &[(1, 1, "Mac Studio"), (2, 0, "DELETED_ROW_STRING")]),
            ),
            (6011, tst_string_list(1, &[(3, 2, "NVMe Enclosure")])),
            (6005, tst_string_list(2, &[(1, 1, "FORMAT_METADATA_SKIP")])),
        ],
    ));
    let numbers_path = tmp.path().join("ledger.numbers");
    write_zip_file(
        &numbers_path,
        &[
            (
                "Metadata/BuildVersionHistory.plist",
                b"<plist><array><string>Numbers 14.4</string></array></plist>",
            ),
            ("Index/Document.iwa", &num_doc_iwa),
            ("Index/Tables/DataList-1.iwa", &datalist_iwa),
        ],
    );
    let num_text = interp
        .extract_text(&numbers_path, DocumentFormat::Numbers)
        .unwrap();
    assert!(num_text.contains("Expenses 2026"), "{num_text}");
    assert!(num_text.contains("Hardware Ledger"), "{num_text}");
    assert!(num_text.contains("Mac Studio"), "{num_text}");
    assert!(num_text.contains("NVMe Enclosure"), "{num_text}");
    assert!(!num_text.contains("DELETED_ROW_STRING"), "{num_text}");
    assert!(!num_text.contains("FORMAT_METADATA_SKIP"), "{num_text}");

    // 3. Modern `.key` (natural slide order Slide-2 before Slide-10, skipping MasterSlide)
    let slide2 = wrap_iwa_chunk(&build_iwa_record(
        2,
        &[(2005, tswp_storage(&["Slide Two: Architecture"]))],
    ));
    let slide10 = wrap_iwa_chunk(&build_iwa_record(
        10,
        &[(2001, tswp_storage(&["Slide Ten: Benchmarks"]))],
    ));
    let master = wrap_iwa_chunk(&build_iwa_record(
        99,
        &[(2001, tswp_storage(&["MASTER_PLACEHOLDER_TEXT"]))],
    ));
    let key_path = tmp.path().join("deck.key");
    write_zip_file(
        &key_path,
        &[
            (
                "Metadata/BuildVersionHistory.plist",
                b"<plist><array><string>Keynote 14.4</string></array></plist>",
            ),
            ("Index/Slide-10.iwa", &slide10),
            ("Index/Slide-2.iwa", &slide2),
            ("Index/MasterSlide-1.iwa", &master),
        ],
    );
    let key_text = interp
        .extract_text(&key_path, DocumentFormat::Keynote)
        .unwrap();
    let p2 = key_text.find("Slide Two: Architecture").unwrap();
    let p10 = key_text.find("Slide Ten: Benchmarks").unwrap();
    assert!(p2 < p10, "expected Slide-2 before Slide-10: {key_text}");
    assert!(!key_text.contains("MASTER_PLACEHOLDER_TEXT"), "{key_text}");

    // 4. Early iWork 5.0–5.1 nested `Index.zip` container (both `Index/Document.iwa` and root `Document.iwa`)
    let inner_zip = build_zip_bytes(&[("Index/Document.iwa", &pages_doc_iwa)]);
    let nested_pages = tmp.path().join("legacy_5_0.pages");
    write_zip_file(&nested_pages, &[("Index.zip", &inner_zip)]);
    let nested_text = interp
        .extract_text(&nested_pages, DocumentFormat::Pages)
        .unwrap();
    assert!(
        nested_text.contains("Annual Strategy Memo"),
        "{nested_text}"
    );

    let root_inner_zip = build_zip_bytes(&[("Document.iwa", &pages_doc_iwa)]);
    let nested_root_pages = tmp.path().join("legacy_5_0_root.pages");
    write_zip_file(&nested_root_pages, &[("Index.zip", &root_inner_zip)]);
    let nested_root_text = interp
        .extract_text(&nested_root_pages, DocumentFormat::Pages)
        .unwrap();
    assert!(
        nested_root_text.contains("Annual Strategy Memo"),
        "{nested_root_text}"
    );

    // 5. Legacy iWork '09 gzipped XML (`.pages`, `.numbers`, `.key`), including `<sf:crbr/>`,
    //    `<sf:footnote>`, `sfa:s`, and skipping `SFTCellStyle-74` style IDs.
    let pages09_xml = br#"<?xml version="1.0"?>
        <sl:document xmlns:sl="http://developer.apple.com/namespaces/sl" xmlns:sf="http://developer.apple.com/namespaces/sf">
          <sl:main-body><sf:text-body><sf:p>iWork 09 Pages &amp; Notes<sf:crbr/>Second line</sf:p><sf:footnote>Footnote alpha</sf:footnote></sf:text-body></sl:main-body>
        </sl:document>"#;
    let pages09 = tmp.path().join("old.pages");
    write_zip_file(&pages09, &[("index.xml.gz", &gzip_bytes(pages09_xml))]);
    let p09_text = interp
        .extract_text(&pages09, DocumentFormat::Pages)
        .unwrap();
    assert!(p09_text.contains("iWork 09 Pages & Notes"), "{p09_text}");
    assert!(p09_text.contains("Second line"), "{p09_text}");
    assert!(p09_text.contains("Footnote alpha"), "{p09_text}");

    let numbers09_xml = br#"<?xml version="1.0"?>
        <ls:document xmlns:ls="http://developer.apple.com/namespaces/ls" xmlns:sf="http://developer.apple.com/namespaces/sf" xmlns:sfa="http://developer.apple.com/namespaces/sfa">
          <ls:workspace sf:name="Q1 Sheet"><sf:tabular-model sf:name="Invoices"><sf:t sf:s="Solar Panel"/><sf:t sf:s="SFTCellStyle-74"/><sf:ct sfa:s="Battery Pack"/></sf:tabular-model></ls:workspace>
        </ls:document>"#;
    let numbers09 = tmp.path().join("old.numbers");
    write_zip_file(&numbers09, &[("index.xml", numbers09_xml)]);
    let n09_text = interp
        .extract_text(&numbers09, DocumentFormat::Numbers)
        .unwrap();
    assert!(n09_text.contains("Q1 Sheet"), "{n09_text}");
    assert!(n09_text.contains("Invoices"), "{n09_text}");
    assert!(n09_text.contains("Solar Panel"), "{n09_text}");
    assert!(n09_text.contains("Battery Pack"), "{n09_text}");
    assert!(!n09_text.contains("SFTCellStyle-74"), "{n09_text}");

    let key09_apxl = br#"<?xml version="1.0"?>
        <key:presentation xmlns:key="http://developer.apple.com/namespaces/keynote2" xmlns:sf="http://developer.apple.com/namespaces/sf">
          <key:slide><sf:p>Keynote 09 Launch Slide</sf:p></key:slide>
        </key:presentation>"#;
    let key09 = tmp.path().join("old.key");
    write_zip_file(&key09, &[("index.apxl.gz", &gzip_bytes(key09_apxl))]);
    let k09_text = interp
        .extract_text(&key09, DocumentFormat::Keynote)
        .unwrap();
    assert!(k09_text.contains("Keynote 09 Launch Slide"), "{k09_text}");
}

#[test]
fn cli_sync_search_format_aliases_peek_and_pem_key_skip() {
    let tmp = tempfile::tempdir().unwrap();
    let docs_dir = tmp.path().join("docs");
    fs::create_dir(&docs_dir).unwrap();

    let pages_iwa = wrap_iwa_chunk(&build_iwa_record(
        1,
        &[(2001, tswp_storage(&["Boreal cabin renovation checklist"]))],
    ));
    write_zip_file(
        &docs_dir.join("cabin.pages"),
        &[("Index/Document.iwa", &pages_iwa)],
    );

    let key_iwa = wrap_iwa_chunk(&build_iwa_record(
        1,
        &[(2001, tswp_storage(&["Quarterly board keynote roadmap"]))],
    ));
    write_zip_file(
        &docs_dir.join("board.key"),
        &[("Index/Slide-1.iwa", &key_iwa)],
    );

    let mut sheet = Vec::new();
    pb_bytes(1, b"Cashflow", &mut sheet);
    let num_iwa = wrap_iwa_chunk(&build_iwa_record(
        1,
        &[
            (2, sheet),
            (
                6005,
                tst_string_list(1, &[(1, 1, "Annual hosting invoice")]),
            ),
        ],
    ));
    write_zip_file(
        &docs_dir.join("budget.numbers"),
        &[("Index/Document.iwa", &num_iwa)],
    );

    // PEM private key with `.key` extension (including OpenSSL Bag Attributes header) must be
    // silently skipped by LocalFolderConnector!
    fs::write(
        docs_dir.join("server.key"),
        "Bag Attributes\n    friendlyName: web\n-----BEGIN PRIVATE KEY-----\nMIIEvQIBADANBgkqhkiG9w0BAQEFAASCBKcw\n-----END PRIVATE KEY-----\n",
    )
    .unwrap();

    let catalog = tmp.path().join("catalog.sqlite");
    let run = |args: &[&str]| {
        let out = common::eidx_bin()
            .arg("--catalog")
            .arg(&catalog)
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "eidx {:?} failed:\nstdout: {}\nstderr: {}",
            args,
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        out
    };

    run(&[
        "source",
        "add",
        "--name",
        "docs",
        docs_dir.to_str().unwrap(),
    ]);
    let sync1 = run(&["--json", "sync"]);
    let sync1_json: Value = serde_json::from_slice(&sync1.stdout).unwrap();
    assert_eq!(sync1_json[0]["indexed"], 3, "{sync1_json}");
    assert_eq!(
        sync1_json[0]["errors"].as_array().unwrap().len(),
        0,
        "PEM server.key must not produce a Sync error: {sync1_json}"
    );

    // Search with `--format pages` and verify `eidx peek`
    let s_pages = run(&["--json", "search", "--format", "pages", "renovation"]);
    let hits_p: Value = serde_json::from_slice(&s_pages.stdout).unwrap();
    assert_eq!(hits_p.as_array().unwrap().len(), 1, "{hits_p}");
    assert_eq!(hits_p[0]["relative_path"], "cabin.pages");
    let pages_loc = hits_p[0]["locator"].as_str().unwrap();
    let peek_p = run(&["--json", "peek", "--", pages_loc]);
    let peek_json: Value = serde_json::from_slice(&peek_p.stdout).unwrap();
    assert!(
        peek_json["excerpts"][0]["text"]
            .as_str()
            .unwrap()
            .contains("Boreal cabin renovation checklist"),
        "{peek_json}"
    );

    // Search with `--format numbers`
    let s_num = run(&["--json", "search", "--format", "numbers", "hosting invoice"]);
    let hits_n: Value = serde_json::from_slice(&s_num.stdout).unwrap();
    assert_eq!(hits_n.as_array().unwrap().len(), 1, "{hits_n}");
    assert_eq!(hits_n[0]["relative_path"], "budget.numbers");

    // Search with `--format keynote` (alias for `key`) AND `--format key`
    for fmt in ["key", "keynote"] {
        let s_key = run(&["--json", "search", "--format", fmt, "board keynote"]);
        let hits_k: Value = serde_json::from_slice(&s_key.stdout).unwrap();
        assert_eq!(hits_k.as_array().unwrap().len(), 1, "{fmt}: {hits_k}");
        assert_eq!(hits_k[0]["relative_path"], "board.key");
    }

    // Idle Sync skips all items cleanly.
    let sync2 = run(&["--json", "sync"]);
    let sync2_json: Value = serde_json::from_slice(&sync2.stdout).unwrap();
    assert_eq!(sync2_json[0]["indexed"], 0, "{sync2_json}");
    assert_eq!(sync2_json[0]["skipped"], 3, "{sync2_json}");
}

#[test]
fn iwork_sniffing_and_fail_closed_security_boundaries() {
    let tmp = tempfile::tempdir().unwrap();
    let interp = DocumentInterpreter::new();

    // Extensionless sniffing for Pages, Numbers, Keynote, and never sniffing `.txt`.
    let dummy_iwa = wrap_iwa_chunk(&build_iwa_record(1, &[(2001, tswp_storage(&["hi"]))]));
    let extless_pages = tmp.path().join("no_ext_pages");
    write_zip_file(
        &extless_pages,
        &[
            (
                "Metadata/BuildVersionHistory.plist",
                b"<plist><array><string>Pages 14.4</string></array></plist>",
            ),
            ("Index/Document.iwa", &dummy_iwa),
        ],
    );
    assert_eq!(
        resolve_format_for_text_item(&extless_pages, None),
        Some(DocumentFormat::Pages)
    );

    let extless_num = tmp.path().join("no_ext_numbers");
    write_zip_file(
        &extless_num,
        &[
            ("Index/Document.iwa", &dummy_iwa),
            ("Index/CalculationEngine.iwa", &dummy_iwa),
        ],
    );
    assert_eq!(
        resolve_format_for_text_item(&extless_num, None),
        Some(DocumentFormat::Numbers)
    );

    let extless_key = tmp.path().join("no_ext_key");
    write_zip_file(&extless_key, &[("Index/Slide-1.iwa", &dummy_iwa)]);
    assert_eq!(
        resolve_format_for_text_item(&extless_key, None),
        Some(DocumentFormat::Keynote)
    );

    let txt_disguise = tmp.path().join("archive.txt");
    write_zip_file(&txt_disguise, &[("Index/Document.iwa", &dummy_iwa)]);
    assert_eq!(resolve_format_for_text_item(&txt_disguise, None), None);

    // Valid empty iWork document returns Ok("").
    let empty_iwa = wrap_iwa_chunk(&build_iwa_record(1, &[(2001, tswp_storage(&[""]))]));
    let empty_pages = tmp.path().join("blank.pages");
    write_zip_file(&empty_pages, &[("Index/Document.iwa", &empty_iwa)]);
    assert_eq!(
        interp
            .extract_text(&empty_pages, DocumentFormat::Pages)
            .unwrap(),
        ""
    );

    // Fail-closed: non-iWork ZIP renamed `.pages`, encrypted marker, bad Snappy chunk, PEM `.key` direct call.
    let fake_zip = tmp.path().join("not_iwork.pages");
    write_zip_file(&fake_zip, &[("hello.txt", b"hello")]);
    assert!(
        interp
            .extract_text(&fake_zip, DocumentFormat::Pages)
            .is_err()
    );

    let enc_pages = tmp.path().join("encrypted.pages");
    write_zip_file(
        &enc_pages,
        &[
            ("Metadata/Encryption.plist", b"<plist/>"),
            ("Index/Document.iwa", &dummy_iwa),
        ],
    );
    assert!(
        interp
            .extract_text(&enc_pages, DocumentFormat::Pages)
            .is_err()
    );

    let bad_chunk = tmp.path().join("corrupt.pages");
    write_zip_file(
        &bad_chunk,
        &[("Index/Document.iwa", &[0x01, 0x04, 0x00, 0x00, 1, 2, 3, 4])],
    );
    assert!(
        interp
            .extract_text(&bad_chunk, DocumentFormat::Pages)
            .is_err()
    );

    let pem_key = tmp.path().join("direct.key");
    fs::write(
        &pem_key,
        "-----BEGIN PRIVATE KEY-----\nabc\n-----END PRIVATE KEY-----\n",
    )
    .unwrap();
    assert!(
        interp
            .extract_text(&pem_key, DocumentFormat::Keynote)
            .is_err()
    );

    // `.iwpv2` password-protected iWork file fails closed with password error.
    let iwpv2_pages = tmp.path().join("pw.pages");
    write_zip_file(
        &iwpv2_pages,
        &[
            ("Data/.iwpv2", b"encrypted"),
            ("Index/Document.iwa", &dummy_iwa),
        ],
    );
    let pw_err = interp
        .extract_text(&iwpv2_pages, DocumentFormat::Pages)
        .unwrap_err()
        .to_string();
    assert!(pw_err.contains("password-protected"), "{pw_err}");

    // Large (>64 KiB) gzipped iWork '09 XML sniffs cleanly via prefix decompression.
    let mut large_xml = String::from(
        r#"<?xml version="1.0"?><sl:document xmlns:sl="http://developer.apple.com/namespaces/sl" xmlns:sf="http://developer.apple.com/namespaces/sf"><sf:p>"#,
    );
    for _ in 0..80_000 {
        large_xml.push('x');
    }
    large_xml.push_str("</sf:p></sl:document>");
    let large_extless = tmp.path().join("large_iwork09_noext");
    write_zip_file(
        &large_extless,
        &[("index.xml.gz", &gzip_bytes(large_xml.as_bytes()))],
    );
    assert_eq!(
        resolve_format_for_text_item(&large_extless, None),
        Some(DocumentFormat::Pages)
    );

    // Non-iWork XML (`<w:document>`) disguised as `index.xml` is rejected in both sniffing & extraction.
    let bogus_xml_zip = tmp.path().join("bogus_xml.pages");
    write_zip_file(
        &bogus_xml_zip,
        &[(
            "index.xml",
            br#"<?xml version="1.0"?><w:document xmlns:w="http://example.com"><p>hi</p></w:document>"#,
        )],
    );
    assert!(
        interp
            .extract_text(&bogus_xml_zip, DocumentFormat::Pages)
            .is_err()
    );
    let bogus_extless = tmp.path().join("bogus_xml_noext");
    fs::copy(&bogus_xml_zip, &bogus_extless).unwrap();
    assert_eq!(resolve_format_for_text_item(&bogus_extless, None), None);

    // Trailing garbage after gzip member in `index.xml.gz` fails closed.
    let mut bad_gz = gzip_bytes(
        br#"<?xml version="1.0"?><sl:document xmlns:sl="http://developer.apple.com/namespaces/sl"><sf:p>hi</sf:p></sl:document>"#,
    );
    bad_gz.extend_from_slice(b"TRAILING_GARBAGE");
    let bad_gz_pages = tmp.path().join("trailing_gz.pages");
    write_zip_file(&bad_gz_pages, &[("index.xml.gz", &bad_gz)]);
    assert!(
        interp
            .extract_text(&bad_gz_pages, DocumentFormat::Pages)
            .is_err()
    );
}

#[test]
fn icloud_and_mail_connectors_index_iwork_and_skip_pem_keys() {
    let tmp = tempfile::tempdir().unwrap();
    let icloud_dir = tmp.path().join("icloud");
    fs::create_dir(&icloud_dir).unwrap();

    let pages_iwa = wrap_iwa_chunk(&build_iwa_record(
        1,
        &[(2001, tswp_storage(&["iCloud Pages design brief"]))],
    ));
    write_zip_file(
        &icloud_dir.join("brief.pages"),
        &[("Index/Document.iwa", &pages_iwa)],
    );
    // Evicted iCloud `.icloud` placeholder stays `cloud_only` without touching disk content.
    fs::write(icloud_dir.join(".evicted.numbers.icloud"), b"stub").unwrap();
    // Materialized PEM `.key` in iCloud Drive must be skipped cleanly!
    fs::write(
        icloud_dir.join("tls.key"),
        "-----BEGIN RSA PRIVATE KEY-----\nabc\n-----END RSA PRIVATE KEY-----\n",
    )
    .unwrap();

    let icloud_conn = IcloudDriveConnector::new(&icloud_dir);
    let scanned = icloud_conn.scan().unwrap();
    assert_eq!(scanned.len(), 2, "{scanned:?}");
    assert!(
        scanned
            .iter()
            .any(|i| i.relative_path == "brief.pages" && !i.cloud_only)
    );
    assert!(
        scanned
            .iter()
            .any(|i| i.relative_path == "evicted.numbers" && i.cloud_only)
    );

    // Apple Mail attachment: valid `.pages` indexed, PEM `.key` attachment skipped!
    let mail_dir = tmp.path().join("mail");
    fs::create_dir(&mail_dir).unwrap();
    let pages_bytes = build_zip_bytes(&[("Index/Document.iwa", &pages_iwa)]);
    let pages_b64 = encode_base64(&pages_bytes);
    let pem_b64 = encode_base64(
        b"-----BEGIN OPENSSH PRIVATE KEY-----\nsecret\n-----END OPENSSH PRIVATE KEY-----\n",
    );
    let eml = format!(
        "From: alice@example.com\r\nTo: bob@example.com\r\nSubject: Proposal\r\nDate: Mon, 01 Dec 2025 10:00:00 +0000\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"BND\"\r\n\r\n--BND\r\nContent-Type: text/plain\r\n\r\nSee attached Pages brief.\r\n--BND\r\nContent-Type: application/vnd.apple.pages\r\nContent-Disposition: attachment; filename=\"proposal.pages\"\r\nContent-Transfer-Encoding: base64\r\n\r\n{pages_b64}\r\n--BND\r\nContent-Type: application/octet-stream\r\nContent-Disposition: attachment; filename=\"id_ed25519.key\"\r\nContent-Transfer-Encoding: base64\r\n\r\n{pem_b64}\r\n--BND--\r\n"
    );
    fs::write(mail_dir.join("proposal.eml"), eml).unwrap();

    let mut catalog = Catalog::open(tmp.path().join("mail_cat.sqlite")).unwrap();
    let _src = catalog
        .register_source(
            everyindex::connector::SourceKind::AppleMail,
            mail_dir.to_str().unwrap(),
            Some("mail"),
        )
        .unwrap();
    let rep = catalog
        .sync_source("mail", &InterpreterSuite::native())
        .unwrap();
    assert_eq!(
        rep.errors.len(),
        0,
        "PEM .key mail attachment must be skipped: {:?}",
        rep.errors
    );
    assert_eq!(
        rep.indexed, 2,
        "expected msg + proposal.pages only: {rep:?}"
    );
}
