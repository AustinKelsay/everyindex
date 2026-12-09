use serde_json::Value;
use std::path::Path;
use std::process::Command;
use tempfile::TempDir;

fn eidx_bin() -> Command {
    // Semantic search is on by default; keep tests off the developer's local Ollama.
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_eidx"));
    cmd.env("EIDX_SEMANTIC", "0");
    cmd.env("EIDX_RERANK", "0");
    cmd
}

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
fn eidx_cli_end_to_end_source_sync_search_and_peek_with_json_and_human_output() {
    let tmp = TempDir::new().unwrap();
    let catalog_path = tmp.path().join("catalog.sqlite");
    let folder = tmp.path().join("Screens");
    std::fs::create_dir_all(&folder).unwrap();

    std::fs::write(
        folder.join("roadmap.md"),
        "Launch checklist for polaris release with rollback notes.",
    )
    .unwrap();
    std::fs::write(
        folder.join("statement.pdf"),
        make_minimal_pdf("Annual Statement REF-5530"),
    )
    .unwrap();

    let png_fixture =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/receipt_sample.png");
    std::fs::copy(&png_fixture, folder.join("receipt_sample.png")).unwrap();

    // 1. eidx source add --json
    let add_out = eidx_bin()
        .args([
            "--catalog",
            catalog_path.to_str().unwrap(),
            "source",
            "add",
            folder.to_str().unwrap(),
            "--name",
            "screens",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        add_out.status.success(),
        "source add failed: {}",
        String::from_utf8_lossy(&add_out.stderr)
    );
    let added: Value = serde_json::from_slice(&add_out.stdout).unwrap();
    assert_eq!(added["name"], "screens");
    assert_eq!(added["kind"], "local_folder");

    // 2. eidx source list --json
    let list_out = eidx_bin()
        .args([
            "--catalog",
            catalog_path.to_str().unwrap(),
            "source",
            "list",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(list_out.status.success());
    let listed: Value = serde_json::from_slice(&list_out.stdout).unwrap();
    assert_eq!(listed.as_array().unwrap().len(), 1);

    // 3. eidx sync --json
    let sync_out = eidx_bin()
        .args([
            "--catalog",
            catalog_path.to_str().unwrap(),
            "sync",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        sync_out.status.success(),
        "sync failed: {}",
        String::from_utf8_lossy(&sync_out.stderr)
    );
    let reports: Value = serde_json::from_slice(&sync_out.stdout).unwrap();
    assert_eq!(reports[0]["source_name"], "screens");
    assert_eq!(reports[0]["indexed"], 3);
    assert_eq!(reports[0]["errors"].as_array().unwrap().len(), 0);

    // 4. eidx search (JSON) against real Apple Vision OCR output
    let search_out = eidx_bin()
        .args([
            "--catalog",
            catalog_path.to_str().unwrap(),
            "search",
            "INVOICE 4821",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        search_out.status.success(),
        "search failed: {}",
        String::from_utf8_lossy(&search_out.stderr)
    );
    let matches: Value = serde_json::from_slice(&search_out.stdout).unwrap();
    let arr = matches.as_array().unwrap();
    assert_eq!(arr.len(), 1, "expected 1 OCR match, got: {matches}");
    assert_eq!(arr[0]["relative_path"], "receipt_sample.png");
    assert_eq!(arr[0]["interpretation_kind"], "ocr");
    let locator = arr[0]["locator"].as_str().unwrap().to_string();

    // 5. eidx peek (JSON) with bounded max-chars
    let peek_out = eidx_bin()
        .args([
            "--catalog",
            catalog_path.to_str().unwrap(),
            "peek",
            &locator,
            "--max-chars",
            "20",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        peek_out.status.success(),
        "peek failed: {}",
        String::from_utf8_lossy(&peek_out.stderr)
    );
    let peeked: Value = serde_json::from_slice(&peek_out.stdout).unwrap();
    assert_eq!(peeked["media_kind"], "image");
    assert_eq!(peeked["excerpts"][0]["kind"], "ocr");
    assert!(
        peeked["excerpts"][0]["text"]
            .as_str()
            .unwrap()
            .chars()
            .count()
            <= 20
    );
    assert_eq!(peeked["excerpts"][0]["truncated"], true);

    // 6. Re-sync skips all 3 unchanged items
    let resync_out = eidx_bin()
        .args([
            "--catalog",
            catalog_path.to_str().unwrap(),
            "sync",
            "--source",
            "screens",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(resync_out.status.success());
    let resync: Value = serde_json::from_slice(&resync_out.stdout).unwrap();
    assert_eq!(resync[0]["skipped"], 3);
    assert_eq!(resync[0]["indexed"], 0);

    // 7. Human-readable output for search and peek works cleanly
    let human_search = eidx_bin()
        .args([
            "--catalog",
            catalog_path.to_str().unwrap(),
            "search",
            "polaris",
        ])
        .output()
        .unwrap();
    assert!(human_search.status.success());
    let human_text = String::from_utf8_lossy(&human_search.stdout);
    assert!(human_text.contains("roadmap.md"));

    // 8. Peeking an unknown locator fails cleanly with non-zero exit code
    let bad_peek = eidx_bin()
        .args([
            "--catalog",
            catalog_path.to_str().unwrap(),
            "peek",
            "/nonexistent/missing.txt",
        ])
        .output()
        .unwrap();
    assert!(!bad_peek.status.success());
}
