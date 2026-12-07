//! Wave 4 end-to-end tests for CLI ergonomics, packaging, helper discovery,
//! `eidx source remove`, `eidx doctor`, `--version`, `eidx mcp setup` flag
//! forwarding, and actionable error hints.

mod common;

use common::{
    DeterministicVisual, MockHttpResponse, eidx_bin, eidx_bin_path, fast_stub_interpreters,
    spawn_mock_http_server,
};
use everyindex::catalog::{Catalog, CatalogError, SearchQuery};
use everyindex::connector::{ApplePhotosConnector, Connector};
use everyindex::interpreter::DecisionResult;
use serde_json::{Value, json};
use std::process::Command;
use tempfile::TempDir;

#[test]
fn eidx_version_flag_prints_package_version() {
    let out = eidx_bin().arg("--version").output().unwrap();
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("eidx") && stdout.contains(env!("CARGO_PKG_VERSION")),
        "expected eidx version output, got: {stdout}"
    );
}

#[cfg(feature = "eval")]
#[test]
fn eidx_eval_version_flag_prints_package_version() {
    let out = Command::new(common::eidx_eval_bin_path())
        .arg("--version")
        .output()
        .unwrap();
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("eidx-eval") && stdout.contains(env!("CARGO_PKG_VERSION")),
        "expected eidx-eval version output, got: {stdout}"
    );
}

#[test]
fn source_remove_cleans_catalog_metadata_fts_vectors_decisions_without_touching_disk() {
    let tmp = TempDir::new().unwrap();
    let catalog_path = tmp.path().join("catalog.sqlite");
    let dir_a = tmp.path().join("alpha");
    let dir_b = tmp.path().join("beta");
    std::fs::create_dir_all(&dir_a).unwrap();
    std::fs::create_dir_all(&dir_b).unwrap();

    let alpha_note = dir_a.join("alpha.txt");
    let alpha_img = dir_a.join("photo.png");
    let beta_note = dir_b.join("beta.txt");
    std::fs::write(&alpha_note, "ALPHA_UNIQUE_TOKEN_701 quarterly memo").unwrap();
    std::fs::write(&alpha_img, b"fake-png-bytes").unwrap();
    std::fs::write(&beta_note, "BETA_UNIQUE_TOKEN_702 design doc").unwrap();

    {
        let mut catalog = Catalog::open(&catalog_path).unwrap();
        let sa = catalog
            .register_local_source(&dir_a, Some("alpha"))
            .unwrap();
        let sb = catalog.register_local_source(&dir_b, Some("beta")).unwrap();
        let suite = fast_stub_interpreters().with_visual(Box::new(DeterministicVisual::default()));
        catalog.sync_source(&sa.name, &suite).unwrap();
        catalog.sync_source(&sb.name, &suite).unwrap();

        let alpha_matches = catalog
            .search(&SearchQuery::new("ALPHA_UNIQUE_TOKEN_701"))
            .unwrap();
        assert_eq!(alpha_matches.len(), 1);
        let dec = DecisionResult::noul("is_clutter", "1", "clef-flash", 0.92).unwrap();
        catalog
            .store_decision(alpha_matches[0].item_id, None, &dec)
            .unwrap();
    }

    // Remove Source 'alpha' via CLI `--json`.
    let rm = eidx_bin()
        .args([
            "--catalog",
            catalog_path.to_str().unwrap(),
            "--json",
            "source",
            "remove",
            "alpha",
        ])
        .output()
        .unwrap();
    assert!(
        rm.status.success(),
        "eidx source remove failed: {}",
        String::from_utf8_lossy(&rm.stderr)
    );
    let report: Value = serde_json::from_slice(&rm.stdout).unwrap();
    assert_eq!(report["source_name"], json!("alpha"));
    assert_eq!(report["removed_items"], json!(2));
    assert!(report["removed_interpretations"].as_u64().unwrap() >= 1);
    assert_eq!(report["removed_embeddings"], json!(1));
    assert_eq!(report["removed_decisions"], json!(1));

    // Read-only invariant: underlying files on disk remain completely untouched!
    assert_eq!(
        std::fs::read_to_string(&alpha_note).unwrap(),
        "ALPHA_UNIQUE_TOKEN_701 quarterly memo"
    );
    assert!(alpha_img.is_file());

    // Alpha is gone from Catalog, FTS5, vec_embeddings, and Decisions, while Beta stays intact.
    let catalog = Catalog::open(&catalog_path).unwrap();
    assert!(
        catalog
            .search(&SearchQuery::new("ALPHA_UNIQUE_TOKEN_701"))
            .unwrap()
            .is_empty()
    );
    let beta_matches = catalog
        .search(&SearchQuery::new("BETA_UNIQUE_TOKEN_702"))
        .unwrap();
    assert_eq!(beta_matches.len(), 1);

    let stats = catalog.stats().unwrap();
    assert_eq!(stats.sources, 1);
    assert_eq!(stats.active_items, 1);
    assert_eq!(stats.embeddings, 0);
    assert_eq!(stats.decisions, 0);

    // Verify `vec_embeddings` virtual table also has 0 orphaned rows via visual search.
    let mut vis_catalog = Catalog::open(&catalog_path)
        .unwrap()
        .with_visual_interpreter(Box::new(DeterministicVisual::default()));
    let vis_matches = vis_catalog
        .search(&SearchQuery::new("photo.png").with_min_visual_similarity(0.0))
        .unwrap();
    assert!(
        vis_matches.is_empty(),
        "vec_embeddings must have no orphaned rows after source remove: {vis_matches:?}"
    );
    vis_catalog.set_visual_interpreter(None);

    // Removing a missing Source fails cleanly with a non-zero exit code.
    let missing_rm = eidx_bin()
        .args([
            "--catalog",
            catalog_path.to_str().unwrap(),
            "source",
            "remove",
            "alpha",
        ])
        .output()
        .unwrap();
    assert!(!missing_rm.status.success());
}

