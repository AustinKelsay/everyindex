//! End-to-end tests for `.eidxignore`, built-in cache directory skips (`node_modules`,
//! `__pycache__`, `CACHEDIR.TAG`), per-Source `--exclude` globs, `eidx source exclude`,
//! iCloud/rclone tree filtering, and Catalog v7 read-only compatibility (ADR 0028).

mod common;

use everyindex::catalog::{CURRENT_SCHEMA_VERSION, Catalog, PeekRequest, SearchQuery};
#[cfg(unix)]
use everyindex::connector::RcloneConnector;
use everyindex::connector::{
    CACHEDIR_TAG_SIGNATURE, Connector, EIDXIGNORE_FILE_NAME, IcloudDriveConnector, ItemStatus,
    SourceKind,
};
use everyindex::interpreter::InterpreterSuite;
use rusqlite::Connection;
use serde_json::Value;
use std::fs;
use std::path::Path;
use tempfile::TempDir;

fn write_file(path: &Path, body: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, body).unwrap();
}

#[test]
fn excluding_a_folder_scrubs_old_previews_without_touching_files() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path().join("docs");
    let path = root.join("exports/orchid.md");
    let db = tmp.path().join("catalog.sqlite");
    let body = "hyacinth private transcript";
    write_file(&path, body);
    let mut catalog = Catalog::open(&db).unwrap();
    let suite = InterpreterSuite::native();
    catalog
        .register_source(
            SourceKind::LocalFolder,
            root.to_str().unwrap(),
            Some("docs"),
        )
        .unwrap();
    catalog.sync_source("docs", &suite).unwrap();
    let hit = catalog
        .search(&SearchQuery::new("hyacinth"))
        .unwrap()
        .remove(0);
    let req = PeekRequest::new(&hit.locator);
    let preview = catalog.peek(&req).unwrap();
    assert!(!preview.excerpts.is_empty());
    catalog
        .add_source_excludes("docs", &["exports/".into()])
        .unwrap();
    assert_eq!(catalog.sync_source("docs", &suite).unwrap().marked_stale, 1);
    drop(catalog);
    let mut catalog = Catalog::open(&db).unwrap();
    for request in [req, PeekRequest::from_item_id(preview.item_id)] {
        let stale = catalog.peek(&request).unwrap();
        assert_eq!(stale.status, ItemStatus::Stale);
        assert!(stale.excerpts.is_empty());
        assert!(stale.media.is_none());
    }
    let conn = Connection::open(&db).unwrap();
    for table in ["interpretations", "interpretations_fts", "interpreter_runs"] {
        let count: i64 = conn
            .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(count, 0, "{table}");
    }
    assert_eq!(fs::read_to_string(path).unwrap(), body);
    catalog.clear_source_excludes("docs").unwrap();
    catalog.sync_source("docs", &suite).unwrap();
    assert_eq!(
        catalog.search(&SearchQuery::new("hyacinth")).unwrap().len(),
        1
    );
}

