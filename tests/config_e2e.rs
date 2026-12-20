//! End-to-end tests for the local private configuration file (`eidx config` / ADR 0035).

mod common;

use common::{MockHttpResponse, eidx_bin, spawn_mock_http_server};
use serde_json::{Value, json};
use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};

fn run_json(cmd: &mut std::process::Command) -> Value {
    let out = cmd.output().expect("spawn eidx");
    assert!(
        out.status.success(),
        "expected success, got {:?}\nstdout: {}\nstderr: {}",
        out.status,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).expect("valid JSON stdout")
}

#[test]
fn config_cli_crud_permissions_and_validation() {
    let dir = tempfile::tempdir().unwrap();
    let cfg_path = dir.path().join("private").join("config.toml");

    // `config path` works before file exists.
    let path_json = run_json(eidx_bin().args([
        "--json",
        "--config",
        cfg_path.to_str().unwrap(),
        "config",
        "path",
    ]));
    assert_eq!(path_json["path"], cfg_path.to_str().unwrap());
    assert_eq!(path_json["exists"], false);
    assert_eq!(path_json["disabled"], false);

    // `config keys` lists all supported keys.
    let keys_json = run_json(eidx_bin().args(["--json", "config", "keys"]));
    let keys = keys_json.as_array().unwrap();
    assert!(keys.iter().any(|k| k["key"] == "semantic_url"));
    assert!(keys.iter().any(|k| k["key"] == "triage_url"));
    assert!(!keys.iter().any(|k| k["key"] == "clipstral_cmd"));

    // `config unset` on a missing file succeeds without creating the directory or file.
    let unset_missing = run_json(eidx_bin().args([
        "--json",
        "--config",
        cfg_path.to_str().unwrap(),
        "config",
        "unset",
        "semantic_url",
    ]));
    assert_eq!(unset_missing["removed"], false);
    assert!(!cfg_path.exists());
    assert!(!cfg_path.parent().unwrap().exists());

    // `config set` validates and writes atomically with private permissions.
    let set_url = run_json(eidx_bin().args([
        "--json",
        "--config",
        cfg_path.to_str().unwrap(),
        "config",
        "set",
        "semantic_url",
        "http://127.0.0.1:8080",
    ]));
    assert_eq!(set_url["key"], "semantic_url");
    assert_eq!(set_url["value"], "http://127.0.0.1:8080");

    let set_bool = run_json(eidx_bin().args([
        "--json",
        "--config",
        cfg_path.to_str().unwrap(),
        "config",
        "set",
        "rerank",
        "false",
    ]));
    assert_eq!(set_bool["value"], false);

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&cfg_path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            fs::metadata(cfg_path.parent().unwrap())
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
    }

    // `config get` and `config show` return the stored values.
    let get_out = eidx_bin()
        .args([
            "--config",
            cfg_path.to_str().unwrap(),
            "config",
            "get",
            "semantic_url",
        ])
        .output()
        .unwrap();
    assert!(get_out.status.success());
    assert_eq!(
        String::from_utf8_lossy(&get_out.stdout).trim(),
        "http://127.0.0.1:8080"
    );

    let show_json = run_json(eidx_bin().args([
        "--json",
        "--config",
        cfg_path.to_str().unwrap(),
        "config",
        "show",
    ]));
    assert_eq!(show_json["exists"], true);
    assert_eq!(show_json["values"]["semantic_url"], "http://127.0.0.1:8080");
    assert_eq!(show_json["values"]["rerank"], false);

    // Reject unknown keys, non-loopback URLs, and wrong types before touching the file.
    let before = fs::read_to_string(&cfg_path).unwrap();
    for bad_args in [
        vec!["config", "set", "unknown_key", "abc"],
        vec!["config", "set", "semantic_url", "https://api.example.com"],
        vec!["config", "set", "triage_url", "http://192.168.1.5:8080"],
        vec!["config", "set", "rerank", "maybe"],
        vec!["config", "set", "tesseract_lang", "../etc/passwd"],
    ] {
        let out = eidx_bin()
            .args(["--config", cfg_path.to_str().unwrap()])
            .args(&bad_args)
            .output()
            .unwrap();
        assert!(!out.status.success(), "expected failure for {bad_args:?}");
    }
    assert_eq!(fs::read_to_string(&cfg_path).unwrap(), before);

    // `config unset` removes the key.
    let unset = run_json(eidx_bin().args([
        "--json",
        "--config",
        cfg_path.to_str().unwrap(),
        "config",
        "unset",
        "semantic_url",
    ]));
    assert_eq!(unset["removed"], true);
    let get_after = eidx_bin()
        .args([
            "--config",
            cfg_path.to_str().unwrap(),
            "config",
            "get",
            "semantic_url",
        ])
        .output()
        .unwrap();
    assert!(!get_after.status.success());
}