#[test]
fn eidx_doctor_reports_checks_and_does_not_create_missing_catalog() {
    let tmp = TempDir::new().unwrap();
    let catalog_path = tmp.path().join("nonexistent_catalog.sqlite");

    // Mock Ollama `/api/tags` reporting `clef-flash:latest` pulled.
    let mock_ollama = spawn_mock_http_server(|req| {
        if req.path == "/api/tags" {
            MockHttpResponse::ok_json(&json!({
                "models": [
                    { "name": "clef-flash:latest" }
                ]
            }))
        } else {
            MockHttpResponse::status(404, "{}")
        }
    });

    let out = eidx_bin()
        .args([
            "--catalog",
            catalog_path.to_str().unwrap(),
            "--ollama-url",
            mock_ollama.url(),
            "--clef-model",
            "clef-flash",
            "--json",
            "doctor",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "eidx doctor failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        !catalog_path.exists(),
        "eidx doctor must NOT create a Catalog file when none exists"
    );

    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["version"], json!(env!("CARGO_PKG_VERSION")));
    assert_eq!(report["catalog_exists"], json!(false));
    let checks = report["checks"].as_array().unwrap();
    let ollama_check = checks
        .iter()
        .find(|c| c["name"] == "ollama_clef")
        .expect("ollama_clef check present");
    assert_eq!(ollama_check["status"], json!("ok"));

    // Human output also succeeds cleanly.
    let human = eidx_bin()
        .args([
            "--catalog",
            catalog_path.to_str().unwrap(),
            "--ollama-url",
            mock_ollama.url(),
            "doctor",
        ])
        .output()
        .unwrap();
    assert!(human.status.success());
    let human_stdout = String::from_utf8_lossy(&human.stdout);
    assert!(human_stdout.contains("Local Environment Doctor"));
    assert!(human_stdout.contains("not initialized yet"));

    // Populated Catalog: `eidx doctor` opens strictly read-only and reports stats.
    let src_dir = tmp.path().join("doc_src");
    std::fs::create_dir_all(&src_dir).unwrap();
    std::fs::write(src_dir.join("note.txt"), "doctor stats check").unwrap();
    let populated_path = tmp.path().join("populated.sqlite");
    {
        let mut cat = Catalog::open(&populated_path).unwrap();
        let s = cat.register_local_source(&src_dir, Some("notes")).unwrap();
        cat.sync_source(&s.name, &fast_stub_interpreters()).unwrap();
    }
    let wal_path = std::path::PathBuf::from(format!("{}-wal", populated_path.display()));
    let shm_path = std::path::PathBuf::from(format!("{}-shm", populated_path.display()));
    assert!(
        !wal_path.exists() && !shm_path.exists(),
        "closed Catalog should not have lingering WAL/SHM sidecars before doctor"
    );
    let pop_out = eidx_bin()
        .args([
            "--catalog",
            populated_path.to_str().unwrap(),
            "--ollama-url",
            mock_ollama.url(),
            "--json",
            "doctor",
        ])
        .output()
        .unwrap();
    assert!(pop_out.status.success());
    assert!(
        !wal_path.exists() && !shm_path.exists(),
        "eidx doctor must not create -wal or -shm sidecar files on a closed Catalog"
    );
    let pop_report: Value = serde_json::from_slice(&pop_out.stdout).unwrap();
    assert_eq!(pop_report["ok"], json!(true));
    assert_eq!(pop_report["catalog_exists"], json!(true));
    assert_eq!(pop_report["catalog_stats"]["sources"], json!(1));
    assert_eq!(pop_report["catalog_stats"]["active_items"], json!(1));
    assert!(pop_report["catalog_error"].is_null());

    // Live WAL Catalog: hold an open Catalog connection with a newly registered second Source
    // in WAL mode and verify `eidx doctor` still observes the live WAL state accurately.
    {
        let src_dir_2 = tmp.path().join("doc_src_2");
        std::fs::create_dir_all(&src_dir_2).unwrap();
        let _live_cat = Catalog::open(&populated_path).unwrap();
        _live_cat
            .register_local_source(&src_dir_2, Some("live_wal"))
            .unwrap();
        let live_out = eidx_bin()
            .args([
                "--catalog",
                populated_path.to_str().unwrap(),
                "--ollama-url",
                mock_ollama.url(),
                "--json",
                "doctor",
            ])
            .output()
            .unwrap();
        assert!(live_out.status.success());
        let live_report: Value = serde_json::from_slice(&live_out.stdout).unwrap();
        assert_eq!(live_report["catalog_stats"]["sources"], json!(2));

        // Symlinked Catalog pointing at the live WAL DB must also observe both Sources.
        #[cfg(unix)]
        {
            let link_path = tmp.path().join("catalog_symlink.sqlite");
            std::os::unix::fs::symlink(&populated_path, &link_path).unwrap();
            let sym_out = eidx_bin()
                .args([
                    "--catalog",
                    link_path.to_str().unwrap(),
                    "--ollama-url",
                    mock_ollama.url(),
                    "--json",
                    "doctor",
                ])
                .output()
                .unwrap();
            assert!(sym_out.status.success());
            let sym_report: Value = serde_json::from_slice(&sym_out.stdout).unwrap();
            assert_eq!(
                sym_report["catalog_stats"]["sources"],
                json!(2),
                "symlinked Catalog must detect target -wal and see live WAL rows"
            );
        }

        // Open an immutable readonly handle while closed, then open a writer concurrently;
        // stats() must detect the new WAL sidecar and re-read fresh counts.
    }
    {
        let ro_cat = Catalog::open_readonly(&populated_path).unwrap();
        let src_dir_3 = tmp.path().join("doc_src_3");
        std::fs::create_dir_all(&src_dir_3).unwrap();
        let _writer = Catalog::open(&populated_path).unwrap();
        _writer
            .register_local_source(&src_dir_3, Some("raced_wal"))
            .unwrap();
        let fresh_stats = ro_cat.stats().unwrap();
        assert_eq!(
            fresh_stats.sources, 3,
            "open_readonly::stats must detect concurrent WAL activation and return fresh counts"
        );
    }
    // Reverse transition: open writer -> open_readonly -> drop writer (cleans WAL/SHM) ->
    // stats() -> drop reader. Must NOT recreate or leave behind -wal/-shm sidecars.
    {
        let writer = Catalog::open(&populated_path).unwrap();
        let ro_cat = Catalog::open_readonly(&populated_path).unwrap();
        drop(writer);
        assert!(
            !wal_path.exists() && !shm_path.exists(),
            "dropping sole writer should clean up WAL/SHM"
        );
        let stats_after_close = ro_cat.stats().unwrap();
        assert_eq!(stats_after_close.sources, 3);
        drop(ro_cat);
        assert!(
            !wal_path.exists() && !shm_path.exists(),
            "stats() on read-only handle after writer closed must NOT recreate -wal/-shm sidecars"
        );
    }

    // Corrupt Catalog: `eidx doctor` MUST report catalog_error and ok=false (never "not initialized yet").
    let corrupt_path = tmp.path().join("corrupt.sqlite");
    std::fs::write(&corrupt_path, b"not a valid sqlite database file").unwrap();
    let corrupt_json_out = eidx_bin()
        .args([
            "--catalog",
            corrupt_path.to_str().unwrap(),
            "--ollama-url",
            mock_ollama.url(),
            "--json",
            "doctor",
        ])
        .output()
        .unwrap();
    assert!(corrupt_json_out.status.success());
    let corrupt_report: Value = serde_json::from_slice(&corrupt_json_out.stdout).unwrap();
    assert_eq!(corrupt_report["ok"], json!(false));
    assert_eq!(corrupt_report["catalog_exists"], json!(true));
    assert!(corrupt_report["catalog_stats"].is_null());
    assert!(
        corrupt_report["catalog_error"]
            .as_str()
            .is_some_and(|s| !s.is_empty()),
        "corrupt catalog must populate catalog_error: {corrupt_report}"
    );
    let corrupt_human = eidx_bin()
        .args([
            "--catalog",
            corrupt_path.to_str().unwrap(),
            "--ollama-url",
            mock_ollama.url(),
            "doctor",
        ])
        .output()
        .unwrap();
    let corrupt_human_out = String::from_utf8_lossy(&corrupt_human.stdout);
    assert!(
        corrupt_human_out.contains("ERROR:") && !corrupt_human_out.contains("not initialized yet"),
        "corrupt catalog human output must report ERROR, not 'not initialized yet': {corrupt_human_out}"
    );
}

