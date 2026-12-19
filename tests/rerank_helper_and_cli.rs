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
    assert_eq!(
        metadata["revision"],
        everyindex::interpreter::RERANK_MODEL_REVISION,
        "the Rust cache probe and the helper must pin the same revision"
    );
    assert_eq!(metadata["multimodal"], true);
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

fn mcp_setup_args(env: &[(&str, &str)], extra: &[&std::ffi::OsStr]) -> Vec<Value> {
    let tmp = TempDir::new().unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_eidx"));
    cmd.env_remove("EIDX_RERANK")
        .env_remove("EIDX_RERANK_HELPER")
        .env_remove("EIDX_RERANK_URL")
        .env_remove("EIDX_RERANK_MODEL")
        .env_remove("EIDX_SEMANTIC_URL")
        .env_remove("EIDX_SEMANTIC_MODEL");
    for (k, v) in env {
        cmd.env(k, v);
    }
    let out = cmd
        .args(extra)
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
    config["mcpServers"]["everyindex"]["args"]
        .as_array()
        .unwrap()
        .clone()
}

#[test]
fn mcp_setup_carries_rerank_flags_only_when_they_differ_from_the_default() {
    let on = mcp_setup_args(&[], &[]);
    assert!(!on.iter().any(|a| a == "--no-rerank" || a == "--rerank"));
    assert!(!on.iter().any(|a| a == "--rerank-helper"));
    for off in [
        mcp_setup_args(&[("EIDX_RERANK", "0")], &[]),
        mcp_setup_args(&[], &["--no-rerank".as_ref()]),
    ] {
        assert!(off.iter().any(|a| a == "--no-rerank"), "{off:?}");
    }
    let helper = helper();
    let explicit = mcp_setup_args(&[], &["--rerank-helper".as_ref(), helper.as_os_str()]);
    assert!(explicit.iter().any(|a| a == "--rerank-helper"));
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
    // The first process answers one request correctly (a successful start), then misbehaves
    // on its second; its replacement behaves. Runtime failures stay lazily recoverable.
    let tmp = TempDir::new().unwrap();
    let marker = tmp.path().join("spawned");
    let code = r#"import json,sys,pathlib
marker=pathlib.Path(sys.argv[1]); first=not marker.exists(); marker.touch(); n=0
for line in sys.stdin:
 r=json.loads(line); n+=1
 if first and n==2:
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
    let ask = || client.rerank("synthetic", &["synthetic passage".into()]);
    assert_eq!(ask().unwrap(), vec![0.8]);
    assert!(ask().is_err());
    assert_eq!(ask().unwrap(), vec![0.8]);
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

/// Fake helper that counts how often it is started (one line per process in `starts`) and
/// either fails every model request (`fail`) or answers it (`ok`).
fn counting_helper(dir: &std::path::Path, behaviour: &str) -> (Vec<String>, PathBuf) {
    let starts = dir.join("starts");
    let code = r#"import json,sys
open(sys.argv[1],'a').write('x\n')
for line in sys.stdin:
 r=json.loads(line)
 if r['op']=='ping': print(json.dumps({'ok':True,'model':'fake'}),flush=True)
 elif sys.argv[2]=='fail': print(json.dumps({'ok':False,'error':'local_reranker_failed'}),flush=True)
 else: print(json.dumps({'ok':True,'scores':[.5]*len(r['documents'])}),flush=True)
"#;
    (
        vec![
            "-c".into(),
            code.into(),
            starts.to_string_lossy().into_owned(),
            behaviour.into(),
        ],
        starts,
    )
}

fn start_count(starts: &std::path::Path) -> usize {
    std::fs::read_to_string(starts).map_or(0, |s| s.lines().count())
}

#[test]
fn helper_that_fails_at_startup_is_not_respawned_for_the_rest_of_the_process() {
    let tmp = TempDir::new().unwrap();
    let (args, starts) = counting_helper(tmp.path(), "fail");
    let client = RerankSubprocessInterpreter::from_command("python3", args, "fake");
    for _ in 0..5 {
        assert!(
            client
                .rerank("synthetic", &["synthetic passage".into()])
                .is_err()
        );
    }
    assert_eq!(
        start_count(&starts),
        1,
        "one startup failure, then no respawns"
    );
}

#[test]
fn helper_that_cannot_be_launched_is_disabled_after_one_attempt() {
    // A program that never starts is a startup failure too: it stays failed even if it
    // appears later, until the process restarts.
    let tmp = TempDir::new().unwrap();
    let late = tmp.path().join("late-helper");
    let client = RerankSubprocessInterpreter::from_command(late.to_string_lossy(), vec![], "fake");
    assert!(
        client
            .rerank("synthetic", &["synthetic passage".into()])
            .is_err()
    );
    std::fs::write(
        &late,
        "#!/bin/sh\nread l\necho '{\"ok\":true,\"scores\":[0.5]}'\n",
    )
    .unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&late, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    assert!(
        client
            .rerank("synthetic", &["synthetic passage".into()])
            .is_err()
    );
}

#[test]
fn helper_that_works_once_keeps_respawning_after_later_failures() {
    let tmp = TempDir::new().unwrap();
    let starts = tmp.path().join("starts");
    let code = r#"import json,sys
open(sys.argv[1],'a').write('x\n'); n=0
for line in sys.stdin:
 r=json.loads(line); n+=1
 if n==2: sys.exit(1)
 print(json.dumps({'ok':True,'scores':[.5]*len(r['documents'])}),flush=True)
"#;
    let client = RerankSubprocessInterpreter::from_command(
        "python3",
        vec![
            "-c".into(),
            code.into(),
            starts.to_string_lossy().into_owned(),
        ],
        "fake",
    );
    let ask = || client.rerank("synthetic", &["synthetic passage".into()]);
    assert!(ask().is_ok());
    assert!(ask().is_err(), "crash after a successful start");
    assert!(ask().is_ok(), "respawned");
    assert!(
        ask().is_err(),
        "the replacement crashes on its second request too"
    );
    assert!(ask().is_ok(), "still respawning");
    assert_eq!(start_count(&starts), 3);
}

#[test]
fn unsupported_platforms_never_spawn_the_helper() {
    use everyindex::interpreter::helper_platform_supported;
    assert!(helper_platform_supported("macos", "aarch64"));
    for (os, arch) in [
        ("macos", "x86_64"),
        ("linux", "x86_64"),
        ("linux", "aarch64"),
        ("windows", "x86_64"),
    ] {
        assert!(!helper_platform_supported(os, arch), "{os}/{arch}");
        let tmp = TempDir::new().unwrap();
        let (args, starts) = counting_helper(tmp.path(), "ok");
        let client = RerankSubprocessInterpreter::from_command("python3", args, "fake")
            .with_platform(os, arch);
        for _ in 0..3 {
            assert!(
                client
                    .rerank("synthetic", &["synthetic passage".into()])
                    .is_err()
            );
        }
        assert_eq!(start_count(&starts), 0, "{os}/{arch} must not spawn");
    }
    let tmp = TempDir::new().unwrap();
    let (args, starts) = counting_helper(tmp.path(), "ok");
    let client = RerankSubprocessInterpreter::from_command("python3", args, "fake")
        .with_platform("macos", "aarch64");
    assert!(
        client
            .rerank("synthetic", &["synthetic passage".into()])
            .is_ok()
    );
    assert_eq!(start_count(&starts), 1);
}

#[test]
fn unavailable_model_skips_without_spawning_and_resumes_once_available() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let tmp = TempDir::new().unwrap();
    let (args, starts) = counting_helper(tmp.path(), "ok");
    let cached = Arc::new(AtomicBool::new(false));
    let probe = Arc::clone(&cached);
    let client = RerankSubprocessInterpreter::from_command("python3", args, "fake")
        .with_availability(move || probe.load(Ordering::SeqCst));
    for _ in 0..3 {
        assert!(
            client
                .rerank("synthetic", &["synthetic passage".into()])
                .is_err()
        );
    }
    assert_eq!(start_count(&starts), 0);
    cached.store(true, Ordering::SeqCst);
    assert_eq!(
        client
            .rerank("synthetic", &["synthetic passage".into()])
            .unwrap(),
        vec![0.5],
        "a missing model is not a sticky failure"
    );
}