#[test]
fn config_precedence_drives_catalog_triage_and_overrides() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let xdg = dir.path().join("xdg");
    let docs = dir.path().join("docs");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&docs).unwrap();
    fs::write(docs.join("note.txt"), "Quarterly hardware roadmap notes").unwrap();

    // Mock loopback OpenAI triage server returning deterministic Noul JSON.
    let seen_models: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let seen_clone = Arc::clone(&seen_models);
    let server = spawn_mock_http_server(move |req| {
        let body: Value = serde_json::from_str(&req.body).unwrap_or(Value::Null);
        if let Some(m) = body.get("model").and_then(Value::as_str) {
            seen_clone.lock().unwrap().push(m.to_string());
        }
        MockHttpResponse::ok_json(&json!({
            "choices": [{
                "message": {
                    "content": "{\"answers\":{\"relevant\":{\"outcome\":\"yes\",\"confidence\":0.92}}}"
                }
            }]
        }))
    });

    // Write config under XDG_CONFIG_HOME/everyindex/config.toml using ~/ catalog path.
    let xdg_cfg = xdg.join("everyindex").join("config.toml");
    fs::create_dir_all(xdg_cfg.parent().unwrap()).unwrap();
    fs::write(
        &xdg_cfg,
        format!(
            concat!(
                "catalog = \"~/cat/index.sqlite\"\n",
                "semantic = false\n",
                "rerank = false\n",
                "triage_url = \"{}\"\n",
                "triage_model = \"from-config\"\n",
            ),
            server.base_url
        ),
    )
    .unwrap();

    // 1. Default discovery via XDG_CONFIG_HOME (no --catalog, no --triage-url, no --triage-model).
    let run_with_xdg = |extra_args: &[&str]| {
        let mut cmd = eidx_bin();
        cmd.env_remove("EIDX_NO_CONFIG")
            .env_remove("EIDX_SEMANTIC")
            .env_remove("EIDX_RERANK")
            .env("HOME", &home)
            .env("XDG_CONFIG_HOME", &xdg)
            .args(extra_args);
        cmd
    };

    let add_out = run_with_xdg(&["source", "add", "--name", "docs", docs.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        add_out.status.success(),
        "{}",
        String::from_utf8_lossy(&add_out.stderr)
    );
    let expected_catalog = home.join("cat").join("index.sqlite");
    assert!(
        expected_catalog.is_file(),
        "catalog created via ~/ in config.toml"
    );

    let sync_out = run_with_xdg(&["sync"]).output().unwrap();
    assert!(
        sync_out.status.success(),
        "{}",
        String::from_utf8_lossy(&sync_out.stderr)
    );

    // Triage picks up triage_url + triage_model from config.toml automatically.
    let triage_cfg = run_json(&mut run_with_xdg(&[
        "--json",
        "triage",
        "--all",
        "--question",
        "relevant",
        "--instructions",
        "Is this a roadmap?",
    ]));
    assert_eq!(triage_cfg["evaluated"], 1);
    assert_eq!(triage_cfg["selected"][0]["decisions"][0]["outcome"], "yes");
    assert_eq!(seen_models.lock().unwrap().as_slice(), &["from-config"]);

    // 2. Env var EIDX_TRIAGE_MODEL overrides config.toml.
    let mut env_cmd = run_with_xdg(&[
        "--json",
        "triage",
        "--all",
        "--no-persist",
        "--question",
        "relevant",
        "--instructions",
        "Is this a roadmap?",
    ]);
    env_cmd.env("EIDX_TRIAGE_MODEL", "from-env");
    let _ = run_json(&mut env_cmd);
    assert_eq!(
        seen_models.lock().unwrap().last().map(String::as_str),
        Some("from-env")
    );

    // 3. CLI flag --triage-model overrides BOTH env var and config.toml.
    let mut cli_cmd = run_with_xdg(&[
        "--json",
        "--triage-model",
        "from-cli",
        "triage",
        "--all",
        "--no-persist",
        "--question",
        "relevant",
        "--instructions",
        "Is this a roadmap?",
    ]);
    cli_cmd.env("EIDX_TRIAGE_MODEL", "from-env");
    let _ = run_json(&mut cli_cmd);
    assert_eq!(
        seen_models.lock().unwrap().last().map(String::as_str),
        Some("from-cli")
    );

    // 4. --no-config bypasses XDG config.toml (status reports no Catalog at default path).
    let no_cfg = run_with_xdg(&["--no-config", "--json", "status"])
        .output()
        .unwrap();
    assert!(no_cfg.status.success());
    let status_val: Value = serde_json::from_slice(&no_cfg.stdout).unwrap();
    assert_eq!(status_val["catalog_exists"], false);

    // 5. --config + --no-config together on CLI fails cleanly.
    let conflict = eidx_bin()
        .args([
            "--config",
            xdg_cfg.to_str().unwrap(),
            "--no-config",
            "status",
        ])
        .output()
        .unwrap();
    assert!(!conflict.status.success());
    assert!(
        String::from_utf8_lossy(&conflict.stderr).contains("cannot be used together"),
        "stderr: {}",
        String::from_utf8_lossy(&conflict.stderr)
    );
}

