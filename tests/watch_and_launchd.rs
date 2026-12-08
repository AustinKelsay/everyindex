mod common;

use common::eidx_bin;
use everyindex::catalog::Catalog;
use serde_json::Value;
use tempfile::TempDir;

#[test]
fn catalog_open_waits_through_brief_write_lock_via_busy_timeout() {
    use std::sync::mpsc::RecvTimeoutError;
    use std::time::Duration;

    let tmp = TempDir::new().unwrap();
    let catalog_path = tmp.path().join("catalog.sqlite");
    let source_dir = tmp.path().join("Inbox");
    std::fs::create_dir_all(&source_dir).unwrap();

    // Initialize the Catalog schema & WAL mode up front before acquiring the lock.
    drop(Catalog::open(&catalog_path).unwrap());

    // Acquire an exclusive SQLite write lock synchronously on the main thread BEFORE
    // spawning the writer, and prove with a zero-timeout probe that contention is live.
    let locker = rusqlite::Connection::open(&catalog_path).unwrap();
    let journal_mode: String = locker
        .query_row("PRAGMA journal_mode", [], |r| r.get(0))
        .unwrap();
    assert_eq!(journal_mode.to_ascii_lowercase(), "wal");
    locker.execute_batch("BEGIN IMMEDIATE;").unwrap();

    let probe = rusqlite::Connection::open(&catalog_path).unwrap();
    probe.busy_timeout(Duration::from_millis(0)).unwrap();
    assert!(
        probe.execute_batch("BEGIN IMMEDIATE;").is_err(),
        "zero-timeout probe must hit SQLITE_BUSY while locker holds BEGIN IMMEDIATE"
    );
    drop(probe);

    // Spawn a writer using `Catalog::open` (15s busy_timeout). While `locker` holds the
    // transaction, the writer MUST remain blocked in SQLite retry (neither returning early
    // nor failing immediately with SQLITE_BUSY).
    let (started_tx, started_rx) = std::sync::mpsc::channel();
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    let writer_catalog_path = catalog_path.clone();
    let writer_source_dir = source_dir.clone();
    let handle = std::thread::spawn(move || {
        let catalog = Catalog::open(&writer_catalog_path).unwrap();
        started_tx.send(()).unwrap();
        let res = catalog.register_local_source(&writer_source_dir, Some("inbox"));
        let _ = done_tx.send(res.map(|s| s.name));
    });

    started_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("writer thread opened Catalog");
    assert!(
        matches!(
            done_rx.recv_timeout(Duration::from_millis(200)),
            Err(RecvTimeoutError::Timeout)
        ),
        "register_local_source must stay blocked waiting on SQLITE_BUSY while write lock is held"
    );

    // Release the lock; the blocked writer must now complete cleanly via busy_timeout.
    locker.execute_batch("COMMIT;").unwrap();
    let registered_name = done_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("writer thread finished after lock release")
        .expect("Catalog::open busy_timeout must wait for transient write lock to release");
    assert_eq!(registered_name, "inbox");
    handle.join().unwrap();
}

#[test]
fn eidx_watch_runs_bounded_incremental_ticks_and_indexes_items() {
    let tmp = TempDir::new().unwrap();
    let catalog_path = tmp.path().join("catalog.sqlite");
    let inbox = tmp.path().join("Inbox");
    std::fs::create_dir_all(&inbox).unwrap();
    std::fs::write(inbox.join("hello.txt"), "Project Helios launch notes").unwrap();

    let add = eidx_bin()
        .args([
            "--catalog",
            catalog_path.to_str().unwrap(),
            "source",
            "add",
            inbox.to_str().unwrap(),
            "--name",
            "inbox",
        ])
        .output()
        .unwrap();
    assert!(add.status.success());

    let watch = eidx_bin()
        .args([
            "--catalog",
            catalog_path.to_str().unwrap(),
            "--json",
            "watch",
            "--poll",
            "--interval-secs",
            "0",
            "--max-runs",
            "2",
        ])
        .output()
        .unwrap();
    assert!(
        watch.status.success(),
        "eidx watch failed: {}",
        String::from_utf8_lossy(&watch.stderr)
    );

    let stdout = String::from_utf8(watch.stdout).unwrap();
    let lines: Vec<Value> = stdout
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).expect("each watch tick must emit valid JSON"))
        .collect();
    assert_eq!(lines.len(), 2, "expected 2 watch ticks: {stdout}");
    assert_eq!(lines[0]["tick"], 1);
    assert_eq!(lines[0]["reports"][0]["indexed"], 1);
    assert_eq!(lines[1]["tick"], 2);
    assert_eq!(lines[1]["reports"][0]["indexed"], 0);
    assert_eq!(lines[1]["reports"][0]["skipped"], 1);

    // Unknown --source fails cleanly.
    let bad = eidx_bin()
        .args([
            "--catalog",
            catalog_path.to_str().unwrap(),
            "watch",
            "--source",
            "missing-source",
            "--max-runs",
            "1",
        ])
        .output()
        .unwrap();
    assert!(!bad.status.success());
}

