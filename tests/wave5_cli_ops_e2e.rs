//! Wave 5 end-to-end tests for day-two Owner commands: `eidx status`
//! (per-Source breakdown), `eidx compact` (Catalog maintenance), and
//! `eidx completions <shell>`.

mod common;

use common::{DeterministicVisual, eidx_bin, fast_stub_interpreters};
use everyindex::catalog::{Catalog, SearchQuery};
use everyindex::interpreter::DecisionResult;
use serde_json::{Value, json};
use std::path::Path;
use tempfile::TempDir;

/// Builds a Catalog with two Sources: `alpha` (a note + an image, one Decision)
/// and `beta` (a note). Returns the Catalog path.
fn seeded_catalog(tmp: &TempDir) -> std::path::PathBuf {
    let catalog_path = tmp.path().join("catalog.sqlite");
    let dir_a = tmp.path().join("alpha");
    let dir_b = tmp.path().join("beta");
    std::fs::create_dir_all(&dir_a).unwrap();
    std::fs::create_dir_all(&dir_b).unwrap();
    std::fs::write(dir_a.join("alpha.txt"), "ALPHA_STATUS_TOKEN_801 memo").unwrap();
    std::fs::write(dir_a.join("photo.png"), b"fake-png-bytes").unwrap();
    std::fs::write(dir_b.join("beta.txt"), "BETA_STATUS_TOKEN_802 design doc").unwrap();

    let mut catalog = Catalog::open(&catalog_path).unwrap();
    catalog
        .register_local_source(&dir_a, Some("alpha"))
        .unwrap();
    catalog.register_local_source(&dir_b, Some("beta")).unwrap();
    let suite = fast_stub_interpreters().with_visual(Box::new(DeterministicVisual::default()));
    catalog.sync_source("alpha", &suite).unwrap();
    catalog.sync_source("beta", &suite).unwrap();
    let alpha = catalog
        .search(&SearchQuery::new("ALPHA_STATUS_TOKEN_801"))
        .unwrap();
    let dec = DecisionResult::noul("is_clutter", "1", "clef-flash", 0.91).unwrap();
    catalog
        .store_decision(alpha[0].item_id, None, &dec)
        .unwrap();
    catalog_path
}

fn file_fingerprint(path: &Path) -> (u64, std::time::SystemTime) {
    let meta = std::fs::metadata(path).unwrap();
    (meta.len(), meta.modified().unwrap())
}

#[test]
fn status_json_reports_catalog_totals_and_per_source_breakdown() {
    let tmp = TempDir::new().unwrap();
    let catalog_path = seeded_catalog(&tmp);

    let out = eidx_bin()
        .args([
            "--catalog",
            catalog_path.to_str().unwrap(),
            "--json",
            "status",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "eidx status failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["catalog_exists"], json!(true));
    let stats = &report["stats"];
    assert_eq!(stats["sources"], json!(2));
    assert_eq!(stats["active_items"], json!(3));
    assert_eq!(stats["decisions"], json!(1));

    let per_source = stats["per_source"].as_array().expect("per_source array");
    assert_eq!(per_source.len(), 2);
    let alpha = &per_source[0];
    assert_eq!(alpha["name"], json!("alpha"));
    assert_eq!(alpha["kind"], json!("local_folder"));
    assert_eq!(alpha["active_items"], json!(2));
    assert_eq!(alpha["stale_items"], json!(0));
    assert_eq!(alpha["embeddings"], json!(1));
    assert_eq!(alpha["decisions"], json!(1));
    assert!(alpha["interpretations"].as_u64().unwrap() >= 1);
    assert!(alpha["indexed_bytes"].as_u64().unwrap() > 0);
    assert!(alpha["last_synced_at_ms"].as_i64().is_some());

    let beta = &per_source[1];
    assert_eq!(beta["name"], json!("beta"));
    assert_eq!(beta["active_items"], json!(1));
    assert_eq!(beta["embeddings"], json!(0));
    assert_eq!(beta["decisions"], json!(0));
}

#[test]
fn status_human_output_lists_each_source_row() {
    let tmp = TempDir::new().unwrap();
    let catalog_path = seeded_catalog(&tmp);

    let out = eidx_bin()
        .args(["--catalog", catalog_path.to_str().unwrap(), "status"])
        .output()
        .unwrap();
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("Catalog:"), "missing header: {stdout}");
    assert!(stdout.contains("SOURCE"), "missing table header: {stdout}");
    let alpha_row = stdout
        .lines()
        .find(|l| l.starts_with("alpha"))
        .unwrap_or_else(|| panic!("missing alpha row: {stdout}"));
    assert!(alpha_row.contains("local"), "alpha row: {alpha_row}");
    assert!(alpha_row.contains("ago"), "alpha row: {alpha_row}");
    assert!(stdout.lines().any(|l| l.starts_with("beta")));
}

#[test]
fn status_never_creates_or_modifies_a_catalog() {
    let tmp = TempDir::new().unwrap();
    let missing = tmp.path().join("nested").join("missing.sqlite");

    let out = eidx_bin()
        .args(["--catalog", missing.to_str().unwrap(), "--json", "status"])
        .output()
        .unwrap();
    assert!(out.status.success());
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["catalog_exists"], json!(false));
    assert!(report["stats"].is_null());
    assert!(!missing.exists(), "status must not create a Catalog");
    assert!(!missing.parent().unwrap().exists());

    let human = eidx_bin()
        .args(["--catalog", missing.to_str().unwrap(), "status"])
        .output()
        .unwrap();
    assert!(human.status.success());
    assert!(String::from_utf8_lossy(&human.stdout).contains("eidx source add"));

    // An existing, closed Catalog is left byte-for-byte untouched with no sidecars.
    let catalog_path = seeded_catalog(&tmp);
    let before = file_fingerprint(&catalog_path);
    let out = eidx_bin()
        .args(["--catalog", catalog_path.to_str().unwrap(), "status"])
        .output()
        .unwrap();
    assert!(out.status.success());
    assert_eq!(file_fingerprint(&catalog_path), before);
    assert!(!tmp.path().join("catalog.sqlite-wal").exists());
    assert!(!tmp.path().join("catalog.sqlite-shm").exists());
}