#[test]
fn zero_source_sync_prints_helpful_hint_and_duplicate_source_name_explains_fix() {
    let tmp = TempDir::new().unwrap();
    let catalog_path = tmp.path().join("catalog.sqlite");

    // 1. Zero-source sync prints actionable registration hint.
    let sync = eidx_bin()
        .args(["--catalog", catalog_path.to_str().unwrap(), "sync"])
        .output()
        .unwrap();
    assert!(sync.status.success());
    let sync_out = String::from_utf8_lossy(&sync.stdout);
    assert!(
        sync_out.contains("No Sources registered yet") && sync_out.contains("eidx source add"),
        "expected helpful zero-source hint, got: {sync_out}"
    );

    // 2. Duplicate Source name with different root returns actionable hint.
    let d1 = tmp.path().join("one");
    let d2 = tmp.path().join("two");
    std::fs::create_dir_all(&d1).unwrap();
    std::fs::create_dir_all(&d2).unwrap();

    let catalog = Catalog::open(&catalog_path).unwrap();
    catalog.register_local_source(&d1, Some("shared")).unwrap();
    let dup_err = catalog
        .register_local_source(&d2, Some("shared"))
        .unwrap_err();
    assert!(
        matches!(dup_err, CatalogError::DuplicateSourceName { .. }),
        "expected DuplicateSourceName, got: {dup_err:?}"
    );
    assert!(
        dup_err.to_string().contains("eidx source remove shared"),
        "expected actionable removal hint: {dup_err}"
    );

    // 3. VisualInterpreterRequired includes `--visual` hint.
    let vis_err = catalog
        .search(&SearchQuery::from_image(d1.join("img.png")))
        .unwrap_err();
    assert!(
        vis_err.to_string().contains("--visual"),
        "expected --visual hint in error: {vis_err}"
    );
}

