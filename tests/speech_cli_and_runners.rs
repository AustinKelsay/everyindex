use everyindex::interpreter::{
    CommandSpeechInterpreter, SpeechInterpreter, WhisperCliSpeechInterpreter,
};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Command;
use tempfile::TempDir;

fn eidx_bin() -> Command {
    // Semantic search is on by default; keep tests off the developer's local Ollama.
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_eidx"));
    cmd.env("EIDX_SEMANTIC", "0");
    cmd.env("EIDX_RERANK", "0");
    cmd
}

/// Generates a real 6s 3-tone MP4 with video + audio (0-2s 440Hz, 2-4s 880Hz, 4-6s 1320Hz).
fn generate_three_tone_video_mp4(dest: &Path) {
    let status = Command::new("ffmpeg")
        .args([
            "-y",
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "color=c=navy:s=160x120:r=8:d=6",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=16000:duration=2",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=880:sample_rate=16000:duration=2",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=1320:sample_rate=16000:duration=2",
            "-filter_complex",
            "[1:a][2:a][3:a]concat=n=3:v=0:a=1[a]",
            "-map",
            "0:v",
            "-map",
            "[a]",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
            "-movflags",
            "+faststart",
        ])
        .arg(dest)
        .status()
        .expect("ffmpeg must be installed");
    assert!(status.success());
}

/// Generates a real 6s 3-tone standalone WAV file (0-2s 440Hz, 2-4s 880Hz, 4-6s 1320Hz).
fn generate_three_tone_wav(dest: &Path) {
    let status = Command::new("ffmpeg")
        .args([
            "-y",
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=16000:duration=2",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=880:sample_rate=16000:duration=2",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=1320:sample_rate=16000:duration=2",
            "-filter_complex",
            "[0:a][1:a][2:a]concat=n=3:v=0:a=1[a]",
            "-map",
            "[a]",
            "-ac",
            "1",
            "-ar",
            "16000",
        ])
        .arg(dest)
        .status()
        .expect("ffmpeg must be installed");
    assert!(status.success());
}

/// Generates a silent 4s screen-recording MP4 with NO audio track.
fn generate_silent_mp4(dest: &Path) {
    let status = Command::new("ffmpeg")
        .args([
            "-y",
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "color=c=gray:s=160x120:r=8:d=4",
            "-an",
            "-pix_fmt",
            "yuv420p",
            "-movflags",
            "+faststart",
        ])
        .arg(dest)
        .status()
        .expect("ffmpeg must be installed");
    assert!(status.success());
}

/// Writes a local Python speech command stub that genuinely decodes 16kHz PCM WAV tone chunks
/// and prints timestamped JSON spans to stdout.
fn write_python_speech_stub(dir: &Path, format: &str) -> PathBuf {
    let script = dir.join(format!("fake_speech_{format}.py"));
    let body = r#"#!/usr/bin/env python3
import json
import struct
import sys
import wave

fmt = sys.argv[1]
wav_path = sys.argv[2]

with wave.open(wav_path, "rb") as w:
    sr = w.getframerate()
    n = w.getnframes()
    raw = w.readframes(n)

samples = struct.unpack(f"<{len(raw)//2}h", raw)
chunk_len = sr * 2
spans = []
for idx in range(0, len(samples), chunk_len):
    chunk = samples[idx : idx + chunk_len]
    if len(chunk) < sr // 2:
        continue
    crossings = sum(1 for a, b in zip(chunk, chunk[1:]) if a <= 0 and b > 0)
    freq = crossings * sr / len(chunk)
    seg_i = idx // chunk_len
    start_ms = seg_i * 2000 + 100
    end_ms = (seg_i + 1) * 2000 - 100
    if abs(freq - 440.0) < 100.0:
        text = "Quarterly architecture kickoff and roadmap"
    elif abs(freq - 880.0) < 120.0:
        text = "The canary deployment stalled on database migrations"
    elif abs(freq - 1320.0) < 150.0:
        text = "Rollback the shard router before Friday release"
    else:
        continue
    spans.append({"start_ms": start_ms, "end_ms": end_ms, "text": text})

if fmt == "spans":
    print(json.dumps({"spans": spans}))
elif fmt == "whisper":
    tx = [
        {"offsets": {"from": s["start_ms"], "to": s["end_ms"]}, "text": s["text"]}
        for s in spans
    ]
    print(json.dumps({"transcription": tx}))
else:
    sys.stderr.write(f"unsupported format: {fmt}\n")
    sys.exit(2)
"#;
    std::fs::write(&script, body).unwrap();
    script
}

