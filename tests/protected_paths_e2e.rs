//! Folder Sources must not turn protected sessions into ordinary searchable files.
mod common;

use everyindex::connector::{Connector, IcloudDriveConnector, LocalFolderConnector};
use serde_json::Value;
use std::fs;
use std::path::Path;
use tempfile::TempDir;

fn write(path: &Path, body: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, body).unwrap();
}

fn archive(root: &Path) {
    for dir in ["raw", "sessions", "state", "runs"] {
        fs::create_dir_all(root.join(dir)).unwrap();
    }
    write(
        &root.join("sessions/one/facts.json"),
        r#"{"project":"hibiscus"}"#,
    );
    write(&root.join("raw/attachments/book.md"), "hibiscus");
    write(&root.join("machines/demo/raw/book.md"), "hibiscus");
}

fn command(home: &Path, args: &[&str]) -> Value {
    let result = common::eidx_bin()
        .env("HOME", home)
        .env_remove("DISTILL_HOME")
        .env_remove("EIDX_DISTILL_PROVIDER")
        .args([
            "--catalog",
            home.join("db.sqlite").to_str().unwrap(),
            "--json",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    serde_json::from_slice(&result.stdout).unwrap()
}

#[test]
fn archive_is_pruned_before_ignore_files_including_nested_sources() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path().join("workspace");
    let store = root.join("custom archive");
    archive(&store);
    // Even a matching negation must never bring this back.
    write(&root.join(".eidxignore"), "!custom archive/**\n");
    write(
        &root.join("code/distill/readme.md"),
        "hibiscus public project",
    );
    for folder in [
        &root,
        &store.join("sessions/one"),
        &store.join("machines/demo"),
    ] {
        let expected = usize::from(folder == &root);
        let local = LocalFolderConnector::new(folder);
        let cloud = IcloudDriveConnector::new(folder);
        for tree in [&local as &dyn Connector, &cloud] {
            let (items, errors) = tree.scan_with_errors().unwrap();
            assert!(errors.is_empty());
            assert_eq!(items.len(), expected);
            if expected == 1 {
                assert_eq!(items[0].relative_path, "code/distill/readme.md");
            }
            assert!(
                tree.materialize(store.join("raw/attachments/book.md").to_str().unwrap())
                    .is_err()
            );
        }
    }
}

#[test]
fn installed_harness_paths_and_explicit_home_do_not_require_a_session_reader() {
    let tmp = TempDir::new().unwrap();
    let home = tmp.path();
    for (name, path) in [
        ("sessions", ".codex/sessions/2026"),
        ("chat", ".claude/projects/demo"),
        ("skills", ".codex/skills"),
        ("other", "custom/exports"),
    ] {
        let folder = home.join(path);
        write(&folder.join("notes.md"), "carnation");
        command(
            home,
            &["source", "add", folder.to_str().unwrap(), "--name", name],
        );
    }
    let result = common::eidx_bin()
        .env("HOME", home)
        .env("DISTILL_HOME", home.join("custom"))
        .env_remove("EIDX_DISTILL_PROVIDER")
        .args([
            "--catalog",
            home.join("db.sqlite").to_str().unwrap(),
            "sync",
        ])
        .output()
        .unwrap();
    assert!(result.status.success());
    let results = command(home, &["search", "carnation"]);
    assert_eq!(results.as_array().unwrap().len(), 1);
    assert_eq!(results[0]["source_name"], "skills");
}

#[test]
fn protection_cleans_previous_results_and_covers_new_sources_across_restarts() {
    let tmp = TempDir::new().unwrap();
    let home = tmp.path();
    let root = home.join("docs");
    let folder = root.join("exports");
    let file = folder.join("later/private.md");
    write(&file, "amaryllis private copy");
    write(
        &root.join("exports-work/public.md"),
        "amaryllis public project",
    );
    command(
        home,
        &["source", "add", root.to_str().unwrap(), "--name", "docs"],
    );
    command(home, &["sync"]);
    let search = || command(home, &["search", "amaryllis"]);
    assert_eq!(search().as_array().unwrap().len(), 2);
    let protect = |mode| command(home, &["source", "protect", mode, folder.to_str().unwrap()]);
    let report = protect("--check");
    assert_eq!(report["unprotected_paths"], 1);
    assert_eq!(report["indexed_items"], 1);
    assert_eq!(report["overlapping_sources"], 1);
    assert!(!report.to_string().contains("exports"));
    assert_eq!(search().as_array().unwrap().len(), 2);
    assert_eq!(protect("--add")["removed_items"], 1);
    assert_eq!(protect("--add")["removed_items"], 0);
    assert_eq!(search().as_array().unwrap().len(), 1);
    write(&folder.join("later/new.md"), "amaryllis second copy");
    command(
        home,
        &[
            "source",
            "add",
            folder.join("later").to_str().unwrap(),
            "--name",
            "nested",
            "--kind",
            "icloud-drive",
        ],
    );
    command(home, &["sync"]);
    let after = protect("--check");
    assert_eq!(after["unprotected_paths"], 0);
    assert_eq!(after["overlapping_sources"], 2);
    assert_eq!(after["nested_sources"], 1);
    assert_eq!(after["indexed_items"], 0);
    let results = search();
    assert_eq!(results.as_array().unwrap().len(), 1);
    assert_eq!(results[0]["relative_path"], "exports-work/public.md");
    assert_eq!(fs::read_to_string(file).unwrap(), "amaryllis private copy");
    command(home, &["source", "remove", "nested"]);
    protect("--remove");
    assert_eq!(search().as_array().unwrap().len(), 1);
    command(home, &["sync"]);
    assert_eq!(search().as_array().unwrap().len(), 3);
}

#[test]
fn a_legacy_catalog_is_only_cleaned_on_writable_open() {
    let tmp = TempDir::new().unwrap();
    let home = tmp.path();
    let root = home.join("workspace");
    let store = root.join("custom");
    write(
        &store.join("sessions/one/facts.json"),
        r#"{"project":"orchid"}"#,
    );
    write(&root.join("old.md"), "orchid stale");
    command(
        home,
        &["source", "add", root.to_str().unwrap(), "--name", "docs"],
    );
    command(home, &["sync"]);
    archive(&store);
    let db = home.join("db.sqlite");
    let conn = rusqlite::Connection::open(&db).unwrap();
    conn.execute_batch(
        "UPDATE items SET status='stale' WHERE relative_path='old.md';
        DROP TABLE IF EXISTS protected_paths; PRAGMA user_version=8;",
    )
    .unwrap();
    drop(conn);
    let before = fs::read(&db).unwrap();
    let report = command(
        home,
        &["source", "protect", "--check", store.to_str().unwrap()],
    );
    assert_eq!(report["indexed_items"], 1);
    assert_eq!(fs::read(&db).unwrap(), before);
    assert!(
        command(home, &["search", "orchid"])
            .as_array()
            .unwrap()
            .is_empty()
    );
    let conn = rusqlite::Connection::open(db).unwrap();
    for table in ["interpretations", "interpretations_fts", "interpreter_runs"] {
        let count: i64 = conn
            .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 0, "{table}");
    }
}