#[test]
fn local_source_skips_default_caches_cachedir_tag_and_nested_eidxignore_with_negations() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path().join("workspace");
    let db = tmp.path().join("catalog.sqlite");

    // 1. Default skips: node_modules, __pycache__, and CACHEDIR.TAG target dir.
    write_file(&root.join("readme.md"), "orchard handbook primary");
    write_file(
        &root.join("node_modules/pkg/index.md"),
        "orchard noise dependency",
    );
    write_file(
        &root.join("app/__pycache__/cache.txt"),
        "orchard noise bytecode",
    );
    write_file(
        &root.join("cargo-proj/target/CACHEDIR.TAG"),
        &format!(
            "{}\n# Created by cargo\n",
            std::str::from_utf8(CACHEDIR_TAG_SIGNATURE).unwrap()
        ),
    );
    write_file(
        &root.join("cargo-proj/target/doc/generated.md"),
        "orchard noise cargo target",
    );
    // Personal folder named `target` WITHOUT CACHEDIR.TAG must still be indexed.
    write_file(
        &root.join("personal/target/goals.md"),
        "orchard personal target goals",
    );

    // 2. Root `.eidxignore` with dir rule + descendant negation + glob.
    write_file(
        &root.join(EIDXIGNORE_FILE_NAME),
        "# Ignore logs and build output except release notes\n\
         *.log\n\
         build/\n\
         !build/release.md\n",
    );
    write_file(&root.join("debug.log"), "orchard ignored log");
    write_file(&root.join("build/scratch.md"), "orchard ignored build");
    write_file(&root.join("build/release.md"), "orchard kept release note");

    // 3. Nested `.eidxignore` scoped only to `notes/`.
    write_file(
        &root.join("notes").join(EIDXIGNORE_FILE_NAME),
        "draft*.md\n",
    );
    write_file(
        &root.join("notes/draft1.md"),
        "orchard ignored nested draft",
    );
    write_file(&root.join("notes/final.md"), "orchard kept nested final");
    write_file(&root.join("other/draft1.md"), "orchard kept sibling draft");

    let mut catalog = Catalog::open(&db).unwrap();
    catalog
        .register_source(SourceKind::LocalFolder, root.to_str().unwrap(), Some("ws"))
        .unwrap();
    let report = catalog
        .sync_source("ws", &InterpreterSuite::native())
        .unwrap();
    assert!(report.errors.is_empty(), "{:?}", report.errors);

    let matches = catalog
        .search(&SearchQuery::new("orchard").with_limit(20))
        .unwrap();
    let paths: Vec<&str> = matches.iter().map(|m| m.relative_path.as_str()).collect();
    assert_eq!(paths.len(), 5, "unexpected indexed paths: {paths:?}");
    for expected in [
        "readme.md",
        "personal/target/goals.md",
        "build/release.md",
        "notes/final.md",
        "other/draft1.md",
    ] {
        assert!(paths.contains(&expected), "missing {expected} in {paths:?}");
    }
}

