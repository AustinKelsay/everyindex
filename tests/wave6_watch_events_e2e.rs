//! Wave 6 end-to-end tests for event-driven `eidx watch`: filesystem events trigger
//! a debounced Sync of only the changed Source, and the Catalog's own writes never
//! retrigger a Sync even when the Catalog lives inside a Source root.

mod common;

use common::eidx_bin;
use serde_json::Value;
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Child, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;
use tempfile::TempDir;

struct WatchProcess {
    child: Child,
    ticks: Receiver<Value>,
}

impl WatchProcess {
    fn spawn(catalog: &Path, extra: &[&str]) -> Self {
        let mut child = eidx_bin()
            .args(["--catalog", catalog.to_str().unwrap(), "--json", "watch"])
            .args(["--debounce-ms", "300"])
            .args(extra)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let stdout = child.stdout.take().unwrap();
        let (tx, ticks) = channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if let Ok(v) = serde_json::from_str::<Value>(&line) {
                    let _ = tx.send(v);
                }
            }
        });
        Self { child, ticks }
    }

    fn next_tick(&self, wait: Duration) -> Option<Value> {
        self.ticks.recv_timeout(wait).ok()
    }
}

impl Drop for WatchProcess {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn add_source(catalog: &Path, root: &Path, name: &str) {
    let out = eidx_bin()
        .args(["--catalog", catalog.to_str().unwrap(), "source", "add"])
        .arg(root)
        .args(["--name", name])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn report_names(tick: &Value) -> Vec<String> {
    tick["reports"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["source_name"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn file_change_triggers_debounced_sync_of_only_that_source() {
    let tmp = TempDir::new().unwrap();
    let catalog = tmp.path().join("catalog.sqlite");
    let alpha = tmp.path().join("Alpha");
    let beta = tmp.path().join("Beta");
    std::fs::create_dir_all(&alpha).unwrap();
    std::fs::create_dir_all(&beta).unwrap();
    std::fs::write(alpha.join("a.txt"), "alpha seed").unwrap();
    std::fs::write(beta.join("b.txt"), "beta seed").unwrap();
    add_source(&catalog, &alpha, "alpha");
    add_source(&catalog, &beta, "beta");

    let watch = WatchProcess::spawn(&catalog, &["--max-runs", "2"]);
    let initial = watch
        .next_tick(Duration::from_secs(30))
        .expect("initial pass");
    assert_eq!(initial["trigger"], "initial");
    assert_eq!(report_names(&initial), vec!["alpha", "beta"]);

    // A burst of writes to Beta coalesces into a single events pass for Beta only.
    std::thread::sleep(Duration::from_millis(500));
    for i in 0..3 {
        std::fs::write(
            beta.join(format!("new_{i}.txt")),
            format!("WATCH_EVENT_TOKEN {i}"),
        )
        .unwrap();
        std::thread::sleep(Duration::from_millis(50));
    }
    let tick = watch
        .next_tick(Duration::from_secs(30))
        .expect("events pass after Beta changed");
    assert_eq!(tick["tick"], 2);
    assert_eq!(tick["trigger"], "events");
    assert_eq!(report_names(&tick), vec!["beta"]);
    assert_eq!(tick["reports"][0]["indexed"], 3);

    // --max-runs 2 ends the watch cleanly.
    let mut watch = watch;
    let status = watch.child.wait().unwrap();
    assert!(status.success());

    let search = eidx_bin()
        .args([
            "--catalog",
            catalog.to_str().unwrap(),
            "--json",
            "search",
            "WATCH_EVENT_TOKEN",
        ])
        .output()
        .unwrap();
    let matches: Value = serde_json::from_slice(&search.stdout).unwrap();
    assert_eq!(matches.as_array().unwrap().len(), 3);
}

#[test]
fn catalog_inside_a_source_root_does_not_retrigger_sync() {
    let tmp = TempDir::new().unwrap();
    let home = tmp.path().join("Home");
    let data = home.join(".local/share/everyindex");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::write(home.join("note.txt"), "home note").unwrap();
    let catalog = data.join("catalog.sqlite");
    add_source(&catalog, &home, "home");

    let watch = WatchProcess::spawn(&catalog, &["--max-runs", "2", "--interval-secs", "0"]);
    let initial = watch
        .next_tick(Duration::from_secs(30))
        .expect("initial pass");
    assert_eq!(initial["trigger"], "initial");

    // The initial pass wrote the Catalog, its WAL, and lock file inside the Source root.
    // None of those writes may schedule another pass.
    assert!(
        watch.next_tick(Duration::from_secs(3)).is_none(),
        "Catalog writes must not retrigger Sync"
    );

    std::fs::write(home.join("fresh.txt"), "fresh note").unwrap();
    let tick = watch
        .next_tick(Duration::from_secs(30))
        .expect("events pass after a real change");
    assert_eq!(tick["trigger"], "events");
    assert_eq!(tick["reports"][0]["indexed"], 1);
}

#[test]
fn poll_flag_keeps_fixed_interval_behaviour() {
    let tmp = TempDir::new().unwrap();
    let catalog = tmp.path().join("catalog.sqlite");
    let inbox = tmp.path().join("Inbox");
    std::fs::create_dir_all(&inbox).unwrap();
    std::fs::write(inbox.join("x.txt"), "poll").unwrap();
    add_source(&catalog, &inbox, "inbox");

    let out = eidx_bin()
        .args([
            "--catalog",
            catalog.to_str().unwrap(),
            "--json",
            "watch",
            "--poll",
        ])
        .args(["--interval-secs", "0", "--max-runs", "3"])
        .output()
        .unwrap();
    assert!(out.status.success());
    let ticks: Vec<Value> = String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let triggers: Vec<&str> = ticks
        .iter()
        .map(|t| t["trigger"].as_str().unwrap())
        .collect();
    assert_eq!(triggers, vec!["initial", "interval", "interval"]);
}

#[test]
fn fallback_interval_runs_a_full_pass_without_any_changes() {
    let tmp = TempDir::new().unwrap();
    let catalog = tmp.path().join("catalog.sqlite");
    let inbox = tmp.path().join("Inbox");
    std::fs::create_dir_all(&inbox).unwrap();
    std::fs::write(inbox.join("x.txt"), "fallback").unwrap();
    add_source(&catalog, &inbox, "inbox");

    let watch = WatchProcess::spawn(&catalog, &["--interval-secs", "1", "--max-runs", "2"]);
    let initial = watch.next_tick(Duration::from_secs(30)).expect("initial");
    assert_eq!(initial["trigger"], "initial");
    let tick = watch
        .next_tick(Duration::from_secs(30))
        .expect("fallback pass");
    assert_eq!(tick["trigger"], "interval");
    assert_eq!(report_names(&tick), vec!["inbox"]);
    assert_eq!(tick["reports"][0]["skipped"], 1);
}

#[test]
fn disabling_fallback_warns_when_some_sources_cannot_emit_events() {
    let tmp = TempDir::new().unwrap();
    let catalog = tmp.path().join("catalog.sqlite");
    let inbox = tmp.path().join("Inbox");
    std::fs::create_dir_all(&inbox).unwrap();
    std::fs::write(inbox.join("x.txt"), "events").unwrap();
    add_source(&catalog, &inbox, "inbox");
    let library = tmp.path().join("Fixture.photoslibrary");
    common::create_fixture_photos_library(&library);
    let out = eidx_bin()
        .args(["--catalog", catalog.to_str().unwrap(), "source", "add"])
        .arg(&library)
        .args(["--kind", "apple-photos", "--name", "photos"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );

    let out = eidx_bin()
        .args(["--catalog", catalog.to_str().unwrap(), "--json", "watch"])
        .args(["--interval-secs", "0", "--max-runs", "1"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("fallback pass disabled") && stderr.contains("1 Source(s)"),
        "expected a fallback warning naming the Photos Source: {stderr}"
    );
    let tick: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(tick["trigger"], "initial");
    assert_eq!(report_names(&tick), vec!["inbox", "photos"]);
}
