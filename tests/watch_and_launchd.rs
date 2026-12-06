use organize_everything::catalog::Catalog;
use serde_json::Value;
use std::process::Command;
use tempfile::TempDir;

fn oe_bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_oe"))
}

#[test]
fn catalog_open_waits_through_brief_write_lock_via_busy_timeout() {
    let tmp = TempDir::new().unwrap();
    let catalog_path = tmp.path().join("catalog.sqlite");
    let source_dir = tmp.path().join("Inbox");
    std::fs::create_dir_all(&source_dir).unwrap();

    let catalog = Catalog::open(&catalog_path).unwrap();

    // Hold an exclusive SQLite write lock on a second connection for 150ms.
    // Without busy_timeout, register_local_source fails immediately with SQLITE_BUSY.
    let locker = rusqlite::Connection::open(&catalog_path).unwrap();
    let journal_mode: String = locker
        .query_row("PRAGMA journal_mode", [], |r| r.get(0))
        .unwrap();
    assert_eq!(journal_mode.to_ascii_lowercase(), "wal");
    locker.execute_batch("BEGIN IMMEDIATE;").unwrap();

    let handle = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(150));
        locker.execute_batch("COMMIT;").unwrap();
    });

    catalog
        .register_local_source(&source_dir, Some("inbox"))
        .expect("Catalog::open busy_timeout must wait for transient write lock to release");
    handle.join().unwrap();
}

