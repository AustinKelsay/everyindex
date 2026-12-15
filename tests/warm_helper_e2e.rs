#![cfg(unix)]
mod common;

use serde_json::{Value, json};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

fn request(path: &Path, op: &str) -> Value {
    let mut stream = UnixStream::connect(path).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    writeln!(stream, "{}", json!({"op": op})).unwrap();
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line).unwrap();
    serde_json::from_str(&line).unwrap()
}

fn wait_for(mut predicate: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !predicate() {
        assert!(
            Instant::now() < deadline,
            "helper did not reach expected state"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn bundled_socket_protocol_is_private_and_shuts_down_without_mlx() {
    let dir = tempfile::tempdir_in("/tmp").unwrap();
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
    let path = dir.path().join("helper.sock");
    for script in ["clipstral/clipstral_embed.py", "rerank/rerank.py"] {
        let mut child = Command::new("python3")
            .arg(common::repo_root().join("helpers").join(script))
            .arg("--socket")
            .arg(&path)
            .args(["--idle-timeout", "2"])
            .spawn()
            .unwrap();
        wait_for(|| {
            assert_eq!(child.try_wait().unwrap(), None);
            UnixStream::connect(&path).is_ok()
        });
        let ping = request(&path, "ping");
        assert_eq!(ping["pid"], child.id());
        assert_eq!(ping["idle_timeout"], 2);
        assert!(ping["model"].is_string());
        assert_eq!(fs::symlink_metadata(&path).unwrap().mode() & 0o777, 0o600);
        assert_eq!(request(&path, "nonsense")["ok"], false);
        assert_eq!(request(&path, "shutdown"), json!({"ok":true}));
        wait_for(|| child.try_wait().unwrap().is_some());
        assert!(child.wait().unwrap().success());
        assert!(!path.exists());
    }
}

struct Fixture(tempfile::TempDir);

impl Fixture {
    fn new() -> Self {
        let tmp = tempfile::tempdir_in("/tmp").unwrap();
        fs::write(tmp.path().join("fake.py"), r#"
import json, os, sys, time
from pathlib import Path
kind = sys.argv.pop(1)
base = Path(__file__).parent
with (base / 'launches').open('a') as log:
    print(kind, os.getpid(), '--socket' in sys.argv, os.getenv('HF_HUB_OFFLINE'), os.getenv('UV_OFFLINE'), file=log)
sys.path.insert(0, os.environ['HELPERS'] + '/' + kind)
time.sleep(.08)
if kind == 'clipstral':
    import clipstral_embed as helper
    helper.ClipstralMlxEngine.embed_text = lambda self, text: [1.] + [0.] * 1023
    helper.ClipstralMlxEngine.embed_image = lambda self, path: [1.] + [0.] * 1023
else:
    import rerank as helper
    class Stub:
        def score(self, query, documents):
            return [0.95 if 'preferred' in d else 0.01 for d in documents]
        def score_images(self, query, image_paths, texts=None):
            return [0.5] * len(image_paths)
    helper.Reranker = Stub
helper.main()
"#).unwrap();
        let docs = tmp.path().join("docs");
        fs::create_dir(&docs).unwrap();
        fs::write(docs.join("photo.png"), b"synthetic").unwrap();
        fs::write(
            docs.join("a.txt"),
            "orchard ordinary notes about the summer planting season",
        )
        .unwrap();
        fs::write(
            docs.join("b.txt"),
            "orchard preferred notes about the summer planting season",
        )
        .unwrap();
        let mut catalog =
            everyindex::catalog::Catalog::open(tmp.path().join("search.sqlite")).unwrap();
        catalog.register_local_source(&docs, Some("docs")).unwrap();
        let suite = everyindex::interpreter::InterpreterSuite::new(
            Box::new(common::NoopOcr),
            Box::new(common::NoopPdf),
        )
        .with_visual(Box::new(common::DeterministicVisual::default()));
        catalog.sync_source("docs", &suite).unwrap();
        Self(tmp)
    }

    fn dir(&self) -> std::path::PathBuf {
        self.0.path().join("run")
    }

    fn command(&self) -> Command {
        let mut cmd = common::eidx_bin();
        cmd.env("HELPERS", common::repo_root().join("helpers"))
            .env("HF_HUB_CACHE", self.0.path().join("empty-hub"))
            .env("EIDX_CATALOG", self.0.path().join("unused.sqlite"))
            .env("EIDX_HELPER_DIR", self.dir())
            .env_remove("EIDX_WARM_HELPER");
        cmd
    }

    fn search(&self) -> Command {
        let mut cmd = self.command();
        cmd.env("EIDX_CATALOG", self.0.path().join("search.sqlite"))
            .env(
                "EIDX_CLIPSTRAL_CMD",
                format!(
                    "python3 {}/fake.py clipstral --idle-timeout 2",
                    self.0.path().display()
                ),
            )
            .args(["search", "orchard"]);
        cmd
    }

    fn status(&self) -> Vec<Value> {
        serde_json::from_slice(&run(self.command().args(["helper", "status", "--json"]))).unwrap()
    }

    fn launches(&self) -> String {
        fs::read_to_string(self.0.path().join("launches")).unwrap()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = self.command().args(["helper", "stop"]).output();
    }
}

fn run(cmd: &mut Command) -> Vec<u8> {
    let out = cmd.output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    out.stdout
}

#[test]
fn separate_searches_reuse_one_offline_process_and_management_never_opens_a_catalog() {
    let f = Fixture::new();
    run(&mut f.search());
    run(&mut f.search());
    assert_eq!(f.launches().lines().count(), 1);
    let rows = f.status();
    assert_eq!(rows.len(), 1);
    let pid = rows[0]["pid"].as_u64().unwrap();
    assert_eq!(f.launches(), format!("clipstral {pid} True 1 1\n"));
    assert_eq!(rows[0]["kind"], "clipstral");
    assert_eq!(rows[0]["idle_timeout"], 2);
    assert!(rows[0]["model"].is_string());
    assert_eq!(rows[0]["ready"], true);
    assert_eq!(fs::symlink_metadata(f.dir()).unwrap().mode() & 0o777, 0o700);
    let text = String::from_utf8(run(f.command().args(["helper", "status"]))).unwrap();
    assert!(text.contains(&pid.to_string()));
    run(f.command().args(["helper", "stop"]));
    assert!(f.status().is_empty());
    assert!(!f.0.path().join("unused.sqlite").exists());
    assert_eq!(f.launches().lines().count(), 1);
}

#[test]
fn reranker_shares_one_offline_worker_across_cli_searches() {
    let f = Fixture::new();
    for _ in 0..2 {
        let out = run(f
            .command()
            .env("EIDX_CATALOG", f.0.path().join("search.sqlite"))
            .env("EIDX_RERANK", "1")
            .env(
                "EIDX_RERANK_CMD",
                format!(
                    "python3 {}/fake.py rerank --idle-timeout 2",
                    f.0.path().display()
                ),
            )
            .args(["search", "orchard", "--json"]));
        let text = String::from_utf8(out).unwrap();
        assert!(
            text.find("b.txt").unwrap() < text.find("a.txt").unwrap(),
            "{text}"
        );
    }
    assert_eq!(f.launches().lines().count(), 1);
    let rows = f.status();
    assert_eq!(rows[0]["kind"], "rerank");
    assert_eq!(
        f.launches(),
        format!("rerank {} True 1 1\n", rows[0]["pid"])
    );
}

#[test]
fn simultaneous_cold_callers_launch_only_once() {
    let f = Fixture::new();
    let gate = std::sync::Barrier::new(6);
    std::thread::scope(|scope| {
        for _ in 0..6 {
            scope.spawn(|| {
                let mut cmd = f.search();
                gate.wait();
                run(&mut cmd);
            });
        }
    });
    assert_eq!(f.launches().lines().count(), 1);
    assert_eq!(f.status().len(), 1);
}

#[test]
fn idle_exit_unlinks_socket_even_with_a_partial_line() {
    let f = Fixture::new();
    run(&mut f.search());
    let status = f.status();
    let path = Path::new(status[0]["socket"].as_str().unwrap());
    let mut wedged = UnixStream::connect(path).unwrap();
    wedged.write_all(b"{").unwrap();
    wait_for(|| !path.exists());
    assert!(f.status().is_empty());
    run(&mut f.search());
    assert_ne!(status[0]["pid"], f.status()[0]["pid"]);
}

#[test]
fn direct_mode_and_custom_commands_do_not_create_a_runtime_directory() {
    let f = Fixture::new();
    assert!(f.status().is_empty());
    run(f.search().env("EIDX_WARM_HELPER", "0"));
    run(f.search().env_remove("EIDX_HELPER_DIR"));
    assert!(!f.dir().exists());
    assert_eq!(f.launches().matches("False 1 1").count(), 2);
}

#[test]
fn crash_recovery_replaces_a_stale_socket_but_never_a_symlink() {
    let f = Fixture::new();
    run(&mut f.search());
    let status = f.status();
    let path = Path::new(status[0]["socket"].as_str().unwrap());
    let pid = status[0]["pid"].as_i64().unwrap() as i32;
    assert!(pid > 1);
    // SAFETY: this is the process launched by the test fixture.
    assert_eq!(unsafe { libc::kill(pid, libc::SIGKILL) }, 0);
    wait_for(|| UnixStream::connect(path).is_err());
    assert!(path.exists());
    run(&mut f.search());
    assert_ne!(status[0]["pid"], f.status()[0]["pid"]);
    run(f.command().args(["helper", "stop"]));
    let target = f.0.path().join("untouched");
    fs::write(&target, "unchanged").unwrap();
    std::os::unix::fs::symlink(&target, path).unwrap();
    run(&mut f.search());
    run(f.command().args(["helper", "stop"]));
    assert!(path.is_symlink());
    assert_eq!(fs::read_to_string(target).unwrap(), "unchanged");
    assert!(f.launches().lines().last().unwrap().contains("False"));
}

#[test]
fn unsafe_directory_is_rejected_by_the_client_and_both_servers() {
    let f = Fixture::new();
    let target = f.0.path().join("other");
    fs::create_dir(&target).unwrap();
    fs::set_permissions(&target, fs::Permissions::from_mode(0o700)).unwrap();
    std::os::unix::fs::symlink(&target, f.dir()).unwrap();
    for script in ["clipstral/clipstral_embed.py", "rerank/rerank.py"] {
        let out = Command::new("python3")
            .arg(common::repo_root().join("helpers").join(script))
            .arg("--socket")
            .arg(f.dir().join("test.sock"))
            .args(["--idle-timeout", "2"])
            .output()
            .unwrap();
        assert!(!out.status.success());
    }
    run(&mut f.search());
    assert!(fs::read_dir(&target).unwrap().next().is_none());
    fs::remove_file(f.dir()).unwrap();
    fs::create_dir(f.dir()).unwrap();
    fs::set_permissions(f.dir(), fs::Permissions::from_mode(0o755)).unwrap();
    run(&mut f.search());
    assert!(fs::read_dir(f.dir()).unwrap().next().is_none());
    assert_eq!(f.launches().matches("False 1 1").count(), 2);
}

#[test]
fn stop_interrupts_a_client_that_never_finishes_its_request() {
    let f = Fixture::new();
    run(&mut f.search());
    let rows = f.status();
    let path = Path::new(rows[0]["socket"].as_str().unwrap());
    let _wedged = UnixStream::connect(path).unwrap();
    run(f.command().args(["helper", "stop"]));
    assert!(!path.exists());
}

#[test]
fn model_preset_and_sync_permissions_get_distinct_processes() {
    let f = Fixture::new();
    run(&mut f.search());
    run(f.search().env("EIDX_CLIPSTRAL_PRESET", "4bit"));
    run(f.search().env("EIDX_CLIPSTRAL_MODEL", "another-model"));
    run(f
        .command()
        .env("EIDX_CATALOG", f.0.path().join("search.sqlite"))
        .env_remove("HF_HUB_OFFLINE")
        .env_remove("UV_OFFLINE")
        .env(
            "EIDX_CLIPSTRAL_CMD",
            format!(
                "python3 {}/fake.py clipstral --idle-timeout 2",
                f.0.path().display()
            ),
        )
        .arg("sync"));
    let launches = f.launches();
    assert_eq!(launches.matches("True 1 1").count(), 3);
    assert_eq!(launches.matches("True None None").count(), 1);
    assert_eq!(f.status().len(), 4);
    run(f.command().args(["helper", "stop"]));
    assert!(f.status().is_empty());
}

#[test]
fn old_helper_without_socket_support_falls_back_to_stdio() {
    let f = Fixture::new();
    let script = f.0.path().join("legacy.py");
    fs::write(
        &script,
        r#"
import json, sys
if '--socket' in sys.argv:
    sys.exit(2)
for line in sys.stdin:
    print(json.dumps({'ok': True, 'embedding': [1.0] + [0.0] * 1023}), flush=True)
"#,
    )
    .unwrap();
    run(f.search().env(
        "EIDX_CLIPSTRAL_CMD",
        format!("python3 {}", script.display()),
    ));
    assert!(f.status().is_empty());
}

#[test]
fn offline_sync_never_reuses_a_download_enabled_worker() {
    let f = Fixture::new();
    let other = Fixture::new();
    for (offline, catalog) in [("0", &f), ("1", &other)] {
        run(f
            .command()
            .env("EIDX_CATALOG", catalog.0.path().join("search.sqlite"))
            .env("HF_HUB_OFFLINE", offline)
            .env("UV_OFFLINE", offline)
            .env(
                "EIDX_CLIPSTRAL_CMD",
                format!(
                    "python3 {}/fake.py clipstral --idle-timeout 2",
                    f.0.path().display()
                ),
            )
            .arg("sync"));
    }
    let launches = f.launches();
    assert!(launches.contains("True 0 0"));
    assert!(launches.contains("True 1 1"));
}