#[test]
fn cli_source_add_and_exclude_subcommand_update_excludes_and_mark_stale_on_sync() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path().join("docs");
    let db = tmp.path().join("catalog.sqlite");
    write_file(&root.join("keep.txt"), "marigold keep document");
    write_file(&root.join("drafts/wip.txt"), "marigold draft document");
    write_file(&root.join("archive/old.txt"), "marigold archive document");
    // Root `.eidxignore` tries to re-include `drafts/wip.txt`, but `--exclude` wins.
    write_file(&root.join(EIDXIGNORE_FILE_NAME), "!drafts/wip.txt\n");

    // Register with `--exclude drafts/`.
    let add = common::eidx_bin()
        .args([
            "--catalog",
            db.to_str().unwrap(),
            "--json",
            "source",
            "add",
            root.to_str().unwrap(),
            "--name",
            "docs",
            "--exclude",
            "drafts/",
        ])
        .output()
        .unwrap();
    assert!(
        add.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&add.stderr)
    );
    let added: Value = serde_json::from_slice(&add.stdout).unwrap();
    assert_eq!(added["exclude_patterns"], serde_json::json!(["drafts/"]));

    // Initial sync indexes `keep.txt` and `archive/old.txt`, skipping `drafts/wip.txt`.
    let sync1 = common::eidx_bin()
        .args(["--catalog", db.to_str().unwrap(), "sync"])
        .output()
        .unwrap();
    assert!(sync1.status.success());
    let search1 = common::eidx_bin()
        .args([
            "--catalog",
            db.to_str().unwrap(),
            "--json",
            "search",
            "marigold",
        ])
        .output()
        .unwrap();
    let hits1: Vec<Value> = serde_json::from_slice(&search1.stdout).unwrap();
    let paths1: Vec<&str> = hits1
        .iter()
        .map(|h| h["relative_path"].as_str().unwrap())
        .collect();
    assert!(paths1.contains(&"keep.txt") && paths1.contains(&"archive/old.txt"));
    assert!(!paths1.contains(&"drafts/wip.txt"));

    // Add `archive/` via `eidx source exclude docs --add archive/`.
    let excl_add = common::eidx_bin()
        .args([
            "--catalog",
            db.to_str().unwrap(),
            "--json",
            "source",
            "exclude",
            "docs",
            "--add",
            "archive/",
        ])
        .output()
        .unwrap();
    assert!(excl_add.status.success());
    let excl_json: Value = serde_json::from_slice(&excl_add.stdout).unwrap();
    assert_eq!(
        excl_json["exclude_patterns"],
        serde_json::json!(["drafts/", "archive/"])
    );

    // `eidx source list` and `eidx status --json` both surface stored excludes.
    let list_txt = common::eidx_bin()
        .args(["--catalog", db.to_str().unwrap(), "source", "list"])
        .output()
        .unwrap();
    assert!(list_txt.status.success());
    let list_out = String::from_utf8_lossy(&list_txt.stdout);
    assert!(
        list_out.contains("excludes: drafts/, archive/"),
        "{list_out}"
    );
    let status_out = common::eidx_bin()
        .args(["--catalog", db.to_str().unwrap(), "--json", "status"])
        .output()
        .unwrap();
    assert!(status_out.status.success());
    let status_json: Value = serde_json::from_slice(&status_out.stdout).unwrap();
    assert_eq!(
        status_json["stats"]["per_source"][0]["exclude_patterns"],
        serde_json::json!(["drafts/", "archive/"])
    );

    // Atomic `--remove` + `--add` swaps patterns in one call.
    let swap = common::eidx_bin()
        .args([
            "--catalog",
            db.to_str().unwrap(),
            "--json",
            "source",
            "exclude",
            "docs",
            "--remove",
            "archive/",
            "--add",
            "archive/",
        ])
        .output()
        .unwrap();
    assert!(swap.status.success());
    let inspect = common::eidx_bin()
        .args([
            "--catalog",
            db.to_str().unwrap(),
            "--json",
            "source",
            "exclude",
            "docs",
        ])
        .output()
        .unwrap();
    assert!(inspect.status.success());
    let inspect_json: Value = serde_json::from_slice(&inspect.stdout).unwrap();
    assert_eq!(
        inspect_json["exclude_patterns"],
        serde_json::json!(["drafts/", "archive/"])
    );

    // Next sync marks `archive/old.txt` stale without touching files on disk.
    let sync2 = common::eidx_bin()
        .args(["--catalog", db.to_str().unwrap(), "--json", "sync"])
        .output()
        .unwrap();
    assert!(sync2.status.success());
    let reports2: Vec<Value> = serde_json::from_slice(&sync2.stdout).unwrap();
    assert_eq!(reports2[0]["marked_stale"], 1);
    assert!(root.join("archive/old.txt").is_file());

    let search2 = common::eidx_bin()
        .args([
            "--catalog",
            db.to_str().unwrap(),
            "--json",
            "search",
            "marigold",
        ])
        .output()
        .unwrap();
    let hits2: Vec<Value> = serde_json::from_slice(&search2.stdout).unwrap();
    assert_eq!(hits2.len(), 1);
    assert_eq!(hits2[0]["relative_path"], "keep.txt");

    // Clear excludes -> next sync brings all 3 files back cleanly.
    let clear = common::eidx_bin()
        .args([
            "--catalog",
            db.to_str().unwrap(),
            "--json",
            "source",
            "exclude",
            "docs",
            "--clear",
        ])
        .output()
        .unwrap();
    assert!(clear.status.success());
    let sync3 = common::eidx_bin()
        .args(["--catalog", db.to_str().unwrap(), "sync"])
        .output()
        .unwrap();
    assert!(sync3.status.success());
    let search3 = common::eidx_bin()
        .args([
            "--catalog",
            db.to_str().unwrap(),
            "--json",
            "search",
            "marigold",
        ])
        .output()
        .unwrap();
    let hits3: Vec<Value> = serde_json::from_slice(&search3.stdout).unwrap();
    assert_eq!(hits3.len(), 3);

    // Non-tree Sources and invalid patterns must fail cleanly without registering.
    let bad_kind = common::eidx_bin()
        .args([
            "--catalog",
            db.to_str().unwrap(),
            "source",
            "add",
            "--kind",
            "calendar",
            tmp.path().to_str().unwrap(),
            "--exclude",
            "*.ics",
        ])
        .output()
        .unwrap();
    assert!(!bad_kind.status.success());

    let bad_pat = common::eidx_bin()
        .args([
            "--catalog",
            db.to_str().unwrap(),
            "source",
            "exclude",
            "docs",
            "--add",
            "#comment",
        ])
        .output()
        .unwrap();
    assert!(!bad_pat.status.success());

    // Passing >256 unique `--exclude` patterns on `source add` must fail WITHOUT registering the Source.
    let too_many_dir = tmp.path().join("too_many");
    write_file(&too_many_dir.join("a.txt"), "hello");
    let mut cmd = common::eidx_bin();
    cmd.args([
        "--catalog",
        db.to_str().unwrap(),
        "source",
        "add",
        too_many_dir.to_str().unwrap(),
        "--name",
        "too-many",
    ]);
    for i in 0..257 {
        cmd.args(["--exclude", &format!("p{i}.tmp")]);
    }
    let too_many_out = cmd.output().unwrap();
    assert!(!too_many_out.status.success());
    let cat_check = Catalog::open(&db).unwrap();
    assert!(
        !cat_check
            .list_sources()
            .unwrap()
            .iter()
            .any(|s| s.name == "too-many"),
        "source must not be registered when --exclude exceeds cap"
    );
}