/// Writes a fake local `whisper-cli` executable script verifying CLI flags and writing `<of>.json`.
fn write_fake_whisper_cli(dir: &Path) -> PathBuf {
    let script = dir.join("fake_whisper_cli.py");
    let body = r#"#!/usr/bin/env python3
import json
import sys

args = sys.argv[1:]
model = None
audio = None
out_prefix = None
has_oj = False
has_sns = False
max_context = None

i = 0
while i < len(args):
    a = args[i]
    if a == "-m":
        model = args[i + 1]
        i += 2
    elif a == "-f":
        audio = args[i + 1]
        i += 2
    elif a == "-of":
        out_prefix = args[i + 1]
        i += 2
    elif a == "-mc":
        max_context = args[i + 1]
        i += 2
    elif a == "-oj":
        has_oj = True
        i += 1
    elif a == "-sns":
        has_sns = True
        i += 1
    else:
        i += 1

if not (model and audio and out_prefix and has_oj and has_sns and max_context == "0"):
    sys.stderr.write(f"missing required whisper-cli flags: {args}\n")
    sys.exit(1)

payload = {
    "transcription": [
        {"offsets": {"from": 200, "to": 1800}, "text": " Local whisper transcript segment zero "},
        {"offsets": {"from": 2100, "to": 3900}, "text": "Second segment mentions quarterly invoice"},
        {"offsets": {"from": 4100, "to": 5000}, "text": "[BLANK_AUDIO]"},
    ]
}
with open(out_prefix + ".json", "w", encoding="utf-8") as f:
    json.dump(payload, f)
"#;
    std::fs::write(&script, body).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = std::fs::metadata(&script).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&script, perms).unwrap();
    }
    script
}

#[test]
fn command_speech_interpreter_supports_spans_and_whisper_json_and_errors_cleanly() {
    let tmp = TempDir::new().unwrap();
    let wav = tmp.path().join("tones.wav");
    generate_three_tone_wav(&wav);

    // 1. JSON {"spans": [...]} schema with appended input path.
    let spans_stub = write_python_speech_stub(tmp.path(), "spans");
    let cmd_spans = format!("python3 {} spans", spans_stub.display());
    let interp_spans = CommandSpeechInterpreter::from_command_line(&cmd_spans).unwrap();
    let spans = interp_spans.transcribe_audio(&wav).unwrap();
    assert_eq!(spans.len(), 3);
    assert!(spans[1].text.contains("canary deployment"));
    assert_eq!(spans[1].start_ms, 2_100);
    assert_eq!(spans[1].end_ms, 3_900);

    // 2. whisper.cpp {"transcription": [...]} schema with {input} placeholder substitution.
    let whisper_stub = write_python_speech_stub(tmp.path(), "whisper");
    let cmd_whisper = format!("python3 {} whisper {{input}}", whisper_stub.display());
    let interp_whisper = CommandSpeechInterpreter::from_command_line(&cmd_whisper).unwrap();
    let w_spans = interp_whisper.transcribe_audio(&wav).unwrap();
    assert_eq!(w_spans.len(), 3);
    assert!(w_spans[2].text.contains("shard router"));

    // 3. Non-zero exit surfaces cleanly as InterpreterError.
    let bad_cmd = format!("python3 {} invalid_fmt", spans_stub.display());
    let interp_bad = CommandSpeechInterpreter::from_command_line(&bad_cmd).unwrap();
    assert!(interp_bad.transcribe_audio(&wav).is_err());
}

