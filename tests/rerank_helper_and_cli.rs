use everyindex::interpreter::{
    DEFAULT_RERANK_MODEL, RerankInterpreter, RerankSubprocessInterpreter,
};
use serde_json::Value;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use tempfile::TempDir;

fn helper() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("helpers/rerank/rerank.py")
}

#[test]
fn helper_help_and_self_check_need_no_model_or_mlx() {
    let compile = Command::new("python3")
        .args(["-m", "py_compile"])
        .arg(helper())
        .output()
        .unwrap();
    assert!(compile.status.success());
    let help = Command::new("python3")
        .arg(helper())
        .arg("--help")
        .output()
        .unwrap();
    assert!(help.status.success());
    assert!(String::from_utf8_lossy(&help.stdout).contains(DEFAULT_RERANK_MODEL));
    let check = Command::new("python3")
        .arg(helper())
        .arg("--self-check")
        .output()
        .unwrap();
    assert!(check.status.success());
    let metadata: Value = serde_json::from_slice(&check.stdout).unwrap();
    assert_eq!(metadata["model"], DEFAULT_RERANK_MODEL);
    assert_eq!(metadata["max_tokens"], 512);
    assert_eq!(metadata["batch_size"], 8);
}

#[test]
fn persistent_helper_serializes_concurrent_request_response_transactions() {
    let tmp = TempDir::new().unwrap();
    let stub = tmp.path().join("helper.py");
    std::fs::write(
        &stub,
        r#"import json, sys, time
for line in sys.stdin:
    r=json.loads(line)
    if r['op']=='ping': out={'ok':True,'model':'fake'}
    else:
        time.sleep(.005)
        out={'ok':True,'scores':[float(r['query'])]*len(r['documents'])}
    print(json.dumps(out), flush=True)
"#,
    )
    .unwrap();
    let client = Arc::new(RerankSubprocessInterpreter::from_command(
        "python3",
        vec![stub.to_string_lossy().into_owned()],
        "fake",
    ));
    assert_eq!(client.ping().unwrap(), "fake");
    std::thread::scope(|scope| {
        for i in 1..8 {
            let client = Arc::clone(&client);
            scope.spawn(move || {
                let p = i as f64 / 10.0;
                assert_eq!(
                    client
                        .rerank(&p.to_string(), &["synthetic".into()])
                        .unwrap(),
                    vec![p]
                );
            });
        }
    });
}

#[test]
fn cli_rerank_env_and_helper_are_forwarded_to_mcp_setup() {
    let tmp = TempDir::new().unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_eidx"))
        .env("EIDX_RERANK", "1")
        .args(["--rerank-helper"])
        .arg(helper())
        .args(["--catalog"])
        .arg(tmp.path().join("catalog.sqlite"))
        .args(["mcp", "setup", "--json"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let config: Value = serde_json::from_slice(&out.stdout).unwrap();
    let args = config["mcpServers"]["everyindex"]["args"]
        .as_array()
        .unwrap();
    assert!(args.iter().any(|a| a == "--rerank"));
    assert!(args.iter().any(|a| a == "--rerank-helper"));
}

#[test]
#[ignore = "Loads cached/downloaded local Qwen3 MLX weights (335 MB); Apple Silicon only"]
fn real_local_reranker_prefers_a_relevant_document() {
    let client = RerankSubprocessInterpreter::for_uv_helper(helper());
    let scores = client
        .rerank(
            "What is the capital of France?",
            &[
                "Paris is the capital of France.".into(),
                "Bananas are yellow.".into(),
            ],
        )
        .unwrap();
    assert!(scores[0] > scores[1]);
}

fn recovery_after_bad_response(mode: &str) {
    let tmp = TempDir::new().unwrap();
    let marker = tmp.path().join("spawned");
    let code = r#"import json,sys,pathlib
marker=pathlib.Path(sys.argv[1]); bad=not marker.exists(); marker.touch()
for line in sys.stdin:
 r=json.loads(line)
 if bad:
  mode=sys.argv[2]
  if mode=='crash': sys.exit(1)
  print({'malformed':'not json','wrong_count':'{"ok":true,"scores":[]}', 'nan':'{"ok":true,"scores":[NaN]}'}[mode],flush=True)
 else: print(json.dumps({'ok':True,'scores':[.8]*len(r['documents'])}),flush=True)
"#;
    let client = RerankSubprocessInterpreter::from_command(
        "python3",
        vec![
            "-c".into(),
            code.into(),
            marker.to_string_lossy().into_owned(),
            mode.into(),
        ],
        "fake",
    );
    assert!(
        client
            .rerank("synthetic", &["synthetic passage".into()])
            .is_err()
    );
    assert_eq!(
        client
            .rerank("synthetic", &["synthetic passage".into()])
            .unwrap(),
        vec![0.8]
    );
}

#[test]
fn helper_crash_mid_request_recovers_on_next_call() {
    recovery_after_bad_response("crash");
}
#[test]
fn malformed_helper_response_recovers_on_next_call() {
    recovery_after_bad_response("malformed");
}
#[test]
fn wrong_count_helper_response_recovers_on_next_call() {
    recovery_after_bad_response("wrong_count");
}
#[test]
fn nan_helper_response_recovers_on_next_call() {
    recovery_after_bad_response("nan");
}

#[test]
fn first_model_request_has_a_separate_allowance_even_after_ping() {
    use std::time::Duration;
    let code = r#"import sys,json,time
for line in sys.stdin:
 r=json.loads(line)
 if r['op']=='ping': print('{"ok":true,"model":"fake"}',flush=True)
 else:
  time.sleep(.2)
  print(json.dumps({'ok':True,'scores':[.5]*len(r['documents'])}),flush=True)
"#;
    let client = RerankSubprocessInterpreter::from_command(
        "python3",
        vec!["-c".into(), code.into()],
        "fake",
    )
    .with_timeout(Duration::from_millis(100))
    .with_startup_timeout(Duration::from_secs(1));
    assert_eq!(client.ping().unwrap(), "fake");
    assert_eq!(
        client
            .rerank("synthetic", &["synthetic passage".into()])
            .unwrap(),
        vec![0.5]
    );
    assert!(
        client
            .rerank("synthetic", &["synthetic passage".into()])
            .is_err()
    );
    assert_eq!(
        client
            .rerank("synthetic", &["synthetic passage".into()])
            .unwrap(),
        vec![0.5]
    );
}

#[test]
fn disabled_cli_search_never_launches_the_configured_reranker() {
    let tmp = TempDir::new().unwrap();
    let script = tmp.path().join("rerank.py");
    let marker = tmp.path().join("called");
    std::fs::write(
        &script,
        format!(
            "from pathlib import Path\nPath({:?}).touch()\nraise RuntimeError('must not run')\n",
            marker.to_str().unwrap()
        ),
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_eidx"))
        .env("EIDX_RERANK", "0")
        .args(["--no-semantic", "--rerank-helper"])
        .arg(script)
        .arg("--catalog")
        .arg(tmp.path().join("catalog.sqlite"))
        .args(["search", "synthetic orchard"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!marker.exists());
}