#[test]
fn icloud_and_rclone_connectors_honor_excludes_and_default_skips() {
    let tmp = TempDir::new().unwrap();
    let icloud_root = tmp.path().join("icloud");
    write_file(&icloud_root.join("report.txt"), "local report");
    write_file(&icloud_root.join(".kept_stub.txt.icloud"), "placeholder");
    write_file(&icloud_root.join(".ignored_stub.log.icloud"), "placeholder");
    write_file(&icloud_root.join("node_modules/a.txt"), "skip dep");
    write_file(&icloud_root.join("tmp_dir/sub.txt"), "skip excluded dir");

    let icloud = IcloudDriveConnector::new(&icloud_root)
        .with_excludes(vec!["*.log".into(), "tmp_dir/".into()]);
    let scanned = icloud.scan().unwrap();
    let rels: Vec<&str> = scanned.iter().map(|i| i.relative_path.as_str()).collect();
    assert_eq!(rels, vec!["kept_stub.txt", "report.txt"]);

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let fake_rclone = tmp.path().join("rclone");
        fs::write(
            &fake_rclone,
            r#"#!/bin/sh
cat <<'JSON'
[
  {"Path":"./docs/keep.md","Size":12,"MimeType":"text/markdown","ModTime":"2026-01-01T00:00:00Z","IsDir":false},
  {"Path":"node_modules/pkg/readme.md","Size":12,"MimeType":"text/markdown","ModTime":"2026-01-01T00:00:00Z","IsDir":false},
  {"Path":"app/__pycache__/cache.txt","Size":12,"MimeType":"text/plain","ModTime":"2026-01-01T00:00:00Z","IsDir":false},
  {"Path":"./docs/drafts/wip.md","Size":12,"MimeType":"text/markdown","ModTime":"2026-01-01T00:00:00Z","IsDir":false}
]
JSON
"#,
        )
        .unwrap();
        fs::set_permissions(&fake_rclone, fs::Permissions::from_mode(0o700)).unwrap();

        let rclone = RcloneConnector::new("gdrive:Vault")
            .with_binary(&fake_rclone)
            .with_excludes(vec!["docs/drafts/".into()]);
        let items = rclone.scan().unwrap();
        let rrels: Vec<&str> = items.iter().map(|i| i.relative_path.as_str()).collect();
        assert_eq!(rrels, vec!["docs/keep.md"]);
    }
}

