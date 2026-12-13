//! Reranking is on by default (ADR 0014 amendment, 2026-12-09), but a search never downloads
//! the model: `eidx sync` and `eidx fetch-rerank-model` fetch it, and a search without the
//! cached weights skips reranking silently. A fake `uv`-launched helper stands in for MLX;
//! `HF_HUB_CACHE` points at a throwaway cache, so none of these tests touches the real one.

mod common;

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use tempfile::TempDir;

/// Pinned model revision; `rerank_helper_and_cli.rs` checks it against the helper.
const REVISION: &str = "adea566fa8d913bf78bbded001f9419e21c62cf8";

/// Whether this host can run the reranker helper at all (the tests below that expect the
/// helper to be launched only hold there).
const RUNS_HELPER: bool = cfg!(all(target_os = "macos", target_arch = "aarch64"));

struct Fixture {
    tmp: TempDir,
}

impl Fixture {
    fn new() -> Self {
        let tmp = TempDir::new().unwrap();
        let notes = tmp.path().join("notes");
        std::fs::create_dir_all(&notes).unwrap();
        for (name, body) in [
            (
                "a.txt",
                "orchard budget alpha ordinary notes with enough searchable text",
            ),
            (
                "b.txt",
                "orchard budget preferred notes with enough searchable text for ranking",
            ),
        ] {
            std::fs::write(notes.join(name), body).unwrap();
        }
        // Fake helper: records each launch in `served`, each `--fetch` in `fetched`.
        std::fs::create_dir_all(tmp.path().join("helper")).unwrap();
        std::fs::write(
            tmp.path().join("helper/rerank.py"),
            r#"import json, os, sys
here = os.path.dirname(os.path.abspath(__file__))
if "--fetch" in sys.argv:
    open(os.path.join(here, "..", "fetched"), "a").write("x\n")
    sys.exit(0)
open(os.path.join(here, "..", "served"), "a").write("x\n")
for line in sys.stdin:
    r = json.loads(line)
    if r["op"] == "ping":
        print(json.dumps({"ok": True, "model": "fake"}), flush=True)
    else:
        print(json.dumps({"ok": True, "scores": [0.9 if "preferred" in d else 0.1 for d in r["documents"]]}), flush=True)
"#,
        )
        .unwrap();
        let fixture = Self { tmp };
        let out = fixture.eidx(
            &[("EIDX_RERANK", "0")],
            &["source", "add"],
            &[fixture.notes().to_str().unwrap(), "--name", "notes"],
        );
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let out = fixture.eidx(&[("EIDX_RERANK", "0")], &["sync"], &[]);
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        fixture
    }

    fn notes(&self) -> PathBuf {
        self.tmp.path().join("notes")
    }

    fn hub(&self) -> PathBuf {
        self.tmp.path().join("hub")
    }

    /// Makes the pinned model look cached, as a finished download would.
    fn cache_model(&self) {
        let snapshot = self
            .hub()
            .join("models--arthurcollet--Qwen3-VL-Reranker-2B-mlx-4bit/snapshots")
            .join(REVISION);
        std::fs::create_dir_all(&snapshot).unwrap();
        for file in [
            "config.json",
            "tokenizer.json",
            "tokenizer_config.json",
            "model.safetensors",
        ] {
            std::fs::write(snapshot.join(file), "{}").unwrap();
        }
    }

    /// A snapshot a stalled or interrupted download could leave: weights but no tokenizer.
    fn cache_incomplete_model(&self) {
        self.cache_model();
        let snapshot = self
            .hub()
            .join("models--arthurcollet--Qwen3-VL-Reranker-2B-mlx-4bit/snapshots")
            .join(REVISION);
        std::fs::remove_file(snapshot.join("tokenizer.json")).unwrap();
    }

    fn launches(&self) -> usize {
        count(&self.tmp.path().join("served"))
    }

    fn fetches(&self) -> usize {
        count(&self.tmp.path().join("fetched"))
    }