#[test]
fn whisper_cli_speech_interpreter_invokes_binary_with_temp_output_and_parses_whisper_json() {
    let tmp = TempDir::new().unwrap();
    let wav = tmp.path().join("sample.wav");
    generate_three_tone_wav(&wav);

    let fake_model = tmp.path().join("ggml-base.en.bin");
    std::fs::write(&fake_model, b"fake-ggml-model").unwrap();
    let fake_bin = write_fake_whisper_cli(tmp.path());

    let interp = WhisperCliSpeechInterpreter::new(&fake_model).with_binary(&fake_bin);
    assert_eq!(interp.name(), "whisper_cli");
    assert_eq!(interp.version(), "ggml-base.en.bin@mc0-sns");

    let spans = interp.transcribe_audio(&wav).unwrap();
    assert_eq!(spans.len(), 3);
    assert_eq!(spans[0].start_ms, 200);
    assert_eq!(spans[0].end_ms, 1_800);
    assert_eq!(
        spans[0].text.trim(),
        "Local whisper transcript segment zero"
    );
    assert_eq!(spans[1].start_ms, 2_100);
    assert_eq!(spans[1].end_ms, 3_900);
    assert!(spans[1].text.contains("quarterly invoice"));

    // Ensure no sidecar .json file was written next to the source audio (ADR 0002).
    assert!(
        !tmp.path().join("sample.wav.json").exists() && !tmp.path().join("sample.json").exists(),
        "whisper-cli output must stay inside an auto-cleaned temp directory"
    );
}