fn fetch_script(dir: &std::path::Path, body: &str) -> PathBuf {
    let script = dir.join("rerank.py");
    std::fs::write(&script, body).unwrap();
    script
}

#[test]
fn unattended_fetch_has_a_deadline_and_reports_the_stderr_tail() {
    use everyindex::interpreter::fetch_rerank_model_with_timeout;
    use std::time::{Duration, Instant};
    let tmp = TempDir::new().unwrap();

    let hung = fetch_script(tmp.path(), "import time\ntime.sleep(60)\n");
    let started = Instant::now();
    let err = fetch_rerank_model_with_timeout(&hung, Duration::from_secs(2)).unwrap_err();
    assert!(
        started.elapsed() < Duration::from_secs(20),
        "deadline must cut a hung download"
    );
    assert!(err.to_string().contains("timed out"), "{err}");

    let failing = fetch_script(
        tmp.path(),
        "import sys\nfor i in range(50): print('progress line', i, file=sys.stderr)\nprint('network unreachable', file=sys.stderr)\nsys.exit(1)\n",
    );
    let err = fetch_rerank_model_with_timeout(&failing, Duration::from_secs(30))
        .unwrap_err()
        .to_string();
    assert!(err.contains("network unreachable"), "{err}");
    assert!(
        err.contains("progress line 49") && !err.contains("progress line 10 "),
        "tail only: {err}"
    );
    assert!(err.len() < 500, "{err}");

    let ok = fetch_script(tmp.path(), "pass\n");
    assert!(fetch_rerank_model_with_timeout(&ok, Duration::from_secs(30)).is_ok());
}