#[test]
fn eidx_mcp_setup_forwards_active_interpreter_flags_and_canonical_helper() {
    let tmp = TempDir::new().unwrap();
    let fake_helper = tmp.path().join("clipstral_embed.py");
    std::fs::write(&fake_helper, "# stub\n").unwrap();
    let catalog_path = tmp.path().join("catalog.sqlite");

    let out = eidx_bin()
        .args([
            "--catalog",
            catalog_path.to_str().unwrap(),
            "--visual",
            "--clipstral-helper",
            fake_helper.to_str().unwrap(),
            "--clipstral-model",
            "custom/clipstral-test",
            "--clipstral-preset",
            "4bit",
            "--ollama-url",
            "http://127.0.0.1:19999",
            "--clef-model",
            "clef",
            "--rclone-bin",
            "/opt/homebrew/bin/rclone",
            "--json",
            "mcp",
            "setup",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "eidx mcp setup failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let payload: Value = serde_json::from_slice(&out.stdout).unwrap();
    let args: Vec<String> = payload["mcpServers"]["everyindex"]["args"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect();

    assert!(args.contains(&"--catalog".to_string()));
    assert!(args.contains(&"--visual".to_string()));
    assert!(args.contains(&"--clipstral-helper".to_string()));
    assert!(
        args.contains(
            &std::fs::canonicalize(&fake_helper)
                .unwrap()
                .to_string_lossy()
                .into_owned()
        )
    );
    assert!(args.contains(&"--clipstral-model".to_string()));
    assert!(args.contains(&"custom/clipstral-test".to_string()));
    assert!(args.contains(&"--clipstral-preset".to_string()));
    assert!(args.contains(&"4bit".to_string()));
    assert!(args.contains(&"--ollama-url".to_string()));
    assert!(args.contains(&"http://127.0.0.1:19999".to_string()));
    assert!(args.contains(&"--clef-model".to_string()));
    assert!(args.contains(&"clef".to_string()));
    assert!(args.contains(&"--rclone-bin".to_string()));
    assert!(args.contains(&"/opt/homebrew/bin/rclone".to_string()));
    assert_eq!(
        &args[args.len() - 2..],
        &["mcp".to_string(), "serve".to_string()]
    );

    // Local relative `--clipstral-model ./local-model` must be absolutized while HF repo IDs stay verbatim.
    let local_model_dir = tmp.path().join("local-model");
    std::fs::create_dir_all(&local_model_dir).unwrap();
    let rel_out = eidx_bin()
        .current_dir(tmp.path())
        .args([
            "--visual",
            "--clipstral-model",
            "./local-model",
            "--json",
            "mcp",
            "setup",
        ])
        .output()
        .unwrap();
    assert!(rel_out.status.success());
    let rel_payload: Value = serde_json::from_slice(&rel_out.stdout).unwrap();
    let rel_args: Vec<String> = rel_payload["mcpServers"]["everyindex"]["args"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect();
    let model_idx = rel_args
        .iter()
        .position(|a| a == "--clipstral-model")
        .expect("--clipstral-model forwarded");
    assert_eq!(
        rel_args[model_idx + 1],
        std::fs::canonicalize(&local_model_dir)
            .unwrap()
            .to_string_lossy()
    );

    // Local directory whose relative path equals DEFAULT_CLIPSTRAL_MODEL must STILL be forwarded as canonical path.
    let default_model_dir = tmp
        .path()
        .join(everyindex::interpreter::DEFAULT_CLIPSTRAL_MODEL);
    std::fs::create_dir_all(&default_model_dir).unwrap();
    let def_dir_out = eidx_bin()
        .current_dir(tmp.path())
        .args(["--visual", "--json", "mcp", "setup"])
        .output()
        .unwrap();
    assert!(def_dir_out.status.success());
    let def_dir_payload: Value = serde_json::from_slice(&def_dir_out.stdout).unwrap();
    let def_dir_args: Vec<String> = def_dir_payload["mcpServers"]["everyindex"]["args"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect();
    let def_model_idx = def_dir_args
        .iter()
        .position(|a| a == "--clipstral-model")
        .expect("existing local directory matching DEFAULT_CLIPSTRAL_MODEL must be forwarded");
    assert_eq!(
        def_dir_args[def_model_idx + 1],
        std::fs::canonicalize(&default_model_dir)
            .unwrap()
            .to_string_lossy()
    );

    // A regular file is NOT a model directory and must NOT be absolutized as a local model dir.
    let fake_file = tmp.path().join("not-a-model-dir");
    std::fs::write(&fake_file, b"plain file").unwrap();
    let file_out = eidx_bin()
        .current_dir(tmp.path())
        .args([
            "--visual",
            "--clipstral-model",
            "not-a-model-dir",
            "--json",
            "mcp",
            "setup",
        ])
        .output()
        .unwrap();
    assert!(file_out.status.success());
    let file_payload: Value = serde_json::from_slice(&file_out.stdout).unwrap();
    let file_args: Vec<String> = file_payload["mcpServers"]["everyindex"]["args"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect();
    let file_model_idx = file_args
        .iter()
        .position(|a| a == "--clipstral-model")
        .unwrap();
    assert_eq!(file_args[file_model_idx + 1], "not-a-model-dir");
}

#[cfg(unix)]
#[test]
fn symlinked_eidx_binary_resolves_clipstral_helper_from_unrelated_working_dir() {
    let tmp = TempDir::new().unwrap();
    let link_dir = tmp.path().join("bin");
    let unrelated_cwd = tmp.path().join("somewhere_else");
    std::fs::create_dir_all(&link_dir).unwrap();
    std::fs::create_dir_all(&unrelated_cwd).unwrap();

    let symlink_eidx = link_dir.join("eidx");
    std::os::unix::fs::symlink(eidx_bin_path(), &symlink_eidx).unwrap();

    let out = Command::new(&symlink_eidx)
        .current_dir(&unrelated_cwd)
        .args(["--visual", "--json", "mcp", "setup"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "symlinked eidx mcp setup failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let payload: Value = serde_json::from_slice(&out.stdout).unwrap();
    let args: Vec<String> = payload["mcpServers"]["everyindex"]["args"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect();

    let helper_idx = args
        .iter()
        .position(|a| a == "--clipstral-helper")
        .expect("symlinked eidx --visual mcp setup must resolve and forward --clipstral-helper");
    let resolved_helper = std::path::PathBuf::from(&args[helper_idx + 1]);
    assert!(
        resolved_helper.is_file()
            && resolved_helper.ends_with("helpers/clipstral/clipstral_embed.py"),
        "expected canonical repo helper path, got: {}",
        resolved_helper.display()
    );
}

#[cfg(unix)]
#[test]
fn apple_photos_permission_denied_surfaces_full_disk_access_hint() {
    use std::os::unix::fs::PermissionsExt;

    // Skip if running as root (chmod 000 does not deny root).
    let is_root = Command::new("id")
        .arg("-u")
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .is_some_and(|s| s.trim() == "0");
    if is_root {
        return;
    }

    let tmp = TempDir::new().unwrap();
    let lib = tmp.path().join("Locked.photoslibrary");
    let db_dir = lib.join("database");
    std::fs::create_dir_all(&db_dir).unwrap();
    let db_file = db_dir.join("Photos.sqlite");
    std::fs::write(&db_file, b"").unwrap();
    std::fs::set_permissions(&db_dir, std::fs::Permissions::from_mode(0o000)).unwrap();

    let conn = ApplePhotosConnector::new(&lib);
    let err = conn.scan().unwrap_err();

    // Registration must also surface the Full Disk Access hint rather than "not found".
    let cat = Catalog::open(tmp.path().join("fda_cat.sqlite")).unwrap();
    let reg_err = cat
        .register_apple_photos_source(&lib, Some("my-photos"))
        .unwrap_err();

    // Restore permissions before asserting so TempDir cleans up cleanly.
    let _ = std::fs::set_permissions(&db_dir, std::fs::Permissions::from_mode(0o755));

    let msg = err.to_string();
    assert!(
        msg.contains("Full Disk Access"),
        "expected Full Disk Access hint on Photos.sqlite scan permission error, got: {msg}"
    );
    let reg_msg = reg_err.to_string();
    assert!(
        reg_msg.contains("Full Disk Access"),
        "expected Full Disk Access hint on Photos.sqlite registration permission error, got: {reg_msg}"
    );

    // After restoring permissions, verify chmod 000 on Photos.sqlite itself (readable parent dir)
    // AND chmod 000 on the library bundle parent BOTH surface the Full Disk Access hint.
    std::fs::set_permissions(&db_file, std::fs::Permissions::from_mode(0o000)).unwrap();
    let file_denied_err = cat
        .register_apple_photos_source(&lib, Some("my-photos"))
        .unwrap_err();
    let _ = std::fs::set_permissions(&db_file, std::fs::Permissions::from_mode(0o644));
    assert!(
        file_denied_err.to_string().contains("Full Disk Access"),
        "unreadable Photos.sqlite must surface Full Disk Access hint: {file_denied_err}"
    );

    let locked_parent = tmp.path().join("locked_parent");
    let nested_lib = locked_parent.join("Nested.photoslibrary");
    std::fs::create_dir_all(nested_lib.join("database")).unwrap();
    std::fs::write(nested_lib.join("database/Photos.sqlite"), b"").unwrap();
    std::fs::set_permissions(&locked_parent, std::fs::Permissions::from_mode(0o000)).unwrap();
    let parent_denied_err = cat
        .register_apple_photos_source(&nested_lib, Some("nested-photos"))
        .unwrap_err();
    let _ = std::fs::set_permissions(&locked_parent, std::fs::Permissions::from_mode(0o755));
    assert!(
        parent_denied_err.to_string().contains("Full Disk Access"),
        "inaccessible Photos library path must surface Full Disk Access hint: {parent_denied_err}"
    );

    // Duplicate Apple Photos Source name must return DuplicateSourceName.
    cat.register_apple_photos_source(&lib, Some("my-photos"))
        .unwrap();
    let lib2 = tmp.path().join("Second.photoslibrary");
    std::fs::create_dir_all(lib2.join("database")).unwrap();
    std::fs::write(lib2.join("database/Photos.sqlite"), b"").unwrap();
    let dup_err = cat
        .register_apple_photos_source(&lib2, Some("my-photos"))
        .unwrap_err();
    assert!(
        matches!(dup_err, CatalogError::DuplicateSourceName { .. }),
        "expected DuplicateSourceName on Apple Photos name collision, got: {dup_err:?}"
    );
}

#[test]
fn remove_source_succeeds_on_populated_legacy_catalog_preserving_historical_rows() {
    let tmp = TempDir::new().unwrap();
    let catalog_path = tmp.path().join("legacy_rm.sqlite");
    let src_dir = tmp.path().join("docs");
    std::fs::create_dir_all(&src_dir).unwrap();
    let note_path = src_dir.join("note.txt");
    std::fs::write(&note_path, "legacy action history test").unwrap();

    let src_id: i64;
    let item_id: i64;
    {
        let mut catalog = Catalog::open(&catalog_path).unwrap();
        let src = catalog
            .register_local_source(&src_dir, Some("legacy_docs"))
            .unwrap();
        src_id = src.id;
        catalog
            .sync_source(&src.name, &fast_stub_interpreters())
            .unwrap();
        let matches = catalog
            .search(&SearchQuery::new("legacy action history"))
            .unwrap();
        assert_eq!(matches.len(), 1);
        item_id = matches[0].item_id;
    }

    // Populate pre-ADR-0011 legacy tables with non-cascading FKs to items(id) and sources(id).
    {
        let conn = rusqlite::Connection::open(&catalog_path).unwrap();
        conn.execute_batch(
            "CREATE TABLE action_plans (id TEXT PRIMARY KEY, status TEXT NOT NULL, created_at_ms INTEGER NOT NULL);
             CREATE TABLE action_plan_items (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 plan_id TEXT NOT NULL REFERENCES action_plans(id) ON DELETE CASCADE,
                 action_index INTEGER NOT NULL,
                 action_kind TEXT NOT NULL,
                 item_id INTEGER REFERENCES items(id),
                 source_id INTEGER REFERENCES sources(id),
                 source_name TEXT NOT NULL,
                 before_locator TEXT NOT NULL,
                 after_locator TEXT NOT NULL
             );
             CREATE TABLE action_journal (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 plan_id TEXT REFERENCES action_plans(id),
                 action_kind TEXT NOT NULL,
                 item_id INTEGER REFERENCES items(id),
                 source_id INTEGER REFERENCES sources(id),
                 before_locator TEXT NOT NULL,
                 after_locator TEXT NOT NULL,
                 status TEXT NOT NULL,
                 executed_at_ms INTEGER NOT NULL
             );
             INSERT INTO action_plans (id, status, created_at_ms) VALUES ('p1', 'executed', 1);",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO action_plan_items (plan_id, action_index, action_kind, item_id, source_id, source_name, before_locator, after_locator)
             VALUES ('p1', 0, 'rename', ?1, ?2, 'legacy_docs', '/a', '/b')",
            rusqlite::params![item_id, src_id],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO action_journal (plan_id, action_kind, item_id, source_id, before_locator, after_locator, status, executed_at_ms)
             VALUES ('p1', 'rename', ?1, ?2, '/a', '/b', 'executed', 2)",
            rusqlite::params![item_id, src_id],
        )
        .unwrap();
    }

    // Removing the Source must succeed transactionally and preserve historical rows with NULL FKs.
    let mut catalog = Catalog::open(&catalog_path).unwrap();
    let report = catalog.remove_source("legacy_docs").unwrap();
    assert_eq!(report.removed_items, 1);

    let conn = rusqlite::Connection::open(&catalog_path).unwrap();
    let (api_item, api_src): (Option<i64>, Option<i64>) = conn
        .query_row(
            "SELECT item_id, source_id FROM action_plan_items WHERE plan_id = 'p1'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(api_item, None);
    assert_eq!(api_src, None);

    let (aj_item, aj_src): (Option<i64>, Option<i64>) = conn
        .query_row(
            "SELECT item_id, source_id FROM action_journal WHERE plan_id = 'p1'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(aj_item, None);
    assert_eq!(aj_src, None);
}