#[cfg(unix)]
#[test]
fn aliases_and_future_icloud_files_respect_component_boundaries() {
    let tmp = TempDir::new().unwrap();
    let home = tmp.path();
    let root = home.join("drive");
    let alias = home.join("alias");
    fs::create_dir(&root).unwrap();
    std::os::unix::fs::symlink(&root, &alias).unwrap();
    command(
        home,
        &[
            "source",
            "add",
            root.to_str().unwrap(),
            "--kind",
            "icloud-drive",
            "--name",
            "cloud",
        ],
    );
    // Protect through an alias before either file exists.
    command(
        home,
        &[
            "source",
            "protect",
            "--add",
            alias.join("private.md").to_str().unwrap(),
            "--add",
            alias.join("nested").to_str().unwrap(),
        ],
    );
    write(&root.join(".private.md.icloud"), "");
    write(&root.join("nested/one.md"), "peony private");
    write(&root.join("nested-copy/two.md"), "peony public");
    let sync = command(home, &["sync"]);
    assert_eq!(sync[0]["indexed"], 1);
    let report = command(
        home,
        &[
            "source",
            "protect",
            "--check",
            root.join("nested/one.md").to_str().unwrap(),
        ],
    );
    assert_eq!(report["unprotected_paths"], 0);
    assert_eq!(report["indexed_items"], 0);
    let results = command(home, &["search", "peony"]);
    assert_eq!(results.as_array().unwrap().len(), 1);
    assert_eq!(results[0]["relative_path"], "nested-copy/two.md");
}

#[test]
fn cleanup_failure_rolls_back_both_the_rule_and_derived_content() {
    let tmp = TempDir::new().unwrap();
    let home = tmp.path();
    let root = home.join("docs");
    let file = root.join("private.md");
    write(&file, "camellia archived");
    command(
        home,
        &["source", "add", root.to_str().unwrap(), "--name", "docs"],
    );
    command(home, &["sync"]);
    let db = home.join("db.sqlite");
    let conn = rusqlite::Connection::open(&db).unwrap();
    conn.execute_batch(
        "CREATE TRIGGER fail_cleanup BEFORE DELETE ON items
                         BEGIN SELECT RAISE(ABORT, 'simulated storage failure'); END;",
    )
    .unwrap();
    let status = common::eidx_bin()
        .env("HOME", home)
        .env_remove("DISTILL_HOME")
        .arg("--catalog")
        .arg(&db)
        .args(["source", "protect", "--add"])
        .arg(&file)
        .output()
        .unwrap();
    assert!(!status.status.success());
    assert!(
        command(home, &["source", "protect"])
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        command(home, &["search", "camellia"])
            .as_array()
            .unwrap()
            .len(),
        1
    );
    conn.execute_batch("DROP TRIGGER fail_cleanup").unwrap();
    let result = command(
        home,
        &["source", "protect", "--add", file.to_str().unwrap()],
    );
    assert_eq!(result["removed_items"], 1);
    assert!(
        command(home, &["search", "camellia"])
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert_eq!(fs::read_to_string(file).unwrap(), "camellia archived");
}
