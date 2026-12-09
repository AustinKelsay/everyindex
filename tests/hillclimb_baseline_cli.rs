//! Baseline regeneration through the public evaluation CLI, using synthetic aggregates only.
use serde_json::{Value, json};
use std::path::Path;
use std::process::{Command, Output};
use tempfile::TempDir;

fn run(dir: &Path, configs: &[&str], merge: bool) -> Output {
    let mut cmd = Command::new("python3");
    cmd.arg(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/evals/hillclimb/run_eval.py"
    ))
    .arg("--write-baseline")
    .arg(dir.join("baseline.json"));
    if merge {
        cmd.arg("--merge");
    }
    cmd.arg("--from");
    for name in configs {
        cmd.arg(format!("{name}={}", dir.join("result.json").display()));
    }
    cmd.output().unwrap()
}

fn fixture() -> TempDir {
    let dir = TempDir::new().unwrap();
    std::fs::write(dir.path().join("result.json"), serde_json::to_vec(&json!({
        "meta": {"split":"all", "queries_sha256":"synthetic", "equivalents_sha256":null, "semantic":true},
        "queries": [{"split":"dev", "modality":"doc", "style":"question", "rank":1, "latency_ms":1.0}]
    })).unwrap()).unwrap();
    assert!(
        run(dir.path(), &["lexical", "semantic", "rerank"], false)
            .status
            .success()
    );
    dir
}

#[test]
fn baseline_writer_replaces_unlisted_configs_by_default() {
    let dir = fixture();
    let output = run(dir.path(), &["lexical", "semantic"], false);
    assert!(output.status.success());
    let baseline: Value =
        serde_json::from_slice(&std::fs::read(dir.path().join("baseline.json")).unwrap()).unwrap();
    assert!(baseline["configs"].get("rerank").is_none());
}

#[test]
fn baseline_writer_merges_only_explicitly_and_reports_kept_configs() {
    let dir = fixture();
    let before: Value =
        serde_json::from_slice(&std::fs::read(dir.path().join("baseline.json")).unwrap()).unwrap();
    let output = run(dir.path(), &["rerank"], true);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("kept configs: lexical, semantic"));
    let after: Value =
        serde_json::from_slice(&std::fs::read(dir.path().join("baseline.json")).unwrap()).unwrap();
    for name in ["lexical", "semantic"] {
        assert_eq!(before["configs"][name], after["configs"][name]);
    }
}