#[test]
fn eidx_launchd_print_install_status_uninstall_hermetic_lifecycle() {
    let tmp = TempDir::new().unwrap();
    let catalog_path = tmp.path().join("catalog.sqlite");
    let screens = tmp.path().join("Screens & Notes");
    std::fs::create_dir_all(&screens).unwrap();
    let fake_whisper = tmp.path().join("ggml-test.bin");
    std::fs::write(&fake_whisper, b"fake").unwrap();
    let fake_helper = tmp.path().join("clipstral_embed.py");
    std::fs::write(&fake_helper, b"# helper").unwrap();
    let plist_path = tmp.path().join("LaunchAgents").join("com.test.eidx.plist");

    let add = eidx_bin()
        .args([
            "--catalog",
            catalog_path.to_str().unwrap(),
            "source",
            "add",
            screens.to_str().unwrap(),
            "--name",
            "screens",
        ])
        .output()
        .unwrap();
    assert!(add.status.success());

    // 1. `eidx launchd print` generates valid XML with escaped WatchPaths & forwarded interpreter args.
    let printed = eidx_bin()
        .args([
            "--catalog",
            catalog_path.to_str().unwrap(),
            "--visual",
            "--clipstral-helper",
            fake_helper.to_str().unwrap(),
            "--whisper-model",
            fake_whisper.to_str().unwrap(),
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
        printed.status.success(),
        "eidx launchd print failed: {}",
        String::from_utf8_lossy(&printed.stderr)
    );
    let xml = String::from_utf8(printed.stdout).unwrap();
    assert!(xml.contains("<string>com.test.eidx</string>"));
    assert!(xml.contains("<string>--visual</string>"));
    assert!(xml.contains("<string>--clipstral-helper</string>"));
    assert!(xml.contains("<string>--whisper-model</string>"));
    assert!(xml.contains("<string>sync</string>"));
    assert!(
        xml.contains("Screens &amp; Notes"),
        "XML must escape '&': {xml}"
    );
    assert!(xml.contains("<key>WatchPaths</key>"));
    assert!(xml.contains("<integer>180</integer>"));
    assert!(xml.contains("<key>PATH</key>"));

    // 2. `eidx launchd install --no-load` writes the plist cleanly to the override path.
    let installed = eidx_bin()
        .args([
            "--catalog",
            catalog_path.to_str().unwrap(),
            "--json",
            "launchd",
            "install",
            "--label",
            "com.test.eidx",
            "--plist-path",
            plist_path.to_str().unwrap(),
            "--no-load",
        ])
        .output()
        .unwrap();
    assert!(
        installed.status.success(),
        "eidx launchd install failed: {}",
        String::from_utf8_lossy(&installed.stderr)
    );
    assert!(plist_path.is_file());
    let install_json: Value = serde_json::from_slice(&installed.stdout).unwrap();
    assert_eq!(install_json["label"], "com.test.eidx");
    assert_eq!(install_json["loaded"], false);
    // Log paths stay hermetic inside the custom Catalog directory (never touching real $HOME).
    let expected_logs_dir = std::fs::canonicalize(tmp.path())
        .unwrap()
        .join("logs")
        .to_string_lossy()
        .into_owned();
    assert!(
        install_json["stdout_log_path"]
            .as_str()
            .unwrap()
            .starts_with(&expected_logs_dir),
        "stdout log must stay inside catalog dir: {install_json}"
    );

    // Triggerless configuration (--interval-secs 0 --no-watch-paths) fails loudly.
    let triggerless = eidx_bin()
        .args([
            "--catalog",
            catalog_path.to_str().unwrap(),
            "launchd",
            "print",
            "--interval-secs",
            "0",
            "--no-watch-paths",
        ])
        .output()
        .unwrap();
    assert!(
        !triggerless.status.success(),
        "triggerless LaunchAgent must be rejected"
    );

    // Positive intervals below 10s are preserved verbatim (no silent clamping).
    let short_interval = eidx_bin()
        .args([
            "--catalog",
            catalog_path.to_str().unwrap(),
            "launchd",
            "print",
            "--interval-secs",
            "5",
            "--no-watch-paths",
        ])
        .output()
        .unwrap();
    assert!(short_interval.status.success());
    let short_xml = String::from_utf8(short_interval.stdout).unwrap();
    assert!(
        short_xml.contains("<integer>5</integer>"),
        "expected StartInterval 5 preserved verbatim: {short_xml}"
    );
    assert!(
        short_xml.contains("<key>WorkingDirectory</key>"),
        "expected WorkingDirectory preserved in plist: {short_xml}"
    );

    // Relative --whisper-bin is absolutized so LaunchAgent runs cleanly from any CWD.
    let project_dir = tmp.path().join("project");
    std::fs::create_dir_all(&project_dir).unwrap();
    let rel_whisper = eidx_bin()
        .current_dir(&project_dir)
        .args([
            "--catalog",
            catalog_path.to_str().unwrap(),
            "--whisper-bin",
            "./my-whisper",
            "--whisper-model",
            fake_whisper.to_str().unwrap(),
            "launchd",
            "print",
        ])
        .output()
        .unwrap();
    assert!(rel_whisper.status.success());
    let rel_xml = String::from_utf8(rel_whisper.stdout).unwrap();
    let expected_abs_whisper = std::fs::canonicalize(&project_dir)
        .unwrap()
        .join("my-whisper");
    assert!(
        rel_xml.contains(&format!(
            "<string>{}</string>",
            expected_abs_whisper.display()
        )),
        "relative --whisper-bin must be absolutized: {rel_xml}"
    );

    // Genuine launchctl bootout failure aborts uninstall non-zero and preserves the plist.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let fake_bin_dir = tmp.path().join("fake-bin");
        std::fs::create_dir_all(&fake_bin_dir).unwrap();
        let fake_launchctl = fake_bin_dir.join("launchctl");
        std::fs::write(
            &fake_launchctl,
            "#!/bin/sh\nprintf 'bootout I/O error\\n' >&2\nexit 5\n",
        )
        .unwrap();
        let mut perms = std::fs::metadata(&fake_launchctl).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&fake_launchctl, perms).unwrap();

        let fail_uninstall = eidx_bin()
            .env("PATH", format!("{}:/usr/bin:/bin", fake_bin_dir.display()))
            .args([
                "launchd",
                "uninstall",
                "--label",
                "com.test.eidx",
                "--plist-path",
                plist_path.to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert!(
            !fail_uninstall.status.success(),
            "genuine launchctl bootout error must fail uninstall"
        );
        assert!(
            plist_path.is_file(),
            "plist must be preserved when launchctl bootout fails"
        );

        // Already-absent service (exit 3 / Could not find service) succeeds and removes plist.
        std::fs::write(
            &fake_launchctl,
            "#!/bin/sh\nprintf 'Boot-out failed: 3: No such process\\n' >&2\nexit 3\n",
        )
        .unwrap();
        let absent_uninstall = eidx_bin()
            .env("PATH", format!("{}:/usr/bin:/bin", fake_bin_dir.display()))
            .args([
                "launchd",
                "uninstall",
                "--label",
                "com.test.eidx",
                "--plist-path",
                plist_path.to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert!(
            absent_uninstall.status.success(),
            "absent service bootout should succeed: {}",
            String::from_utf8_lossy(&absent_uninstall.stderr)
        );
        assert!(
            !plist_path.exists(),
            "plist should be removed when service is already absent"
        );
        // Re-install for the final --no-load uninstall check below.
        let reinstall = eidx_bin()
            .args([
                "--catalog",
                catalog_path.to_str().unwrap(),
                "launchd",
                "install",
                "--label",
                "com.test.eidx",
                "--plist-path",
                plist_path.to_str().unwrap(),
                "--no-load",
            ])
            .output()
            .unwrap();
        assert!(reinstall.status.success());
    }

    // 3. `eidx launchd status` reports plist_installed=true, loaded=false.
    let status = eidx_bin()
        .args([
            "--json",
            "launchd",
            "status",
            "--label",
            "com.test.eidx",
            "--plist-path",
            plist_path.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(status.status.success());
    let status_json: Value = serde_json::from_slice(&status.stdout).unwrap();
    assert_eq!(status_json["plist_installed"], true);
    assert_eq!(status_json["loaded"], false);

    // 4. `eidx launchd uninstall --no-load` removes the plist cleanly.
    let uninstall = eidx_bin()
        .args([
            "--json",
            "launchd",
            "uninstall",
            "--label",
            "com.test.eidx",
            "--plist-path",
            plist_path.to_str().unwrap(),
            "--no-load",
        ])
        .output()
        .unwrap();
    assert!(uninstall.status.success());
    let uninstall_json: Value = serde_json::from_slice(&uninstall.stdout).unwrap();
    assert_eq!(uninstall_json["removed"], true);
    assert!(!plist_path.exists());
}

#[test]
fn concurrent_syncs_and_reads_are_serialized_and_never_touch_source_files() {
    use everyindex::catalog::SearchQuery;
    use everyindex::interpreter::InterpreterSuite;

    let tmp = TempDir::new().unwrap();
    let catalog_path = tmp.path().join("catalog.sqlite");
    let inbox = tmp.path().join("Inbox");
    std::fs::create_dir_all(&inbox).unwrap();
    let doc = inbox.join("contract.txt");
    let original = b"Concurrent mutation lock verification document".to_vec();
    std::fs::write(&doc, &original).unwrap();

    let catalog = Catalog::open(&catalog_path).unwrap();
    catalog
        .register_local_source(&inbox, Some("inbox"))
        .unwrap();
    drop(catalog);

    // Two concurrent background sync loops plus a concurrent reader all share one Catalog file;
    // the cross-process mutation lock + WAL + busy_timeout must serialize writers cleanly.
    let mut writers = Vec::new();
    for _ in 0..2 {
        let path = catalog_path.clone();
        writers.push(std::thread::spawn(move || {
            let mut bg = Catalog::open(&path).unwrap();
            for _ in 0..6 {
                let reports = bg.sync_all_sources(&InterpreterSuite::native()).unwrap();
                assert_eq!(reports[0].errors.len(), 0);
            }
        }));
    }
    let read_catalog_path = catalog_path.clone();
    let reader = std::thread::spawn(move || {
        let reader = Catalog::open(&read_catalog_path).unwrap();
        for _ in 0..8 {
            let _ = reader.search(&SearchQuery::new("verification")).unwrap();
        }
    });

    for w in writers {
        w.join().unwrap();
    }
    reader.join().unwrap();

    let catalog = Catalog::open(&catalog_path).unwrap();
    let matches = catalog.search(&SearchQuery::new("verification")).unwrap();
    assert_eq!(
        matches.len(),
        1,
        "exactly one indexed Item after concurrent syncs"
    );

    // Read-only invariant: the source file is byte-identical and nothing else appeared.
    assert_eq!(std::fs::read(&doc).unwrap(), original);
    let entries: Vec<_> = std::fs::read_dir(&inbox)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(entries.len(), 1, "sync must never create files in a Source");
}