#[test]
fn doctor_redacts_config_status_and_handles_invalid_files_gracefully() {
    let dir = tempfile::tempdir().unwrap();
    let cfg_path = dir.path().join("secret-dir-name").join("config.toml");
    fs::create_dir_all(cfg_path.parent().unwrap()).unwrap();
    fs::write(
        &cfg_path,
        "semantic = false\nrerank = false\ntriage_url = \"http://127.0.0.1:19999\"\ntriage_model = \"secret-model-xyz\"\n",
    )
    .unwrap();

    // Valid config: doctor reports loaded count without leaking path, URL, or model name.
    let ok_report = run_json(eidx_bin().args([
        "--json",
        "--config",
        cfg_path.to_str().unwrap(),
        "--catalog",
        dir.path().join("missing.sqlite").to_str().unwrap(),
        "doctor",
    ]));
    let ok_str = ok_report.to_string();
    assert!(!ok_str.contains("secret-dir-name"));
    assert!(!ok_str.contains("19999"));
    assert!(!ok_str.contains("secret-model-xyz"));
    let check = ok_report["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == "config_file")
        .expect("config_file check present");
    assert_eq!(check["status"], "ok");
    assert_eq!(check["detail"], "loaded 4 setting(s)");

    // Invalid config: non-doctor commands fail closed, while doctor succeeds with a redacted warn.
    fs::write(
        &cfg_path,
        "unknown_secret_key = \"http://evil.invalid/leak\"\n",
    )
    .unwrap();

    let status_fail = eidx_bin()
        .args(["--config", cfg_path.to_str().unwrap(), "status"])
        .output()
        .unwrap();
    assert!(!status_fail.status.success());

    let bad_report = run_json(eidx_bin().args([
        "--json",
        "--config",
        cfg_path.to_str().unwrap(),
        "--catalog",
        dir.path().join("missing.sqlite").to_str().unwrap(),
        "doctor",
    ]));
    let bad_str = bad_report.to_string();
    assert!(!bad_str.contains("secret-dir-name"));
    assert!(!bad_str.contains("unknown_secret_key"));
    assert!(!bad_str.contains("evil.invalid"));
    let bad_check = bad_report["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == "config_file")
        .expect("config_file check present");
    assert_eq!(bad_check["status"], "warn");
    assert_eq!(
        bad_check["detail"],
        "config file has invalid syntax or values"
    );
}

#[test]
fn mcp_setup_and_background_sync_inherit_config_and_forward_explicit_config_flag() {
    let dir = tempfile::tempdir().unwrap();
    let cfg_path = dir.path().join("my.toml");
    let cat_path = dir.path().join("cat.sqlite");
    fs::write(
        &cfg_path,
        format!(
            concat!(
                "catalog = \"{}\"\n",
                "semantic = false\n",
                "rerank = false\n",
                "visual_url = \"http://127.0.0.1:8082\"\n",
                "visual_model = \"local-vis\"\n",
                "speech_url = \"http://127.0.0.1:8083\"\n",
                "triage_url = \"http://127.0.0.1:8084\"\n",
            ),
            cat_path.display()
        ),
    )
    .unwrap();

    // `mcp setup` forwards --config and resolved model flags.
    let mcp = run_json(eidx_bin().args([
        "--json",
        "--config",
        cfg_path.to_str().unwrap(),
        "mcp",
        "setup",
    ]));
    let mcp_args: Vec<&str> = mcp["mcpServers"]["everyindex"]["args"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert!(mcp_args.contains(&"--config"));
    assert!(mcp_args.contains(&"--visual-url"));
    assert!(mcp_args.contains(&"http://127.0.0.1:8082"));
    assert!(mcp_args.contains(&"--triage-url"));
    assert!(mcp_args.contains(&"http://127.0.0.1:8084"));

    // `--no-visual` overrides visual_url from config.toml in `mcp setup` too!
    let mcp_no_vis = run_json(eidx_bin().args([
        "--json",
        "--config",
        cfg_path.to_str().unwrap(),
        "--no-visual",
        "mcp",
        "setup",
    ]));
    let no_vis_args: Vec<&str> = mcp_no_vis["mcpServers"]["everyindex"]["args"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert!(no_vis_args.contains(&"--no-visual"));
    assert!(!no_vis_args.contains(&"--visual-url"));

    // `systemd print` forwards --config and resolved speech/visual URLs.
    let systemd_out = eidx_bin()
        .args(["--config", cfg_path.to_str().unwrap(), "systemd", "print"])
        .output()
        .unwrap();
    assert!(systemd_out.status.success());
    let systemd_text = String::from_utf8_lossy(&systemd_out.stdout);
    assert!(systemd_text.contains("--config"));
    assert!(systemd_text.contains("--visual-url"));
    assert!(systemd_text.contains("--speech-url"));
}

#[test]
fn missing_explicit_config_fails_while_missing_default_config_is_silent() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("does-not-exist.toml");
    let err = eidx_bin()
        .args(["--config", missing.to_str().unwrap(), "status"])
        .output()
        .unwrap();
    assert!(!err.status.success());
    assert!(String::from_utf8_lossy(&err.stderr).contains("config file not found"));

    // Missing default config under a fresh HOME succeeds silently.
    let home = dir.path().join("empty-home");
    fs::create_dir_all(&home).unwrap();
    let ok = eidx_bin()
        .env_remove("EIDX_NO_CONFIG")
        .env_remove("XDG_CONFIG_HOME")
        .env("HOME", &home)
        .args(["--json", "status"])
        .output()
        .unwrap();
    assert!(
        ok.status.success(),
        "{}",
        String::from_utf8_lossy(&ok.stderr)
    );
    let parsed: Value = serde_json::from_slice(&ok.stdout).unwrap();
    assert_eq!(parsed["catalog_exists"], false);
    assert!(
        !Path::new(&home)
            .join(".config/everyindex/config.toml")
            .exists()
    );
}

#[test]
fn mcp_peer_service_and_doctor_handle_overrides_and_env_precedence() {
    let dir = tempfile::tempdir().unwrap();
    let cfg_path = dir.path().join("override.toml");
    let cat_path = dir.path().join("cat.sqlite");
    fs::write(
        &cfg_path,
        format!(
            concat!(
                "catalog = \"{}\"\n",
                "query_log = true\n",
                "semantic = false\n",
                "rerank = false\n",
                "visual = false\n",
                "triage_url = \"http://127.0.0.1:19998\"\n",
                "ollama_url = \"http://127.0.0.1:1\"\n",
            ),
            cat_path.display()
        ),
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&cfg_path, fs::Permissions::from_mode(0o600)).unwrap();
    }

    // 1. `mcp setup` with `query_log = true` in config.toml emits the config.toml warning note.
    let mcp_on = eidx_bin()
        .args([
            "--json",
            "--config",
            cfg_path.to_str().unwrap(),
            "mcp",
            "setup",
        ])
        .output()
        .unwrap();
    assert!(mcp_on.status.success());
    assert!(
        String::from_utf8_lossy(&mcp_on.stderr).contains("query_log = true is set in config.toml"),
        "stderr: {}",
        String::from_utf8_lossy(&mcp_on.stderr)
    );

    // 2. Explicit `--query-log=false`, `--semantic`, and `--rerank` emit explicit override flags
    // so the spawned MCP server does not silently revert to config.toml's booleans.
    let mcp_override = eidx_bin()
        .env_remove("EIDX_SEMANTIC")
        .env_remove("EIDX_RERANK")
        .args([
            "--json",
            "--config",
            cfg_path.to_str().unwrap(),
            "--query-log=false",
            "--semantic",
            "--rerank",
            "mcp",
            "setup",
        ])
        .output()
        .unwrap();
    assert!(mcp_override.status.success());
    let mcp_val: Value = serde_json::from_slice(&mcp_override.stdout).unwrap();
    let mcp_args: Vec<&str> = mcp_val["mcpServers"]["everyindex"]["args"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert!(mcp_args.contains(&"--query-log=false"), "{mcp_args:?}");
    assert!(!mcp_args.contains(&"--query-log"), "{mcp_args:?}");
    assert!(mcp_args.contains(&"--semantic"), "{mcp_args:?}");
    assert!(mcp_args.contains(&"--rerank"), "{mcp_args:?}");

    // 3. `EIDX_QUERY_LOG=0` + CLI `--query-log` must NOT emit a false "EIDX_QUERY_LOG is on" note.
    let mcp_cli_qlog = eidx_bin()
        .env("EIDX_QUERY_LOG", "0")
        .args(["--json", "--query-log", "mcp", "setup"])
        .output()
        .unwrap();
    assert!(mcp_cli_qlog.status.success());
    assert!(!String::from_utf8_lossy(&mcp_cli_qlog.stderr).contains("EIDX_QUERY_LOG is on"));

    // 4. `eidx config path --json` preserves EIDX_CONFIG even when EIDX_NO_CONFIG=1.
    let path_disabled = run_json(
        eidx_bin()
            .env("EIDX_CONFIG", cfg_path.to_str().unwrap())
            .env("EIDX_NO_CONFIG", "1")
            .args(["--json", "config", "path"]),
    );
    assert_eq!(path_disabled["path"], cfg_path.to_str().unwrap());
    assert_eq!(path_disabled["disabled"], true);

    // 5. `--no-config=false` on CLI overrides `EIDX_NO_CONFIG=1` in env.
    let doctor_override = run_json(
        eidx_bin()
            .env("EIDX_CONFIG", cfg_path.to_str().unwrap())
            .env("EIDX_NO_CONFIG", "1")
            .env_remove("EIDX_SEMANTIC")
            .env_remove("EIDX_RERANK")
            .args(["--json", "--no-config=false", "doctor"]),
    );
    let checks = doctor_override["checks"].as_array().unwrap();
    let cfg_check = checks.iter().find(|c| c["name"] == "config_file").unwrap();
    assert_eq!(cfg_check["detail"], "loaded 7 setting(s)");
    let vis_check = checks
        .iter()
        .find(|c| c["name"] == "visual_search")
        .unwrap();
    assert_eq!(vis_check["detail"], "disabled (config.toml)");
    let clip_check = checks
        .iter()
        .find(|c| c["name"] == "clipstral_helper")
        .unwrap();
    assert_eq!(clip_check["status"], "ok");

    // 6. `peer service print` forwards explicit `--config` and `--no-config`.
    let peer_cfg = run_json(eidx_bin().args([
        "--json",
        "--config",
        cfg_path.to_str().unwrap(),
        "peer",
        "service",
        "print",
        "--unit",
        "everyindex-peer.service",
    ]));
    assert!(
        peer_cfg["content"].as_str().unwrap().contains("--config"),
        "{peer_cfg}"
    );
    let peer_no_cfg = run_json(eidx_bin().args([
        "--json",
        "--no-config",
        "peer",
        "service",
        "print",
        "--unit",
        "everyindex-peer.service",
    ]));
    assert!(
        peer_no_cfg["content"]
            .as_str()
            .unwrap()
            .contains("--no-config"),
        "{peer_no_cfg}"
    );
}