#[test]
fn v7_catalog_is_readable_via_inspect_sources_and_upgrades_without_reindexing() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path().join("notes");
    let db = tmp.path().join("catalog.sqlite");
    write_file(&root.join("hello.txt"), "upgrade invariance test");

    let mut cat = Catalog::open(&db).unwrap();
    cat.register_source(
        SourceKind::LocalFolder,
        root.to_str().unwrap(),
        Some("notes"),
    )
    .unwrap();
    let first = cat
        .sync_source("notes", &InterpreterSuite::native())
        .unwrap();
    assert_eq!(first.indexed, 1);
    drop(cat);

    // Simulate a pre-v8 (v7) Catalog without `source_excludes`.
    let raw = Connection::open(&db).unwrap();
    raw.execute_batch("DROP TABLE source_excludes; PRAGMA user_version = 7;")
        .unwrap();
    drop(raw);

    // Read-only `inspect_sources` works on v7 without mutating the DB.
    let inspected = Catalog::inspect_sources(&db).unwrap();
    assert_eq!(inspected.len(), 1);
    assert!(inspected[0].exclude_patterns.is_empty());

    // Normal open upgrades to the current version and an idle Sync reports zero reindexing.
    let mut upgraded = Catalog::open(&db).unwrap();
    let idle = upgraded
        .sync_source("notes", &InterpreterSuite::native())
        .unwrap();
    assert_eq!(idle.indexed, 0);
    assert_eq!(idle.updated, 0);
    assert_eq!(idle.skipped, 1);
    drop(upgraded);

    let check = Connection::open(&db).unwrap();
    let uv: i64 = check
        .pragma_query_value(None, "user_version", |r| r.get(0))
        .unwrap();
    assert_eq!(uv, CURRENT_SCHEMA_VERSION);
}

#[cfg(unix)]
#[test]
fn symlinked_and_oversized_eidxignore_are_safely_ignored_or_reported() {
    use std::os::unix::fs::symlink;
    let tmp = TempDir::new().unwrap();
    let root = tmp.path().join("safe");
    let outside = tmp.path().join("outside.ignore");
    write_file(&outside, "*.txt\n");
    write_file(&root.join("keep.txt"), "symlink ignore bypass check");
    symlink(&outside, root.join(EIDXIGNORE_FILE_NAME)).unwrap();

    let mut cat = Catalog::open(tmp.path().join("cat1.sqlite")).unwrap();
    cat.register_source(
        SourceKind::LocalFolder,
        root.to_str().unwrap(),
        Some("safe"),
    )
    .unwrap();
    let rep = cat
        .sync_source("safe", &InterpreterSuite::native())
        .unwrap();
    // Symlinked .eidxignore is skipped (not followed), so `keep.txt` is indexed!
    assert_eq!(rep.indexed, 1);

    // Oversized (>64 KiB) regular .eidxignore produces a non-fatal ScanError without aborting Sync.
    let big_root = tmp.path().join("big");
    write_file(&big_root.join("keep.txt"), "still indexed");
    write_file(
        &big_root.join(EIDXIGNORE_FILE_NAME),
        &"# padding\n".repeat(8000),
    );
    let mut cat2 = Catalog::open(tmp.path().join("cat2.sqlite")).unwrap();
    cat2.register_source(
        SourceKind::LocalFolder,
        big_root.to_str().unwrap(),
        Some("big"),
    )
    .unwrap();
    let rep2 = cat2
        .sync_source("big", &InterpreterSuite::native())
        .unwrap();
    assert_eq!(rep2.indexed, 1);
    assert!(
        rep2.errors
            .iter()
            .any(|e| e.message.contains(EIDXIGNORE_FILE_NAME)),
        "{:?}",
        rep2.errors
    );
}