#[test]
fn eidx_cli_end_to_end_speech_cmd_sync_backfill_search_and_peek_transcript_json_and_human() {
    let tmp = TempDir::new().unwrap();
    let catalog_path = tmp.path().join("catalog.sqlite");
    let media_dir = tmp.path().join("Meetings");
    std::fs::create_dir_all(&media_dir).unwrap();

    let video_path = media_dir.join("meeting.mp4");
    generate_three_tone_video_mp4(&video_path);

    let silent_path = media_dir.join("silent_capture.mp4");
    generate_silent_mp4(&silent_path);

    let audio_path = media_dir.join("briefing.wav");
    generate_three_tone_wav(&audio_path);

    let stub = write_python_speech_stub(tmp.path(), "spans");
    let speech_cmd = format!("python3 {} spans", stub.display());

    // 1. Register local folder source.
    let add = eidx_bin()
        .args([
            "--catalog",
            catalog_path.to_str().unwrap(),
            "source",
            "add",
            media_dir.to_str().unwrap(),
            "--name",
            "meetings",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        add.status.success(),
        "source add failed: {}",
        String::from_utf8_lossy(&add.stderr)
    );

    // 2. Plain sync without --speech-cmd succeeds cleanly and indexes all 3 items.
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
    assert_eq!(plain_reports[0]["indexed"], 3);
    assert!(plain_reports[0]["errors"].as_array().unwrap().is_empty());

    // 3. Re-sync WITH --speech-cmd backfills transcripts on video-with-audio + audio, skips silent video.
    let speech_sync = eidx_bin()
        .args([
            "--catalog",
            catalog_path.to_str().unwrap(),
            "--speech-cmd",
            &speech_cmd,
            "sync",
            "--segment-window-secs",
            "2",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        speech_sync.status.success(),
        "speech sync failed: {}",
        String::from_utf8_lossy(&speech_sync.stderr)
    );
    let speech_reports: Value = serde_json::from_slice(&speech_sync.stdout).unwrap();
    assert_eq!(speech_reports[0]["updated"], 2, "got: {speech_reports}");
    assert_eq!(speech_reports[0]["skipped"], 1, "got: {speech_reports}");
    assert!(speech_reports[0]["errors"].as_array().unwrap().is_empty());

    // 4. eidx search "canary deployment" --json matches spoken words in both video and audio Segments.
    let search = eidx_bin()
        .args([
            "--catalog",
            catalog_path.to_str().unwrap(),
            "search",
            "canary deployment",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        search.status.success(),
        "search failed: {}",
        String::from_utf8_lossy(&search.stderr)
    );
    let hits: Value = serde_json::from_slice(&search.stdout).unwrap();
    let arr = hits.as_array().unwrap();
    assert_eq!(
        arr.len(),
        2,
        "expected video + audio transcript hits: {hits}"
    );
    for hit in arr {
        assert_eq!(hit["interpretation_kind"], "transcript");
        assert_eq!(hit["segment_index"], 1);
        assert_eq!(hit["start_ms"], 2000);
        assert_eq!(hit["end_ms"], 4000);
        assert!(hit["locator"].as_str().unwrap().ends_with("#2000-4000"));
    }

    let video_hit = arr
        .iter()
        .find(|h| h["media_kind"] == "video")
        .expect("expected video match");
    let video_seg_locator = video_hit["locator"].as_str().unwrap().to_string();

    // 5. eidx peek <LOCATOR#2000-4000> --transcript --max-chars 25 --offset 0 --json
    let peek1 = eidx_bin()
        .args([
            "--catalog",
            catalog_path.to_str().unwrap(),
            "peek",
            &video_seg_locator,
            "--transcript",
            "--max-chars",
            "25",
            "--offset",
            "0",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        peek1.status.success(),
        "peek1 failed: {}",
        String::from_utf8_lossy(&peek1.stderr)
    );
    let p1: Value = serde_json::from_slice(&peek1.stdout).unwrap();
    assert_eq!(p1["segment"]["start_ms"], 2000);
    assert_eq!(p1["segment"]["end_ms"], 4000);
    assert_eq!(p1["transcript"]["start_ms"], 2000);
    assert_eq!(p1["transcript"]["end_ms"], 4000);
    assert_eq!(p1["transcript"]["offset"], 0);
    assert_eq!(p1["transcript"]["truncated"], true);
    let text1 = p1["transcript"]["text"].as_str().unwrap();
    assert_eq!(text1.chars().count(), 25);

    // 6. Page 2 of peek --transcript completes the bounded transcript window.
    let peek2 = eidx_bin()
        .args([
            "--catalog",
            catalog_path.to_str().unwrap(),
            "peek",
            &video_seg_locator,
            "--transcript",
            "--max-chars",
            "100",
            "--offset",
            "25",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(peek2.status.success());
    let p2: Value = serde_json::from_slice(&peek2.stdout).unwrap();
    assert_eq!(p2["transcript"]["offset"], 25);
    assert_eq!(p2["transcript"]["truncated"], false);
    let text2 = p2["transcript"]["text"].as_str().unwrap();
    assert_eq!(
        format!("{text1}{text2}"),
        "The canary deployment stalled on database migrations"
    );

    // 7. Human-readable eidx peek <AUDIO_RAW_LOCATOR> --transcript --max-chars 40 works cleanly.
    let audio_raw_locator = std::fs::canonicalize(&audio_path)
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let peek_human = eidx_bin()
        .args([
            "--catalog",
            catalog_path.to_str().unwrap(),
            "peek",
            &audio_raw_locator,
            "--transcript",
            "--max-chars",
            "40",
        ])
        .output()
        .unwrap();
    assert!(
        peek_human.status.success(),
        "human peek failed: {}",
        String::from_utf8_lossy(&peek_human.stderr)
    );
    let human_out = String::from_utf8_lossy(&peek_human.stdout);
    assert!(human_out.contains("transcript"), "got: {human_out}");
    assert!(
        human_out.contains("Quarterly architecture"),
        "got: {human_out}"
    );
}