#[test]
fn visual_rerank_subprocess_roundtrip_uncached_skip_and_isolated_startup_failure() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let tmp = TempDir::new().unwrap();
    let starts = tmp.path().join("starts");
    let code = r#"import json, sys
open(sys.argv[1], 'a').write('x\n')
for line in sys.stdin:
    r = json.loads(line)
    op = r.get('op')
    if op == 'ping':
        out = {'ok': True, 'model': 'fake'}
    elif op == 'rerank':
        out = {'ok': True, 'scores': [0.8] * len(r['documents'])}
    elif op == 'rerank_images':
        if sys.argv[2] == 'fail_visual':
            out = {'ok': False, 'error': 'local_reranker_failed'}
        else:
            out = {'ok': True, 'scores': [0.9 if 'good' in p else 0.1 for p in r['image_paths']]}
    else:
        out = {'ok': False, 'error': 'unsupported'}
    print(json.dumps(out), flush=True)
"#;
    let cached = Arc::new(AtomicBool::new(false));
    let probe = Arc::clone(&cached);
    let client = RerankSubprocessInterpreter::from_command(
        "python3",
        vec![
            "-c".into(),
            code.into(),
            starts.to_string_lossy().into_owned(),
            "ok".into(),
        ],
        "fake",
    )
    .with_visual_availability(move || probe.load(Ordering::SeqCst));

    let paths = vec![PathBuf::from("a_bad.png"), PathBuf::from("b_good.png")];
    assert!(!client.supports_visual_rerank());
    assert_eq!(client.rerank_images("sunset", &paths).unwrap(), None);
    assert_eq!(
        start_count(&starts),
        0,
        "uncached visual reranker must not spawn"
    );

    cached.store(true, Ordering::SeqCst);
    assert!(client.supports_visual_rerank());
    assert_eq!(
        client.rerank_images("sunset", &paths).unwrap(),
        Some(vec![0.1, 0.9])
    );
    assert_eq!(start_count(&starts), 1);

    // Visual startup failure disables visual only; text reranking keeps working.
    let starts2 = tmp.path().join("starts2");
    let client2 = RerankSubprocessInterpreter::from_command(
        "python3",
        vec![
            "-c".into(),
            code.into(),
            starts2.to_string_lossy().into_owned(),
            "fail_visual".into(),
        ],
        "fake",
    );
    assert!(client2.rerank_images("sunset", &paths).is_err());
    assert!(!client2.supports_visual_rerank());
    assert_eq!(client2.rerank_images("sunset", &paths).unwrap(), None);
    assert_eq!(
        client2.rerank("sunset", &["document text".into()]).unwrap(),
        vec![0.8]
    );
}