#[test]
fn compact_reclaims_space_after_source_remove_and_keeps_search_working() {
    let tmp = TempDir::new().unwrap();
    let catalog_path = tmp.path().join("catalog.sqlite");
    let bulky = tmp.path().join("bulky");
    let keep = tmp.path().join("keep");
    std::fs::create_dir_all(&bulky).unwrap();
    std::fs::create_dir_all(&keep).unwrap();
    for i in 0..300 {
        let body: String = (0..400).map(|w| format!("bulk{i}word{w} ")).collect();
        std::fs::write(bulky.join(format!("note_{i}.txt")), body).unwrap();
    }
    std::fs::write(keep.join("keep.txt"), "KEEP_COMPACT_TOKEN_901 roadmap").unwrap();
    std::fs::write(keep.join("lighthouse.png"), b"fake-png-bytes").unwrap();

    {
        let mut catalog = Catalog::open(&catalog_path).unwrap();
        catalog
            .register_local_source(&bulky, Some("bulky"))
            .unwrap();
        catalog.register_local_source(&keep, Some("keep")).unwrap();
        let suite = fast_stub_interpreters().with_visual(Box::new(DeterministicVisual::default()));
        catalog.sync_all_sources(&suite).unwrap();
        catalog.remove_source("bulky").unwrap();
    }

    let out = eidx_bin()
        .args([
            "--catalog",
            catalog_path.to_str().unwrap(),
            "--json",
            "compact",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "eidx compact failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    let before =
        report["bytes_before"].as_u64().unwrap() + report["wal_bytes_before"].as_u64().unwrap();
    let after =
        report["bytes_after"].as_u64().unwrap() + report["wal_bytes_after"].as_u64().unwrap();
    assert!(after < before, "compact should reclaim space: {report}");
    assert_eq!(report["wal_bytes_after"], json!(0));
    assert!(report["reclaimed_bytes"].as_i64().unwrap() > 0);
    assert_eq!(
        std::fs::metadata(&catalog_path).unwrap().len(),
        report["bytes_after"].as_u64().unwrap()
    );

    // Source files are untouched and both lexical (FTS5) and visual (sqlite-vec) search still work.
    assert_eq!(
        std::fs::read_to_string(keep.join("keep.txt")).unwrap(),
        "KEEP_COMPACT_TOKEN_901 roadmap"
    );
    assert_eq!(std::fs::read_dir(&bulky).unwrap().count(), 300);
    let catalog = Catalog::open(&catalog_path).unwrap();
    let lexical = catalog
        .search(&SearchQuery::new("KEEP_COMPACT_TOKEN_901"))
        .unwrap();
    assert_eq!(lexical.len(), 1);
    assert!(
        catalog
            .search(&SearchQuery::new("bulk7word3"))
            .unwrap()
            .is_empty()
    );
    let catalog = catalog.with_visual_interpreter(Box::new(DeterministicVisual::default()));
    let visual = catalog
        .search(&SearchQuery::new("lighthouse.png").with_min_visual_similarity(0.99))
        .unwrap();
    assert!(
        visual.iter().any(|m| m.relative_path == "lighthouse.png"),
        "visual search should survive VACUUM: {visual:?}"
    );
    let stats = catalog.stats().unwrap();
    assert_eq!(stats.sources, 1);
    assert_eq!(stats.embeddings, 1);
}

#[test]
fn compact_human_output_summarizes_reclaimed_space() {
    let tmp = TempDir::new().unwrap();
    let catalog_path = seeded_catalog(&tmp);
    let out = eidx_bin()
        .args(["--catalog", catalog_path.to_str().unwrap(), "compact"])
        .output()
        .unwrap();
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("Compacted Catalog"), "got: {stdout}");
    assert!(stdout.contains("Source files on disk were not modified"));
}

#[test]
fn compact_on_missing_catalog_errors_without_creating_it() {
    let tmp = TempDir::new().unwrap();
    let missing = tmp.path().join("missing.sqlite");
    let out = eidx_bin()
        .args(["--catalog", missing.to_str().unwrap(), "compact"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("no Catalog"));
    assert!(!missing.exists());
}

#[test]
fn completions_print_shell_scripts_without_touching_a_catalog() {
    let tmp = TempDir::new().unwrap();
    let missing = tmp.path().join("never.sqlite");
    for (shell, marker) in [
        ("zsh", "#compdef eidx"),
        ("bash", "_eidx()"),
        ("fish", "complete -c eidx"),
    ] {
        let out = eidx_bin()
            .args(["--catalog", missing.to_str().unwrap(), "completions", shell])
            .output()
            .unwrap();
        assert!(out.status.success(), "completions {shell} failed");
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(stdout.contains(marker), "{shell} script missing {marker}");
        assert!(stdout.contains("status") && stdout.contains("compact"));
        assert!(
            stdout.contains("source-kind"),
            "{shell} missing source-kind"
        );
    }
    assert!(!missing.exists());
}

#[test]
fn completions_into_a_closed_pipe_exit_quietly() {
    // `eidx completions zsh | head -5` closes the pipe early; that must not panic.
    let mut child = eidx_bin()
        .args(["completions", "zsh"])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    drop(child.stdout.take());
    let out = child.wait_with_output().unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!stderr.contains("panicked"), "{stderr}");
    assert!(out.status.success(), "{stderr}");
}
