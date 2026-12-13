use everyindex::interpreter::{
    CLIPSTRAL_EMBEDDING_DIM, ClipstralSubprocessInterpreter, DEFAULT_CLIPSTRAL_MODEL,
    VisualEmbeddingInterpreter,
};
use serde_json::Value;
use std::path::Path;
use std::process::Command;
use tempfile::TempDir;

fn eidx_bin() -> Command {
    // Semantic search is on by default; keep tests off the developer's local Ollama.
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_eidx"));
    cmd.env("EIDX_SEMANTIC", "0");
    cmd.env("EIDX_RERANK", "0");
    cmd
}

fn helper_script_path() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("helpers/clipstral/clipstral_embed.py")
}

/// Writes a lightweight Python NDJSON protocol test double that speaks the exact same
/// JSON-lines stdin/stdout contract as `helpers/clipstral/clipstral_embed.py` without
/// downloading multi-GB MLX weights.
fn write_python_protocol_stub(dir: &Path) -> std::path::PathBuf {
    let script = dir.join("fake_clipstral_helper.py");
    std::fs::write(
        &script,
        r#"#!/usr/bin/env python3
import json
import subprocess
import sys

DIM = 1024

def avg_rgb(path: str):
    proc = subprocess.run(
        [
            "ffmpeg", "-v", "error", "-i", path,
            "-vf", "scale=1:1", "-frames:v", "1",
            "-f", "rawvideo", "-pix_fmt", "rgb24", "-",
        ],
        capture_output=True,
        check=True,
    )
    data = proc.stdout
    return (data[0] / 255.0, data[1] / 255.0, data[2] / 255.0)

def color_vec(rgb):
    vec = [0.0] * DIM
    r, g, b = rgb
    if r >= g and r >= b:
        vec[0] = 1.0
    elif g >= r and g >= b:
        vec[1] = 1.0
    else:
        vec[2] = 1.0
    return vec

for raw in sys.stdin:
    line = raw.strip()
    if not line:
        continue
    req = json.loads(line)
    op = req.get("op")
    if op == "ping":
        resp = {"ok": True, "model": "stub-clipstral-protocol", "dim": DIM}
    elif op == "embed_text":
        text = req.get("text", "").lower()
        vec = [0.0] * DIM
        if "red" in text or "crimson" in text:
            vec[0] = 1.0
        if "green" in text or "emerald" in text:
            vec[1] = 1.0
        if "blue" in text or "azure" in text:
            vec[2] = 1.0
        if vec[0] == 0.0 and vec[1] == 0.0 and vec[2] == 0.0:
            vec[3] = 1.0
        resp = {"ok": True, "embedding": vec}
    elif op == "embed_image":
        path = req["path"]
        if not path or "missing_image" in path:
            resp = {"ok": False, "error": f"image not found: {path}"}
        else:
            resp = {"ok": True, "embedding": color_vec(avg_rgb(path))}
    elif op == "embed_video_frames":
        frames = req.get("frames", [])
        if not frames:
            resp = {"ok": False, "error": "no frames provided"}
        else:
            rgbs = [avg_rgb(p) for p in frames]
            avg = (
                sum(c[0] for c in rgbs) / len(rgbs),
                sum(c[1] for c in rgbs) / len(rgbs),
                sum(c[2] for c in rgbs) / len(rgbs),
            )
            resp = {"ok": True, "embedding": color_vec(avg)}
    else:
        resp = {"ok": False, "error": f"unknown op: {op}"}
    sys.stdout.write(json.dumps(resp) + "\n")
    sys.stdout.flush()
"#,
    )
    .unwrap();
    script
}

fn generate_color_png(dest: &Path, color: &str) {
    let input = format!("color=c={color}:s=64x64:d=0.1");
    let status = Command::new("ffmpeg")
        .args([
            "-y",
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            &input,
            "-frames:v",
            "1",
        ])
        .arg(dest)
        .status()
        .unwrap();
    assert!(status.success());
}