#[test]
fn unified_helper_loads_one_multimodal_model_once_for_text_and_images() {
    let script = r#"
import io, json, runpy, sys, types, os
from unittest.mock import Mock
module = runpy.run_path(sys.argv[1])
loaded = []
def load(path):
    loaded.append(path)
    proc = Mock()
    proc.tokenizer.convert_tokens_to_ids.side_effect = lambda t: 1 if t == "yes" else 2
    proc.tokenizer.encode.return_value = [1, 2]
    return path, proc
mx = types.ModuleType("mlx.core")
mx.set_cache_limit = lambda _: None
sys.modules.update({"mlx": types.SimpleNamespace(core=mx), "mlx.core": mx,
                    "mlx_vlm": types.SimpleNamespace(load=load),
                    "huggingface_hub": types.SimpleNamespace(snapshot_download=None)})
os.environ.update(EIDX_RERANK_MODEL_PATH="unified_vl")
seen_texts = []
def score(self, query, docs):
    return [0.4] * len(docs)
def score_images(self, query, image_paths, texts=None):
    seen_texts.append(texts)
    return [0.8 if (texts and texts[i]) else 0.5 for i in range(len(image_paths))]
module["Reranker"].score = score
module["Reranker"].score_images = score_images
def requests():
    yield json.dumps(dict(op="rerank", query="test", documents=["a", "b"]))
    yield json.dumps(dict(op="rerank_images", query="test", image_paths=["p.png", "s.png"], texts=["", "ocr snippet"]))
    yield json.dumps(dict(op="rerank", query="test", documents=["c"]))
sys.argv = ["helper"]
sys.stdin = requests()
sys.stdout = output = io.StringIO()
module["main"]()
assert loaded == ["unified_vl"], loaded
assert seen_texts == [["", "ocr snippet"]], seen_texts
rows = [json.loads(line)["scores"] for line in output.getvalue().splitlines()]
assert rows == [[0.4, 0.4], [0.5, 0.8], [0.4]], rows
"#;
    assert!(
        Command::new("python3")
            .args(["-I", "-c", script])
            .arg(helper())
            .status()
            .unwrap()
            .success()
    );
}

#[test]
fn rerank_images_with_texts_roundtrips_joint_passages_and_uses_shared_startup_timeout() {
    let code = r#"
import json, sys, time
first = True
for line in sys.stdin:
    req = json.loads(line)
    op = req.get("op")
    if first:
        first = False
        time.sleep(0.30)
    if op == "rerank_images":
        texts = req.get("texts") or [""] * len(req["image_paths"])
        scores = [0.9 if t else 0.2 for t in texts]
        print(json.dumps({"ok": True, "scores": scores}), flush=True)
    elif op == "rerank":
        print(json.dumps({"ok": True, "scores": [0.4 for _ in req["documents"]]}), flush=True)
"#;
    let client = RerankSubprocessInterpreter::from_command(
        "python3",
        vec!["-c".into(), code.into()],
        "fake",
    )
    .with_timeout(std::time::Duration::from_millis(120))
    .with_startup_timeout(std::time::Duration::from_secs(2));

    let paths = vec![PathBuf::from("photo.jpg"), PathBuf::from("shot.png")];
    let texts = vec!["".to_string(), "invoice total 42".to_string()];
    // First call (visual) gets startup_timeout (2s > 0.30s) and marks the shared model loaded.
    assert_eq!(
        client
            .rerank_images_with_texts("invoice", &paths, &texts)
            .unwrap(),
        Some(vec![0.2, 0.9])
    );
    // Warm text call reuses the already-loaded model within 120ms.
    assert_eq!(
        client.rerank("invoice", &["doc".into()]).unwrap(),
        vec![0.4]
    );
}