    /// `eidx` in default configuration (reranking on) unless `env` says otherwise, with the
    /// fake helper, an empty-by-default Hugging Face cache, and semantic search off.
    fn eidx(&self, env: &[(&str, &str)], command: &[&str], tail: &[&str]) -> Output {
        let mut cmd = Command::new(common::eidx_bin_path());
        cmd.current_dir(self.tmp.path())
            .env("EIDX_SEMANTIC", "0")
            .env_remove("EIDX_RERANK")
            .env_remove("EIDX_RERANK_MODEL_PATH")
            .env("HF_HUB_CACHE", self.hub())
            .env(
                "EIDX_RERANK_HELPER",
                self.tmp.path().join("helper/rerank.py"),
            );
        for (k, v) in env {
            cmd.env(k, v);
        }
        cmd.arg("--catalog")
            .arg(self.tmp.path().join("catalog.sqlite"))
            .args(command)
            .args(tail)
            .output()
            .unwrap()
    }

    fn search(&self, env: &[(&str, &str)], flags: &[&str]) -> Output {
        let mut cmd = Command::new(common::eidx_bin_path());
        cmd.current_dir(self.tmp.path())
            .env("EIDX_SEMANTIC", "0")
            .env_remove("EIDX_RERANK")
            .env_remove("EIDX_RERANK_MODEL_PATH")
            .env("HF_HUB_CACHE", self.hub())
            .env(
                "EIDX_RERANK_HELPER",
                self.tmp.path().join("helper/rerank.py"),
            );
        for (k, v) in env {
            cmd.env(k, v);
        }
        let out = cmd
            .args(flags)
            .arg("--catalog")
            .arg(self.tmp.path().join("catalog.sqlite"))
            .args(["search", "orchard budget"])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        out
    }
}

fn count(marker: &Path) -> usize {
    std::fs::read_to_string(marker).map_or(0, |s| s.lines().count())
}

#[test]
fn search_reranks_by_default_when_the_model_is_cached() {
    if !RUNS_HELPER {
        return;
    }
    let f = Fixture::new();
    f.cache_model();
    f.search(&[], &[]);
    assert_eq!(
        f.launches(),
        1,
        "default search must use the reranker helper"
    );
    assert_eq!(f.fetches(), 0);
}

#[test]
fn search_never_launches_the_helper_when_the_model_is_not_cached() {
    let f = Fixture::new();
    for (env, flags) in [
        (vec![], vec![]),
        (vec![("EIDX_RERANK", "1")], vec![]),
        (vec![], vec!["--rerank"]),
    ] {
        let out = f.search(&env, &flags);
        assert!(
            !out.stdout.is_empty(),
            "search still answers without the model"
        );
    }
    assert_eq!(f.launches(), 0, "no helper, so no first-search download");
    assert_eq!(f.fetches(), 0, "search never fetches");
}

#[test]
fn no_rerank_flag_and_env_turn_reranking_off() {
    let f = Fixture::new();
    f.cache_model();
    f.search(&[], &["--no-rerank"]);
    f.search(&[("EIDX_RERANK", "0")], &[]);
    f.search(&[], &["--rerank=false"]);
    assert_eq!(f.launches(), 0);
}