#[test]
fn oe_watch_runs_bounded_incremental_ticks_and_indexes_items() {
    let tmp = TempDir::new().unwrap();
    let catalog_path = tmp.path().join("catalog.sqlite");
    let inbox = tmp.path().join("Inbox");
    std::fs::create_dir_all(&inbox).unwrap();
    std::fs::write(inbox.join("hello.txt"), "Project Helios launch notes").unwrap();

    let add = oe_bin()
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

    let watch = oe_bin()
        .args([
            "--catalog",
            catalog_path.to_str().unwrap(),
            "--json",
            "watch",
            "--interval-secs",
            "0",
            "--max-runs",
            "2",
        ])
        .output()
        .unwrap();
    assert!(
        watch.status.success(),
        "oe watch failed: {}",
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
    let bad = oe_bin()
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
fn oe_launchd_print_install_status_uninstall_hermetic_lifecycle() {
    let tmp = TempDir::new().unwrap();
    let catalog_path = tmp.path().join("catalog.sqlite");
    let screens = tmp.path().join("Screens & Notes");
    std::fs::create_dir_all(&screens).unwrap();
    let fake_whisper = tmp.path().join("ggml-test.bin");
    std::fs::write(&fake_whisper, b"fake").unwrap();
    let fake_helper = tmp.path().join("clipstral_embed.py");
    std::fs::write(&fake_helper, b"# helper").unwrap();
    let plist_path = tmp.path().join("LaunchAgents").join("com.test.oe.plist");

    let add = oe_bin()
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

    // 1. `oe launchd print` generates valid XML with escaped WatchPaths & forwarded interpreter args.
    let printed = oe_bin()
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
            "com.test.oe",
            "--interval-secs",
            "180",
        ])
        .output()
        .unwrap();
    assert!(
        printed.status.success(),
        "oe launchd print failed: {}",
        String::from_utf8_lossy(&printed.stderr)
    );
    let xml = String::from_utf8(printed.stdout).unwrap();
    assert!(xml.contains("<string>com.test.oe</string>"));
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

    // 2. `oe launchd install --no-load` writes the plist cleanly to the override path.
    let installed = oe_bin()
        .args([
            "--catalog",
            catalog_path.to_str().unwrap(),
            "--json",
            "launchd",
            "install",
            "--label",
            "com.test.oe",
            "--plist-path",
            plist_path.to_str().unwrap(),
            "--no-load",
        ])
        .output()
        .unwrap();
    assert!(
        installed.status.success(),
        "oe launchd install failed: {}",
        String::from_utf8_lossy(&installed.stderr)
    );
    assert!(plist_path.is_file());
    let install_json: Value = serde_json::from_slice(&installed.stdout).unwrap();
    assert_eq!(install_json["label"], "com.test.oe");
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
    let triggerless = oe_bin()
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
    let short_interval = oe_bin()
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
    let rel_whisper = oe_bin()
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

        let fail_uninstall = oe_bin()
            .env("PATH", format!("{}:/usr/bin:/bin", fake_bin_dir.display()))
            .args([
                "launchd",
                "uninstall",
                "--label",
                "com.test.oe",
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
        let absent_uninstall = oe_bin()
            .env("PATH", format!("{}:/usr/bin:/bin", fake_bin_dir.display()))
            .args([
                "launchd",
                "uninstall",
                "--label",
                "com.test.oe",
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
        let reinstall = oe_bin()
            .args([
                "--catalog",
                catalog_path.to_str().unwrap(),
                "launchd",
                "install",
                "--label",
                "com.test.oe",
                "--plist-path",
                plist_path.to_str().unwrap(),
                "--no-load",
            ])
            .output()
            .unwrap();
        assert!(reinstall.status.success());
    }

    // 3. `oe launchd status` reports plist_installed=true, loaded=false.
    let status = oe_bin()
        .args([
            "--json",
            "launchd",
            "status",
            "--label",
            "com.test.oe",
            "--plist-path",
            plist_path.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(status.status.success());
    let status_json: Value = serde_json::from_slice(&status.stdout).unwrap();
    assert_eq!(status_json["plist_installed"], true);
    assert_eq!(status_json["loaded"], false);

    // 4. `oe launchd uninstall --no-load` removes the plist cleanly.
    let uninstall = oe_bin()
        .args([
            "--json",
            "launchd",
            "uninstall",
            "--label",
            "com.test.oe",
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
fn concurrent_sync_and_action_move_undo_are_serialized_without_dropping_journal_entries() {
    use organize_everything::action::{
        ApprovalPolicy, ProposedAction, execute_plan, list_action_journal, propose_action_plan,
        undo_plan,
    };
    use organize_everything::catalog::SearchQuery;
    use organize_everything::interpreter::InterpreterSuite;

    let tmp = TempDir::new().unwrap();
    let catalog_path = tmp.path().join("catalog.sqlite");
    let inbox = tmp.path().join("Inbox");
    std::fs::create_dir_all(&inbox).unwrap();
    let doc = inbox.join("contract.txt");
    std::fs::write(&doc, "Concurrent mutation lock verification document").unwrap();
    let moved = inbox.join("Archive").join("contract.txt");

    let mut catalog = Catalog::open(&catalog_path).unwrap();
    catalog
        .register_local_source(&inbox, Some("inbox"))
        .unwrap();
    catalog
        .sync_all_sources(&InterpreterSuite::native())
        .unwrap();

    let locator = std::fs::canonicalize(&doc)
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let plan = propose_action_plan(
        &catalog,
        &[ProposedAction::move_item(&locator, &moved)],
        &ApprovalPolicy::confirm_all(),
        Some("concurrent move test"),
    )
    .unwrap();

    // Spawn concurrent background sync loop + concurrent reader while executing & undoing the move.
    let sync_catalog_path = catalog_path.clone();
    let sync_thread = std::thread::spawn(move || {
        let mut bg = Catalog::open(&sync_catalog_path).unwrap();
        for _ in 0..8 {
            let reports = bg.sync_all_sources(&InterpreterSuite::native()).unwrap();
            assert_eq!(reports[0].errors.len(), 0);
        }
    });

    let read_catalog_path = catalog_path.clone();
    let read_thread = std::thread::spawn(move || {
        let reader = Catalog::open(&read_catalog_path).unwrap();
        for _ in 0..8 {
            let _ = reader.search(&SearchQuery::new("verification")).unwrap();
        }
    });

    let exec_report = execute_plan(&mut catalog, &plan.id, true).unwrap();
    assert_eq!(exec_report.executed_count, 1);
    assert!(moved.is_file());
    assert!(!doc.exists());

    let undo_report = undo_plan(&mut catalog, &plan.id).unwrap();
    assert_eq!(undo_report.restored_count, 1);
    assert!(doc.is_file());
    assert!(!moved.exists());

    sync_thread.join().unwrap();
    read_thread.join().unwrap();

    let entries = list_action_journal(&catalog, Some(&plan.id)).unwrap();
    assert_eq!(
        entries.len(),
        2,
        "expected 1 executed + 1 reversal journal row"
    );
    assert_eq!(entries[0].status, "executed");
    assert!(entries[0].reversed);
    assert_eq!(entries[1].status, "reversal");
}