fn generate_three_scene_mp4(dest: &Path) {
    let status = Command::new("ffmpeg")
        .args([
            "-y",
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "color=c=red:s=160x120:r=8:d=2",
            "-f",
            "lavfi",
            "-i",
            "color=c=blue:s=160x120:r=8:d=2",
            "-f",
            "lavfi",
            "-i",
            "color=c=green:s=160x120:r=8:d=2",
            "-filter_complex",
            "[0:v][1:v][2:v]concat=n=3:v=1:a=0[v]",
            "-map",
            "[v]",
            "-pix_fmt",
            "yuv420p",
            "-movflags",
            "+faststart",
        ])
        .arg(dest)
        .status()
        .unwrap();
    assert!(status.success());
}

#[test]
fn python_clipstral_helper_compiles_and_supports_help_and_self_check() {
    let script = helper_script_path();
    assert!(
        script.is_file(),
        "expected disposable Python helper at {}",
        script.display()
    );

    // 1. Python syntax compiles cleanly.
    let compile = Command::new("python3")
        .args(["-m", "py_compile"])
        .arg(&script)
        .output()
        .unwrap();
    assert!(
        compile.status.success(),
        "py_compile failed: {}",
        String::from_utf8_lossy(&compile.stderr)
    );

    // 2. --help succeeds and documents the default Clipstral MLX model and ops.
    let help = Command::new("python3")
        .arg(&script)
        .arg("--help")
        .output()
        .unwrap();
    assert!(
        help.status.success(),
        "--help failed: {}",
        String::from_utf8_lossy(&help.stderr)
    );
    let help_text = String::from_utf8_lossy(&help.stdout);
    assert!(help_text.contains(DEFAULT_CLIPSTRAL_MODEL));
    assert!(help_text.contains("embed_video_frames"));

    // 3. --self-check returns valid JSON reporting model & 1024 dim without downloading weights.
    let self_check = Command::new("python3")
        .arg(&script)
        .arg("--self-check")
        .output()
        .unwrap();
    assert!(
        self_check.status.success(),
        "--self-check failed: {}",
        String::from_utf8_lossy(&self_check.stderr)
    );
    let payload: Value = serde_json::from_slice(&self_check.stdout).unwrap();
    assert_eq!(payload["ok"], true);
    assert_eq!(payload["model"], DEFAULT_CLIPSTRAL_MODEL);
    assert_eq!(payload["dim"], CLIPSTRAL_EMBEDDING_DIM);
}

#[test]
fn clipstral_subprocess_interpreter_speaks_ndjson_protocol_for_text_image_and_video_frames() {
    let tmp = TempDir::new().unwrap();
    let stub = write_python_protocol_stub(tmp.path());
    let red_png = tmp.path().join("red.png");
    let blue_png = tmp.path().join("blue.png");
    generate_color_png(&red_png, "red");
    generate_color_png(&blue_png, "blue");

    let interp = ClipstralSubprocessInterpreter::from_command(
        "python3",
        vec![stub.to_string_lossy().into_owned()],
        "stub-clipstral-protocol",
    );

    assert_eq!(interp.ping().unwrap(), "stub-clipstral-protocol");

    let text_vec = interp.embed_text("crimson warning").unwrap();
    assert_eq!(text_vec.len(), CLIPSTRAL_EMBEDDING_DIM);
    assert!((text_vec[0] - 1.0).abs() < 1e-5);

    let img_vec = interp.embed_image(&red_png).unwrap();
    assert_eq!(img_vec.len(), CLIPSTRAL_EMBEDDING_DIM);
    assert!((img_vec[0] - 1.0).abs() < 1e-5);

    let vid_vec = interp
        .embed_video_frames(&[blue_png.clone(), blue_png])
        .unwrap();
    assert_eq!(vid_vec.len(), CLIPSTRAL_EMBEDDING_DIM);
    assert!((vid_vec[2] - 1.0).abs() < 1e-5);

    // Errors from helper surface cleanly as InterpreterError without crashing the worker.
    let err = interp.embed_image(Path::new("/tmp/missing_image.png"));
    assert!(err.is_err());

    // Subsequent calls continue working over the same subprocess boundary.
    let after_err = interp.embed_text("emerald").unwrap();
    assert!((after_err[1] - 1.0).abs() < 1e-5);
}