#[test]
fn sync_fetches_a_missing_model_only_when_reranking_is_on() {
    let f = Fixture::new();
    for off in [vec![("EIDX_RERANK", "0")], vec![("EIDX_RERANK", "false")]] {
        assert!(f.eidx(&off, &["sync"], &[]).status.success());
    }
    assert!(f.eidx(&[], &["--no-rerank", "sync"], &[]).status.success());
    assert_eq!(f.fetches(), 0, "off means no download");
    if !RUNS_HELPER {
        return;
    }
    let out = f.eidx(&[], &["sync"], &[]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(f.fetches(), 1);
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("1796 MB"),
        "sync says what it is downloading: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    f.cache_model();
    assert!(f.eidx(&[], &["sync"], &[]).status.success());
    assert_eq!(f.fetches(), 1, "a cached model is not fetched again");
}

#[test]
fn fetch_command_runs_the_helper_fetch_and_doctor_reports_the_model() {
    if !RUNS_HELPER {
        return;
    }
    let f = Fixture::new();
    let doctor = |f: &Fixture, env: &[(&str, &str)]| {
        let out = f.eidx(env, &["--json", "doctor"], &[]);
        let checks: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        checks["checks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["name"] == "rerank_model")
            .unwrap_or_else(|| panic!("doctor lists rerank_model: {checks}"))
            .clone()
    };
    let missing = doctor(&f, &[]);
    assert_eq!(missing["status"], "warn");
    assert!(missing["detail"].as_str().unwrap().contains("missing"));
    assert!(
        missing["hint"]
            .as_str()
            .unwrap()
            .contains("eidx fetch-rerank-model")
    );
    assert_eq!(f.fetches(), 0, "doctor never downloads");

    let out = f.eidx(&[], &["fetch-rerank-model"], &[]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(f.fetches(), 1);

    f.cache_model();
    assert_eq!(doctor(&f, &[])["detail"], "cached");
    let out = f.eidx(&[], &["fetch-rerank-model"], &[]);
    assert!(out.status.success());
    assert_eq!(f.fetches(), 1, "already cached");
    assert_eq!(
        doctor(&f, &[("EIDX_RERANK", "0")])["detail"],
        "reranking is off"
    );
}

#[test]
fn launchd_plist_carries_no_rerank_only_when_it_is_off() {
    let f = Fixture::new();
    let plist = |env: &[(&str, &str)]| {
        let out = f.eidx(
            env,
            &[
                "launchd",
                "print",
                "--label",
                "com.test.eidx",
                "--interval-secs",
                "180",
            ],
            &[],
        );
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    };
    assert!(!plist(&[]).contains("rerank"));
    assert!(plist(&[("EIDX_RERANK", "0")]).contains("<string>--no-rerank</string>"));
}

#[test]
fn an_incomplete_snapshot_is_not_cached_and_fetch_repairs_it() {
    if !RUNS_HELPER {
        return;
    }
    let f = Fixture::new();
    f.cache_incomplete_model();
    f.search(&[], &[]);
    assert_eq!(
        f.launches(),
        0,
        "a snapshot missing tokenizer.json must not start the helper"
    );
    let out = f.eidx(&[], &["--json", "doctor"], &[]);
    assert!(String::from_utf8_lossy(&out.stdout).contains("missing"));
    let out = f.eidx(&[], &["fetch-rerank-model"], &[]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        f.fetches(),
        1,
        "fetch must repair, not report 'already cached'"
    );
}

#[test]
fn doctor_with_the_rerank_flag_reports_the_model_even_when_the_environment_turns_it_off() {
    if !RUNS_HELPER {
        return;
    }
    let f = Fixture::new();
    let detail = |args: &[&str]| {
        let out = f.eidx(&[("EIDX_RERANK", "0")], args, &[]);
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    assert!(detail(&["--json", "doctor"]).contains("reranking is off"));
    assert!(detail(&["--rerank", "--json", "doctor"]).contains("missing"));
    f.cache_model();
    assert!(detail(&["--rerank", "--json", "doctor"]).contains("\"cached\""));
}

#[test]
fn launchd_plist_forwards_the_hugging_face_cache_location() {
    let f = Fixture::new();
    let plist = |env: &[(&str, &str)], remove: &[&str]| {
        let mut cmd = Command::new(common::eidx_bin_path());
        cmd.current_dir(f.tmp.path())
            .env("EIDX_SEMANTIC", "0")
            .env("EIDX_RERANK", "0");
        for key in remove {
            cmd.env_remove(key);
        }
        for (k, v) in env {
            cmd.env(k, v);
        }
        let out = cmd
            .arg("--catalog")
            .arg(f.tmp.path().join("catalog.sqlite"))
            .args([
                "launchd",
                "print",
                "--label",
                "com.test.eidx",
                "--interval-secs",
                "180",
            ])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    };
    let unset = plist(&[], &["HF_HOME", "HF_HUB_CACHE"]);
    assert!(!unset.contains("HF_HOME") && !unset.contains("HF_HUB_CACHE"));
    let set = plist(
        &[
            ("HF_HOME", "/Volumes/Models/hf home"),
            ("HF_HUB_CACHE", "/Volumes/Models/hub"),
        ],
        &[],
    );
    assert!(
        set.contains("<key>HF_HOME</key>\n    <string>/Volumes/Models/hf home</string>"),
        "{set}"
    );
    assert!(
        set.contains("<key>HF_HUB_CACHE</key>\n    <string>/Volumes/Models/hub</string>"),
        "{set}"
    );
    assert!(set.contains("<key>PATH</key>"));
}
