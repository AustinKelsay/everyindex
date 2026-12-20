//! End-to-end tests for Notion workspace exports & nested ZIP archives (ADR 0038).

mod common;

use common::{eidx_bin, repo_root};
use everyindex::catalog::{Catalog, PeekRequest, SearchQuery};
use everyindex::connector::{AppleNotesConnector, Connector};
use serde_json::Value;
use std::fs;
use std::io::Write;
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
fn notion_workspace_and_nested_zip_end_to_end_dedup_dates_and_staleness() {
    let tmp = tempfile::tempdir().unwrap();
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
    // Verify byte-for-byte determinism of both extracted Notion workspace files and nested ZIP archive.
    for rel in [
        "notion/Export-seed-workspace.zip",
        "notion/workspace/Quarterly Review 1234567890abcdef1234567890abcdef.html",
        "notion/workspace/Engineering Wiki 11112222333344445555666677778888/Hybrid Search Architecture a1b2c3d4e5f60718293a4b5c6d7e8f90.md",
        "notion/workspace/Engineering Wiki 11112222333344445555666677778888/Release Roadmap f0e1d2c3b4a5968778695a4b3c2d1e0f_all.csv",
    ] {
        assert_eq!(
            fs::read(seed_a.join(rel)).unwrap(),
            fs::read(seed_b.join(rel)).unwrap(),
            "Notion seed output must be deterministic for {rel}"
        );
    }

    let cat_path = tmp.path().join("notion.sqlite");
    let ws_dir = seed_a.join("notion/workspace");
    let zip_path = seed_a.join("notion/Export-seed-workspace.zip");

    for (name, path) in [
        ("notion-ws", ws_dir.as_path()),
        ("notion-zip", zip_path.as_path()),
    ] {
        let out = eidx_bin()
            .args([
                "--catalog",
                cat_path.to_str().unwrap(),
                "source",
                "add",
                "--kind",
                "notion",
                "--name",
                name,
                path.to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "source add {name} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    let sync_out =
        run_json(eidx_bin().args(["--catalog", cat_path.to_str().unwrap(), "--json", "sync"]));
    // Workspace: 2 Markdown pages + 2 `_all.csv` rows (not 4!) + 1 HTML page = 5 items.
    // Nested ZIP: 1 Markdown page + 1 `_all.csv` row = 2 items.
    let ws_rep = sync_out
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["source_name"] == "notion-ws")
        .unwrap();
    assert_eq!(ws_rep["indexed"], 5, "must deduplicate _all.csv: {ws_rep}");
    let zip_rep = sync_out
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["source_name"] == "notion-zip")
        .unwrap();
    assert_eq!(zip_rep["indexed"], 2, "{zip_rep}");

    // Second sync is completely idle.
    let idle =
        run_json(eidx_bin().args(["--catalog", cat_path.to_str().unwrap(), "--json", "sync"]));
    for r in idle.as_array().unwrap() {
        assert_eq!(r["indexed"], 0, "{r}");
        assert_eq!(r["updated"], 0, "{r}");
        assert_eq!(r["marked_stale"], 0, "{r}");
    }

    // Verify 32-hex ID stripping in titles, breadcrumbs, links, and relation URLs.
    let catalog = Catalog::open(&cat_path).unwrap();
    let arch_hits = catalog
        .search(&SearchQuery::new("Reciprocal Rank Fusion").with_source("notion-ws"))
        .unwrap();
    assert_eq!(arch_hits.len(), 1);
    assert!(
        arch_hits[0]
            .locator
            .contains("/notion/page/a1b2c3d4e5f60718293a4b5c6d7e8f90")
    );
    let arch_peek = catalog
        .peek(&PeekRequest::new(&arch_hits[0].locator))
        .unwrap();
    let arch_text = &arch_peek.excerpts[0].text;
    assert!(
        arch_text.contains("Title: Hybrid Search Architecture"),
        "{arch_text}"
    );
    assert!(arch_text.contains("Path: Engineering Wiki"), "{arch_text}");
    assert!(
        arch_text.contains("See Incident Runbook for latency troubleshooting."),
        "{arch_text}"
    );
    assert!(
        !arch_text.contains("9999aaaabbbbccccddddeeeeffff0000"),
        "{arch_text}"
    );
    assert!(
        !arch_text.contains("11112222333344445555666677778888"),
        "{arch_text}"
    );

    // Database row has cleaned relation URL and proper Database header.
    let row_hits = catalog
        .search(&SearchQuery::new("deduplicate _all.csv databases").with_source("notion-ws"))
        .unwrap();
    assert_eq!(row_hits.len(), 1);
    let row_peek = catalog
        .peek(&PeekRequest::new(&row_hits[0].locator))
        .unwrap();
    let row_text = &row_peek.excerpts[0].text;
    assert!(row_text.contains("Database: Release Roadmap"), "{row_text}");
    assert!(
        row_text.contains("Related Spec: Hybrid Search Architecture"),
        "{row_text}"
    );
    assert!(!row_text.contains("notion.so"), "{row_text}");

    // Date filter `--source-kind notion --after 2025-04-01` matches BOTH April rows (ws + nested zip),
    // excluding January/February/March items.
    let april = run_json(eidx_bin().args([
        "--catalog",
        cat_path.to_str().unwrap(),
        "--json",
        "search",
        "--source-kind",
        "notion",
        "--after",
        "2025-04-01",
        "Hit@1",
    ]));
    assert_eq!(april.as_array().unwrap().len(), 2, "{april}");

    // `--before 2025-02-01` excludes February/March/April items and matches the January architecture page.
    let jan = run_json(eidx_bin().args([
        "--catalog",
        cat_path.to_str().unwrap(),
        "--json",
        "search",
        "--source-kind",
        "notion",
        "--before",
        "2025-02-01",
        "Reciprocal Rank Fusion",
    ]));
    assert_eq!(jan.as_array().unwrap().len(), 1, "{jan}");

    // Removing a Markdown page from the workspace marks it stale on re-sync.
    fs::remove_file(ws_dir.join(
        "Engineering Wiki 11112222333344445555666677778888/Incident Runbook 9999aaaabbbbccccddddeeeeffff0000.md",
    ))
    .unwrap();
    let resync = run_json(eidx_bin().args([
        "--catalog",
        cat_path.to_str().unwrap(),
        "--json",
        "sync",
        "--source",
        "notion-ws",
    ]));
    assert_eq!(resync[0]["marked_stale"], 1, "{resync}");
    let gone = run_json(eidx_bin().args([
        "--catalog",
        cat_path.to_str().unwrap(),
        "--json",
        "search",
        "busy_timeout",
    ]));
    assert!(gone.as_array().unwrap().is_empty(), "{gone}");
}

#[test]
fn notion_rejects_non_notion_dirs_arbitrary_zips_missing_root_and_symlinks() {
    let tmp = tempfile::tempdir().unwrap();
    let cat_path = tmp.path().join("guard.sqlite");

    // 1. `--kind notion` without `<ROOT>` fails cleanly.
    let missing_root = eidx_bin()
        .args([
            "--catalog",
            cat_path.to_str().unwrap(),
            "source",
            "add",
            "--kind",
            "notion",
        ])
        .output()
        .unwrap();
    assert!(!missing_root.status.success());

    // 2. Plain directory without Notion markers is rejected.
    let plain_dir = tmp.path().join("plain");
    fs::create_dir_all(&plain_dir).unwrap();
    fs::write(plain_dir.join("README.md"), "# Hello\n").unwrap();
    let bad_dir = eidx_bin()
        .args([
            "--catalog",
            cat_path.to_str().unwrap(),
            "source",
            "add",
            "--kind",
            "notion",
            plain_dir.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(!bad_dir.status.success());

    // 3. Arbitrary non-Notion ZIP archive is rejected.
    let plain_zip = tmp.path().join("random.zip");
    {
        let f = fs::File::create(&plain_zip).unwrap();
        let mut zw = zip::ZipWriter::new(f);
        zw.start_file("src/main.rs", zip::write::SimpleFileOptions::default())
            .unwrap();
        zw.write_all(b"fn main() {}\n").unwrap();
        zw.finish().unwrap();
    }
    assert!(!everyindex::connector::notion::is_notion_export_root(
        &plain_zip
    ));
    let bad_zip = eidx_bin()
        .args([
            "--catalog",
            cat_path.to_str().unwrap(),
            "source",
            "add",
            "--kind",
            "notion",
            plain_zip.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(!bad_zip.status.success());

    // 4. ZIP with `..` traversal entry does not leak outside or crash.
    let traversal_zip = tmp.path().join("traversal.zip");
    {
        let f = fs::File::create(&traversal_zip).unwrap();
        let mut zw = zip::ZipWriter::new(f);
        zw.start_file(
            "../../evil 0123456789abcdef0123456789abcdef.md",
            zip::write::SimpleFileOptions::default(),
        )
        .unwrap();
        zw.write_all(b"# Evil\n\nTraversal payload\n").unwrap();
        zw.finish().unwrap();
    }
    assert!(!everyindex::connector::notion::is_notion_export_root(
        &traversal_zip
    ));

    // 5. Default source naming (omitting `--name`) works for Notion exports + MCP `source_kinds: ["notion"]`.
    let valid_ws = tmp.path().join("MyNotionExport");
    fs::create_dir_all(&valid_ws).unwrap();
    fs::write(
        valid_ws.join("Team Notes 0123456789abcdef0123456789abcdef.md"),
        "# Team Notes\nCreated: 2025-03-01\n\nQuarterly planning checklist.\n",
    )
    .unwrap();
    let added = run_json(eidx_bin().args([
        "--catalog",
        cat_path.to_str().unwrap(),
        "--json",
        "source",
        "add",
        "--kind",
        "notion",
        valid_ws.to_str().unwrap(),
    ]));
    assert_eq!(added["name"].as_str(), Some("MyNotionExport"));
    assert!(
        eidx_bin()
            .args(["--catalog", cat_path.to_str().unwrap(), "sync"])
            .status()
            .unwrap()
            .success()
    );
    // Verify MCP `search` accepts `source_kinds: ["notion"]`!
    let catalog = Catalog::open(&cat_path).unwrap();
    let mut mcp = everyindex::mcp::McpServer::new(catalog);
    let mcp_req = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {
            "name": "search",
            "arguments": {
                "query": "Quarterly planning checklist",
                "source_kinds": ["notion"]
            }
        }
    });
    let req_line = format!("{}\n", serde_json::to_string(&mcp_req).unwrap());
    let mut out_buf = Vec::new();
    mcp.serve_stdio(std::io::Cursor::new(req_line.as_bytes()), &mut out_buf)
        .unwrap();
    let mcp_resp: Value = serde_json::from_slice(&out_buf).unwrap();
    let content_text = mcp_resp["result"]["content"][0]["text"].as_str().unwrap();
    assert!(content_text.contains("Team Notes"), "{mcp_resp}");

    // 6. Symlinked Notion root fails closed on scan.
    #[cfg(unix)]
    {
        let real_ws = tmp.path().join("real_ws");
        fs::create_dir_all(&real_ws).unwrap();
        fs::write(
            real_ws.join("Note 0123456789abcdef0123456789abcdef.md"),
            "# Note\n\nBody\n",
        )
        .unwrap();
        let link = tmp.path().join("notion_link");
        std::os::unix::fs::symlink(&real_ws, &link).unwrap();
        assert!(!everyindex::connector::notion::is_notion_export_root(&link));
        assert!(AppleNotesConnector::new(&link).scan().is_err());
    }
}