#[test]
fn eidx_cli_supports_visual_sync_text_and_image_search_and_video_segment_keyframe_peek() {
    let tmp = TempDir::new().unwrap();
    let catalog_path = tmp.path().join("catalog.sqlite");
    let folder = tmp.path().join("Studio");
    std::fs::create_dir_all(&folder).unwrap();

    let video_path = folder.join("recording.mp4");
    generate_three_scene_mp4(&video_path);

    let red_img = folder.join("alert_red.png");
    generate_color_png(&red_img, "red");

    let query_green = tmp.path().join("ref_green.png");
    generate_color_png(&query_green, "green");

    let stub = write_python_protocol_stub(tmp.path());
    let clipstral_cmd = format!("python3 {}", stub.display());

    // 1. Register local folder source.
    let add = eidx_bin()
        .args([
            "--catalog",
            catalog_path.to_str().unwrap(),
            "source",
            "add",
            folder.to_str().unwrap(),
            "--name",
            "studio",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        add.status.success(),
        "source add failed: {}",
        String::from_utf8_lossy(&add.stderr)
    );

    // 2. Sync WITHOUT Clipstral first: succeeds gracefully and slices video segments without downloading weights.
    let plain_sync = eidx_bin()
        .args([
            "--catalog",
            catalog_path.to_str().unwrap(),
            "sync",
            "--segment-window-secs",
            "2",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        plain_sync.status.success(),
        "plain sync failed: {}",
        String::from_utf8_lossy(&plain_sync.stderr)
    );
    let plain_reports: Value = serde_json::from_slice(&plain_sync.stdout).unwrap();
    assert_eq!(plain_reports[0]["indexed"], 2);

    // 3. Re-sync WITH --clipstral-cmd: backfills visual embeddings for image & 3 video segments!
    let visual_sync = eidx_bin()
        .args([
            "--catalog",
            catalog_path.to_str().unwrap(),
            "--clipstral-cmd",
            &clipstral_cmd,
            "sync",
            "--segment-window-secs",
            "2",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        visual_sync.status.success(),
        "visual sync failed: {}",
        String::from_utf8_lossy(&visual_sync.stderr)
    );
    let visual_reports: Value = serde_json::from_slice(&visual_sync.stdout).unwrap();
    assert_eq!(visual_reports[0]["updated"], 2);

    // 4. eidx search <QUERY> --json finds both red image and red video Segment (0-2000ms).
    let text_search = eidx_bin()
        .args([
            "--catalog",
            catalog_path.to_str().unwrap(),
            "--clipstral-cmd",
            &clipstral_cmd,
            "search",
            "crimson",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        text_search.status.success(),
        "text search failed: {}",
        String::from_utf8_lossy(&text_search.stderr)
    );
    let text_hits: Value = serde_json::from_slice(&text_search.stdout).unwrap();
    assert_eq!(text_hits.as_array().unwrap().len(), 2, "got: {text_hits}");

    // 5. eidx search --image <PATH> --json finds the green video Segment (4000-6000ms).
    let img_search = eidx_bin()
        .args([
            "--catalog",
            catalog_path.to_str().unwrap(),
            "--clipstral-cmd",
            &clipstral_cmd,
            "search",
            "--image",
            query_green.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        img_search.status.success(),
        "image search failed: {}",
        String::from_utf8_lossy(&img_search.stderr)
    );
    let img_hits: Value = serde_json::from_slice(&img_search.stdout).unwrap();
    let arr = img_hits.as_array().unwrap();
    assert_eq!(
        arr.len(),
        1,
        "expected 1 green segment match, got: {img_hits}"
    );
    let seg_locator = arr[0]["locator"].as_str().unwrap().to_string();
    let seg_id = arr[0]["segment_id"].as_i64().unwrap();
    assert!(seg_locator.ends_with("#4000-6000"));

    // 6. eidx peek <LOCATOR#start-end> --keyframe --json returns bounded keyframe & timestamp locator.
    let peek_loc = eidx_bin()
        .args([
            "--catalog",
            catalog_path.to_str().unwrap(),
            "peek",
            &seg_locator,
            "--keyframe",
            "--keyframe-max-dim",
            "128",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        peek_loc.status.success(),
        "peek by segment locator failed: {}",
        String::from_utf8_lossy(&peek_loc.stderr)
    );
    let peeked: Value = serde_json::from_slice(&peek_loc.stdout).unwrap();
    assert_eq!(peeked["segment"]["id"], seg_id);
    assert_eq!(peeked["segment"]["start_ms"], 4000);
    assert_eq!(peeked["segment"]["end_ms"], 6000);
    assert_eq!(peeked["keyframe"]["timestamp_ms"], 5000);
    assert_eq!(peeked["keyframe"]["mime_type"], "image/jpeg");
    assert!(peeked["keyframe"]["width"].as_u64().unwrap() <= 128);
    assert!(
        peeked["keyframe"]["data_base64"]
            .as_str()
            .unwrap()
            .starts_with("/9j/")
    );

    // 7. eidx peek <RAW_LOCATOR> --segment <ID> --keyframe (human output) works cleanly without raw binary.
    let raw_locator = std::fs::canonicalize(&video_path)
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let peek_human = eidx_bin()
        .args([
            "--catalog",
            catalog_path.to_str().unwrap(),
            "peek",
            &raw_locator,
            "--segment",
            &seg_id.to_string(),
            "--keyframe",
        ])
        .output()
        .unwrap();
    assert!(
        peek_human.status.success(),
        "human peek failed: {}",
        String::from_utf8_lossy(&peek_human.stderr)
    );
    let human_stdout = String::from_utf8_lossy(&peek_human.stdout);
    assert!(human_stdout.contains("#4000-6000"), "got: {human_stdout}");
    assert!(human_stdout.contains("image/jpeg"), "got: {human_stdout}");
}

/// Opt-in local Apple Silicon MLX integration test verifying real Clipstral embeddings
/// via `uv run --project helpers/clipstral helpers/clipstral/clipstral_embed.py`
/// (`notnotsamuel/mistral-multimodal-embed-1B-MLX`).
///
/// Run manually on Apple Silicon with network/cached HuggingFace weights:
///   cargo test --test clipstral_helper_and_cli real_apple_silicon_clipstral_mlx_embeddings -- --ignored --nocapture
#[test]
#[ignore = "Downloads/loads real Clipstral MLX weights (~1B params); run explicitly on Apple Silicon with --ignored"]
fn real_apple_silicon_clipstral_mlx_embeddings() {
    let tmp = TempDir::new().unwrap();
    let red_img = tmp.path().join("red_square.png");
    let blue_img = tmp.path().join("blue_square.png");
    generate_color_png(&red_img, "red");
    generate_color_png(&blue_img, "blue");

    let video_path = tmp.path().join("scenes.mp4");
    generate_three_scene_mp4(&video_path);

    let interp = ClipstralSubprocessInterpreter::for_uv_helper(
        helper_script_path(),
        DEFAULT_CLIPSTRAL_MODEL,
    );

    let text_red = interp.embed_text("a solid bright red square").unwrap();
    let img_red = interp.embed_image(&red_img).unwrap();
    let img_blue = interp.embed_image(&blue_img).unwrap();

    assert_eq!(text_red.len(), CLIPSTRAL_EMBEDDING_DIM);
    assert_eq!(img_red.len(), CLIPSTRAL_EMBEDDING_DIM);
    assert_eq!(img_blue.len(), CLIPSTRAL_EMBEDDING_DIM);

    let sim_red: f32 = text_red.iter().zip(&img_red).map(|(a, b)| a * b).sum();
    let sim_blue: f32 = text_red.iter().zip(&img_blue).map(|(a, b)| a * b).sum();
    assert!(
        sim_red > sim_blue,
        "expected Clipstral text 'red square' to score higher on red image ({sim_red}) than blue image ({sim_blue})"
    );
}

#[test]
fn custom_clipstral_cmd_does_not_inject_preset_and_preset_change_invalidates_sync_cache() {
    // 1. Version identity checks on ClipstralSubprocessInterpreter.
    let raw = ClipstralSubprocessInterpreter::from_command("python3", vec![], "my-model");
    assert_eq!(raw.version(), "my-model");
    let raw_8bit = ClipstralSubprocessInterpreter::from_command("python3", vec![], "my-model")
        .with_preset("8bit");
    assert_eq!(raw_8bit.version(), "my-model@8bit");
    let helper_default = ClipstralSubprocessInterpreter::for_uv_helper(
        helper_script_path(),
        DEFAULT_CLIPSTRAL_MODEL,
    );
    assert_eq!(
        helper_default.version(),
        format!(
            "{DEFAULT_CLIPSTRAL_MODEL}@{}",
            everyindex::interpreter::DEFAULT_CLIPSTRAL_PRESET
        )
    );
    let helper_8bit = ClipstralSubprocessInterpreter::for_uv_helper(
        helper_script_path(),
        DEFAULT_CLIPSTRAL_MODEL,
    )
    .with_preset("8bit");
    assert_eq!(
        helper_8bit.version(),
        format!("{DEFAULT_CLIPSTRAL_MODEL}@8bit")
    );

    // 2. Strict custom --clipstral-cmd stub that FAILS if unexpected `--preset` is injected.
    let tmp = TempDir::new().unwrap();
    let catalog_path = tmp.path().join("catalog.sqlite");
    let folder = tmp.path().join("Pics");
    std::fs::create_dir_all(&folder).unwrap();
    generate_color_png(&folder.join("red.png"), "red");

    let strict_stub = tmp.path().join("strict_no_preset_stub.py");
    std::fs::write(
        &strict_stub,
        r#"#!/usr/bin/env python3
import json, sys
if "--preset" in sys.argv[1:]:
    sys.stderr.write(f"unexpected --preset in argv: {sys.argv}\n")
    sys.exit(2)
for raw in sys.stdin:
    line = raw.strip()
    if not line:
        continue
    req = json.loads(line)
    vec = [1.0] + [0.0] * 1023
    sys.stdout.write(json.dumps({"ok": True, "embedding": vec}) + "\n")
    sys.stdout.flush()
"#,
    )
    .unwrap();

    let add = eidx_bin()
        .args([
            "--catalog",
            catalog_path.to_str().unwrap(),
            "source",
            "add",
            folder.to_str().unwrap(),
            "--name",
            "pics",
        ])
        .output()
        .unwrap();
    assert!(add.status.success());

    let strict_cmd = format!("python3 {}", strict_stub.display());
    let sync_no_preset = eidx_bin()
        .args([
            "--catalog",
            catalog_path.to_str().unwrap(),
            "--clipstral-cmd",
            &strict_cmd,
            "sync",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        sync_no_preset.status.success(),
        "custom --clipstral-cmd without --clipstral-preset must NOT receive --preset 4bit; stderr={}",
        String::from_utf8_lossy(&sync_no_preset.stderr)
    );

    // 3. Switching --clipstral-preset 4bit -> 8bit triggers incremental re-embedding (updated = 1)!
    let preset_stub = write_python_protocol_stub(tmp.path());
    let preset_cmd = format!("python3 {}", preset_stub.display());

    let sync_4bit = eidx_bin()
        .args([
            "--catalog",
            catalog_path.to_str().unwrap(),
            "--clipstral-cmd",
            &preset_cmd,
            "--clipstral-preset",
            "4bit",
            "sync",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(sync_4bit.status.success());
    let rep_4bit: Value = serde_json::from_slice(&sync_4bit.stdout).unwrap();
    assert_eq!(rep_4bit[0]["updated"], 1, "switching to 4bit must re-embed");

    // Re-running same preset 4bit skips cleanly.
    let sync_4bit_again = eidx_bin()
        .args([
            "--catalog",
            catalog_path.to_str().unwrap(),
            "--clipstral-cmd",
            &preset_cmd,
            "--clipstral-preset",
            "4bit",
            "sync",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(sync_4bit_again.status.success());
    let rep_4bit_again: Value = serde_json::from_slice(&sync_4bit_again.stdout).unwrap();
    assert_eq!(rep_4bit_again[0]["updated"], 0);
    assert_eq!(rep_4bit_again[0]["skipped"], 1);

    // Switching 4bit -> 8bit re-embeds automatically!
    let sync_8bit = eidx_bin()
        .args([
            "--catalog",
            catalog_path.to_str().unwrap(),
            "--clipstral-cmd",
            &preset_cmd,
            "--clipstral-preset",
            "8bit",
            "sync",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(sync_8bit.status.success());
    let rep_8bit: Value = serde_json::from_slice(&sync_8bit.stdout).unwrap();
    assert_eq!(
        rep_8bit[0]["updated"], 1,
        "switching 4bit -> 8bit must invalidate cached visual version and re-embed"
    );
}

#[cfg(target_os = "macos")]
#[test]
fn clipstral_helper_transcodes_heic_images_to_bounded_jpeg() {
    let tmp = TempDir::new().unwrap();
    let src_png = tmp.path().join("sample.png");
    let src_heic = tmp.path().join("IMG_TEST.HEIC");
    let out_dir = tmp.path().join("out");
    std::fs::create_dir_all(&out_dir).unwrap();
    generate_color_png(&src_png, "blue");

    let sips = Command::new("sips")
        .args(["-s", "format", "heic"])
        .arg(&src_png)
        .args(["--out"])
        .arg(&src_heic)
        .output()
        .expect("sips must be available on macOS");
    assert!(
        sips.status.success() && src_heic.is_file(),
        "failed creating test HEIC via sips: {}",
        String::from_utf8_lossy(&sips.stderr)
    );

    let script = format!(
        "import importlib.util, pathlib; \
         spec = importlib.util.spec_from_file_location('ce', r'{}'); \
         mod = importlib.util.module_from_spec(spec); spec.loader.exec_module(mod); \
         eng = mod.ClipstralMlxEngine('dummy-model'); \
         out = eng._transcode_image_for_pil(pathlib.Path(r'{}'), pathlib.Path(r'{}')); \
         data = out.read_bytes(); \
         assert data.startswith(b'\\xff\\xd8\\xff'), 'expected JPEG header'; \
         print(out)",
        helper_script_path().display(),
        src_heic.display(),
        out_dir.display()
    );
    let py = Command::new("python3")
        .args(["-c", &script])
        .output()
        .expect("python3 must run");
    assert!(
        py.status.success(),
        "HEIC transcode helper failed: stdout={} stderr={}",
        String::from_utf8_lossy(&py.stdout),
        String::from_utf8_lossy(&py.stderr)
    );
}

#[test]
fn search_is_cache_only_for_text_and_reference_images_but_sync_can_fetch() {
    let stub = r#"
import json, os, sys
for line in sys.stdin:
    req = json.loads(line)
    offline = all(os.environ.get(k) == "1" for k in
                  ("EIDX_CLIPSTRAL_CACHE_ONLY", "UV_OFFLINE", "HF_HUB_OFFLINE"))
    axis = [1., 0.] if offline else [0., 1.]
    print(json.dumps({"ok": True, "embedding": axis + [0.] * 1022}), flush=True)
"#;
    let adapter = ClipstralSubprocessInterpreter::from_command(
        "python3",
        vec!["-c".into(), stub.into()],
        "synthetic",
    );
    let image = Path::new("test.png");
    assert_eq!(adapter.embed_image(image).unwrap()[1], 1.);
    assert_eq!(adapter.embed_text("test").unwrap()[0], 1.);
    assert_eq!(adapter.embed_query_image(image).unwrap()[0], 1.);
    assert_eq!(adapter.embed_image(image).unwrap()[1], 1.);
}

#[test]
fn cache_miss_never_retries_online_in_search_helper() {
    let script = r#"
import runpy, sys, types
engine = runpy.run_path(sys.argv[1])["ClipstralMlxEngine"]
calls = []
def download(model, **kwargs):
    calls.append(kwargs.get("local_files_only", False))
    if calls[-1]:
        raise FileNotFoundError()
    return "."
sys.modules["huggingface_hub"] = types.SimpleNamespace(snapshot_download=download)
try:
    engine("synthetic/model", cache_only=True)._resolve_snapshot_dir()
except FileNotFoundError:
    pass
else:
    raise AssertionError("miss must fail locally")
assert calls == [True]
engine("synthetic/model")._resolve_snapshot_dir()
assert calls == [True, True, False]
"#;
    assert!(
        Command::new("python3")
            .args(["-I", "-c", script])
            .arg(helper_script_path())
            .status()
            .unwrap()
            .success()
    );
}
