//! End-to-end tests for cross-platform loopback HTTP speech-to-text (`--speech-url`, ADR 0032).
//! Synthetic loopback servers only; no Whisper model downloads required.
mod common;

use common::{MockHttpResponse, spawn_mock_http_server};
use everyindex::interpreter::{
    HttpSpeechInterpreter, MAX_SPEECH_AUDIO_BYTES, SpeechInterpreter, TranscriptSpan,
};
use rusqlite::Connection;
use serde_json::{Value, json};
use std::fs;
use std::path::Path;
use std::process::{Command, Output};

/// Builds a valid 1-second silent 16 kHz mono 16-bit PCM WAV for real CLI Sync + ffprobe/ffmpeg tests.
fn valid_wav_1s() -> Vec<u8> {
    const SAMPLE_RATE: u32 = 16_000;
    const NUM_SAMPLES: u32 = 16_000; // 1.0 s
    let data_bytes: u32 = NUM_SAMPLES * 2;
    let byte_rate: u32 = SAMPLE_RATE * 2;
    let riff_size: u32 = 36 + data_bytes;
    let mut wav = Vec::with_capacity(44 + data_bytes as usize);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&riff_size.to_le_bytes());
    wav.extend_from_slice(b"WAVE");
    wav.extend_from_slice(b"fmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&SAMPLE_RATE.to_le_bytes());
    wav.extend_from_slice(&byte_rate.to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_bytes.to_le_bytes());
    wav.resize(44 + data_bytes as usize, 0u8);
    wav
}

fn eidx_isolated(home: &Path) -> Command {
    let mut cmd = Command::new(common::eidx_bin_path());
    cmd.env_clear()
        .env("HOME", home)
        .env("PATH", home)
        .env("EIDX_OLLAMA_URL", "http://127.0.0.1:1")
        .arg("--catalog")
        .arg(home.join("catalog.sqlite"));
    cmd
}

fn eidx_with_host_path(home: &Path) -> Command {
    let mut cmd = Command::new(common::eidx_bin_path());
    cmd.env_clear()
        .env("HOME", home)
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("EIDX_OLLAMA_URL", "http://127.0.0.1:1")
        .arg("--catalog")
        .arg(home.join("catalog.sqlite"));
    cmd
}

fn success(cmd: &mut Command) -> Output {
    let out = cmd.output().unwrap();
    assert!(
        out.status.success(),
        "{:?} failed:\nstdout: {}\nstderr: {}",
        cmd,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    out
}

#[test]
fn http_speech_multipart_routes_response_formats_and_error_validation() {
    let tmp = tempfile::tempdir().unwrap();
    let wav_path = tmp.path().join("secret_recording_name.wav");
    fs::write(&wav_path, valid_wav_1s()).unwrap();

    let server = spawn_mock_http_server(|req| {
        assert_eq!(req.method, "POST");
        assert!(
            !req.body.contains("secret_recording_name"),
            "host filename leaked into multipart body"
        );
        assert!(req.body.contains("filename=\"audio.wav\""));
        assert!(req.body.contains("Content-Type: audio/wav"));
        assert!(req.body.contains("RIFF") && req.body.contains("WAVE"));
        assert!(
            req.body
                .contains("name=\"response_format\"\r\n\r\nverbose_json")
        );
        match req.path.as_str() {
            "/v1/audio/transcriptions" => {
                assert!(req.body.contains("name=\"model\"\r\n\r\nwhisper-1"));
                MockHttpResponse::ok_json(&json!({
                    "text": "Quarterly budget review",
                    "segments": [
                        {"start": 0.5, "end": 2.25, "text": "Quarterly budget"},
                        {"start": 2.5, "end": 4.0, "text": "review"},
                    ]
                }))
            }
            "/inference" => {
                assert!(!req.body.contains("name=\"model\""));
                MockHttpResponse::ok_json(&json!({
                    "transcription": [
                        {"offsets": {"from": 100, "to": 1400}, "text": "Whisper server response"}
                    ]
                }))
            }
            "/simple" => MockHttpResponse::ok_json(&json!({
                "text": "Simple text only transcript"
            })),
            "/bad-ts" => MockHttpResponse::ok_json(&json!({
                "segments": [{"start": -5.0, "end": 1.0, "text": "bad"}]
            })),
            "/fail" => MockHttpResponse::status(500, "boom"),
            other => panic!("unexpected path: {other}"),
        }
    })
    .expect_requests(5);

    let default_client = HttpSpeechInterpreter::new(server.url(), Some("whisper-1")).unwrap();
    assert_eq!(default_client.name(), "http_speech");
    assert_eq!(default_client.version(), "v1:whisper-1");
    let spans = default_client.transcribe_audio(&wav_path).unwrap();
    assert_eq!(
        spans,
        vec![
            TranscriptSpan {
                start_ms: 500,
                end_ms: 2250,
                text: "Quarterly budget".into()
            },
            TranscriptSpan {
                start_ms: 2500,
                end_ms: 4000,
                text: "review".into()
            },
        ]
    );

    let whisper_srv =
        HttpSpeechInterpreter::new(&format!("{}/inference", server.url()), None).unwrap();
    assert_eq!(whisper_srv.version(), "v1:default");
    let w_spans = whisper_srv.transcribe_audio(&wav_path).unwrap();
    assert_eq!(w_spans[0].text, "Whisper server response");

    let simple_srv = HttpSpeechInterpreter::new(&format!("{}/simple", server.url()), None).unwrap();
    let s_spans = simple_srv.transcribe_audio(&wav_path).unwrap();
    assert_eq!(s_spans[0].text, "Simple text only transcript");

    let bad_ts = HttpSpeechInterpreter::new(&format!("{}/bad-ts", server.url()), None).unwrap();
    assert!(bad_ts.transcribe_audio(&wav_path).is_err());

    let fail_srv = HttpSpeechInterpreter::new(&format!("{}/fail", server.url()), None).unwrap();
    assert!(fail_srv.transcribe_audio(&wav_path).is_err());

    server.join().unwrap();

    // Redirects never followed, oversized responses rejected, empty/directory/oversized/FIFO files rejected.
    let target = spawn_mock_http_server(|_| panic!("followed redirect")).expect_requests(0);
    let location = target.url().to_owned();
    let redirect = spawn_mock_http_server(move |_| MockHttpResponse {
        location: Some(location.clone()),
        ..MockHttpResponse::status(307, "private")
    })
    .expect_requests(1);
    let redir_client = HttpSpeechInterpreter::new(redirect.url(), None).unwrap();
    assert!(redir_client.transcribe_audio(&wav_path).is_err());
    redirect.join().unwrap();
    target.join().unwrap();

    // Oversized response (> 8 MiB) rejected without leaking body.
    let huge_server = spawn_mock_http_server(|_| {
        let mut body = String::with_capacity(9 * 1024 * 1024);
        body.push_str(r#"{"text":""#);
        for _ in 0..(8 * 1024 * 1024 + 4096) {
            body.push('a');
        }
        body.push_str(r#""}"#);
        MockHttpResponse::status(200, body)
    })
    .expect_requests(1);
    let huge_client = HttpSpeechInterpreter::new(huge_server.url(), None).unwrap();
    assert!(huge_client.transcribe_audio(&wav_path).is_err());
    huge_server.join().unwrap();

    let empty_wav = tmp.path().join("empty.wav");
    fs::write(&empty_wav, b"").unwrap();
    assert!(default_client.transcribe_audio(&empty_wav).is_err());
    assert!(default_client.transcribe_audio(tmp.path()).is_err());

    // Oversized WAV (> 64 MiB) rejected before making any HTTP call.
    let quiet_cap =
        spawn_mock_http_server(|_| panic!("oversized WAV must not send HTTP")).expect_requests(0);
    let oversized_wav = tmp.path().join("oversized.wav");
    let f = fs::File::create(&oversized_wav).unwrap();
    f.set_len(MAX_SPEECH_AUDIO_BYTES as u64 + 1).unwrap();
    drop(f);
    let cap_client = HttpSpeechInterpreter::new(quiet_cap.url(), None).unwrap();
    assert!(cap_client.transcribe_audio(&oversized_wav).is_err());

    // Unix FIFO rejected immediately via O_NONBLOCK without hanging.
    #[cfg(unix)]
    {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;
        let fifo_path = tmp.path().join("audio.fifo");
        let c_path = CString::new(fifo_path.as_os_str().as_bytes()).unwrap();
        let rc = unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) };
        assert_eq!(rc, 0, "mkfifo failed");
        assert!(cap_client.transcribe_audio(&fifo_path).is_err());
    }
    quiet_cap.join().unwrap();
}

#[test]
fn cli_http_speech_sync_search_backfill_and_precedence() {
    let tmp = tempfile::tempdir().unwrap();
    let audio_dir = tmp.path().join("recordings");
    fs::create_dir(&audio_dir).unwrap();
    fs::write(audio_dir.join("standup.wav"), valid_wav_1s()).unwrap();

    // Start with a local `--speech-cmd` run so we also verify clean switch -> `http_speech` backfill.
    let speech_script = tmp.path().join("fake-speech-cmd.sh");
    fs::write(
        &speech_script,
        "#!/bin/sh\nprintf '[{\"start_ms\":0,\"end_ms\":800,\"text\":\"Legacy command transcript\"}]'\n",
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&speech_script, fs::Permissions::from_mode(0o755)).unwrap();
    }

    success(
        eidx_with_host_path(tmp.path())
            .args(["source", "add", "--name", "recordings"])
            .arg(&audio_dir),
    );

    success(
        eidx_with_host_path(tmp.path())
            .env("EIDX_SPEECH_CMD", &speech_script)
            .args(["--no-semantic", "--no-rerank", "sync"]),
    );
    let legacy_search = success(eidx_isolated(tmp.path()).args([
        "--no-semantic",
        "--no-rerank",
        "--json",
        "search",
        "Legacy command transcript",
    ]));
    assert_eq!(
        serde_json::from_slice::<Value>(&legacy_search.stdout)
            .unwrap()
            .as_array()
            .unwrap()
            .len(),
        1
    );

    let server = spawn_mock_http_server(|req| {
        assert_eq!(req.path, "/v1/audio/transcriptions");
        if req.body.contains("name=\"model\"\r\n\r\nstt-broken") {
            return MockHttpResponse::status(500, "SECRET_STT_500_LEAK");
        }
        if req.body.contains("name=\"model\"\r\n\r\nstt-v2") {
            MockHttpResponse::ok_json(&json!({
                "segments": [
                    {"start": 0.0, "end": 0.45, "text": "Updated stt-v2 launch readiness"},
                    {"start": 0.5, "end": 0.95, "text": "multi-segment transcript check"}
                ]
            }))
        } else {
            MockHttpResponse::ok_json(&json!({
                "segments": [{"start": 0.0, "end": 0.9, "text": "Initial stt-v1 solar inverter walkthrough"}]
            }))
        }
    })
    .expect_requests(3);

    // 1. Switching from `--speech-cmd` to EIDX_SPEECH_URL + EIDX_SPEECH_MODEL=stt-v1 overrides
    //    EIDX_SPEECH_CMD, ignores HTTP_PROXY, and backfills cleanly.
    success(
        eidx_with_host_path(tmp.path())
            .env("EIDX_SPEECH_URL", server.url())
            .env("EIDX_SPEECH_MODEL", "stt-v1")
            .env("EIDX_SPEECH_CMD", "nonexistent-speech-cmd")
            .env("HTTP_PROXY", "http://192.0.2.1:1")
            .env("http_proxy", "http://192.0.2.1:1")
            .args(["--no-semantic", "--no-rerank", "sync"]),
    );

    let search_v1 = success(eidx_isolated(tmp.path()).args([
        "--no-semantic",
        "--no-rerank",
        "--json",
        "search",
        "solar inverter walkthrough",
    ]));
    let hits_v1: Value = serde_json::from_slice(&search_v1.stdout).unwrap();
    let arr = hits_v1.as_array().unwrap();
    assert_eq!(arr.len(), 1, "{hits_v1}");
    assert_eq!(arr[0]["relative_path"], "standup.wav");
    assert_eq!(arr[0]["interpretation_kind"], "transcript");

    // 2. Idle Sync with same model sends 0 HTTP requests.
    success(
        eidx_with_host_path(tmp.path())
            .env("EIDX_SPEECH_URL", server.url())
            .env("EIDX_SPEECH_MODEL", "stt-v1")
            .args(["--no-semantic", "--no-rerank", "sync"]),
    );

    // 3. Switching --speech-model to stt-v2 triggers clean speech backfill with multiple spans.
    success(eidx_with_host_path(tmp.path()).args([
        "--speech-url",
        server.url(),
        "--speech-model",
        "stt-v2",
        "--no-semantic",
        "--no-rerank",
        "sync",
    ]));

    let search_v2 = success(eidx_isolated(tmp.path()).args([
        "--no-semantic",
        "--no-rerank",
        "--json",
        "search",
        "multi-segment transcript check",
    ]));
    let hits_v2: Value = serde_json::from_slice(&search_v2.stdout).unwrap();
    let hits_v2_arr = hits_v2.as_array().unwrap();
    assert_eq!(hits_v2_arr.len(), 1, "{hits_v2}");
    let locator = hits_v2_arr[0]["locator"].as_str().unwrap();

    // Verify `peek --transcript` exposes the multi-segment transcript text.
    let peek_out = success(eidx_isolated(tmp.path()).args([
        "--no-semantic",
        "--no-rerank",
        "--json",
        "peek",
        "--transcript",
        "--",
        locator,
    ]));
    let peek_json: Value = serde_json::from_slice(&peek_out.stdout).unwrap();
    let peek_str = peek_json.to_string();
    assert!(
        peek_str.contains("Updated stt-v2 launch readiness"),
        "{peek_json}"
    );
    assert!(
        peek_str.contains("multi-segment transcript check"),
        "{peek_json}"
    );

    // 4. A failing replacement Sync (HTTP 500 on `stt-broken`) records a per-item error without
    //    leaking the server's secret body or URL and preserves the prior `stt-v2` transcript.
    let fail_sync = eidx_with_host_path(tmp.path())
        .args([
            "--speech-url",
            server.url(),
            "--speech-model",
            "stt-broken",
            "--no-semantic",
            "--no-rerank",
            "sync",
        ])
        .output()
        .unwrap();
    let fail_out = format!(
        "{}\n{}",
        String::from_utf8_lossy(&fail_sync.stdout),
        String::from_utf8_lossy(&fail_sync.stderr)
    );
    assert!(!fail_out.contains("SECRET_STT_500_LEAK"), "{fail_out}");
    assert!(!fail_out.contains(server.url()), "{fail_out}");
    server.join().unwrap();

    // Prior stt-v2 transcript and interpreter_runs remain intact.
    let preserved = success(eidx_isolated(tmp.path()).args([
        "--no-semantic",
        "--no-rerank",
        "--json",
        "search",
        "launch readiness",
    ]));
    assert_eq!(
        serde_json::from_slice::<Value>(&preserved.stdout)
            .unwrap()
            .as_array()
            .unwrap()
            .len(),
        1
    );

    let conn = Connection::open(tmp.path().join("catalog.sqlite")).unwrap();
    let (name, ver): (String, String) = conn
        .query_row(
            "SELECT interpreter_name, interpreter_version FROM interpreter_runs WHERE stage = 'speech'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(name, "http_speech");
    assert_eq!(ver, "v1:stt-v2");
}

#[test]
fn cli_speech_url_validation_doctor_redaction_config_generation_and_setup_dry_run() {
    let tmp = tempfile::tempdir().unwrap();

    // 1. Non-loopback URL, whitespace URL, and control-char model rejected BEFORE Catalog,
    //    without echoing the rejected URL or model in stderr.
    for args in [
        vec![
            "--speech-url",
            "http://192.0.2.3:8083/secret-path",
            "status",
        ],
        vec!["--speech-url", "   ", "status"],
        vec![
            "--speech-url",
            "http://127.0.0.1:8083",
            "--speech-model",
            "bad\nmodel-secret",
            "status",
        ],
    ] {
        let bad = eidx_isolated(tmp.path()).args(&args).output().unwrap();
        assert!(!bad.status.success(), "expected failure for {args:?}");
        let err = String::from_utf8_lossy(&bad.stderr);
        assert!(!err.contains("192.0.2.3"), "leaked URL: {err}");
        assert!(!err.contains("secret-path"), "leaked URL path: {err}");
        assert!(!err.contains("model-secret"), "leaked model: {err}");
    }
    assert!(!tmp.path().join("catalog.sqlite").exists());

    // Doctor must ALSO warn on trailing/leading control chars in EIDX_SPEECH_MODEL (both
    // with and without EIDX_SPEECH_URL), matching upfront CLI validation.
    let doc_bad_model_only = success(
        eidx_isolated(tmp.path())
            .env("EIDX_SPEECH_MODEL", "whisper-1\n")
            .args(["--no-semantic", "--no-rerank", "--json", "doctor"]),
    );
    let bad_m_text = String::from_utf8(doc_bad_model_only.stdout).unwrap();
    assert!(!bad_m_text.contains("whisper-1"), "{bad_m_text}");
    let bad_m_json: Value = serde_json::from_str(&bad_m_text).unwrap();
    let bad_m_check = bad_m_json["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == "speech_transcription")
        .unwrap();
    assert_eq!(bad_m_check["status"], "warn", "{bad_m_check}");

    // Empty EIDX_SPEECH_URL="" acts as unset.
    let empty_doc = success(
        eidx_isolated(tmp.path())
            .env("EIDX_SPEECH_URL", "")
            .env("EIDX_SPEECH_MODEL", "")
            .args(["--no-semantic", "--no-rerank", "--json", "doctor"]),
    );
    let empty_json: Value = serde_json::from_slice(&empty_doc.stdout).unwrap();
    let stt_off = empty_json["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == "speech_transcription")
        .unwrap();
    assert_eq!(stt_off["status"], "ok");
    assert!(stt_off["detail"].as_str().unwrap().contains("off"));

    // 2. Doctor probes --speech-url with synthetic 1,000 ms silent WAV, marks whisper_cli unused,
    //    and redacts URL and model ID completely.
    let server = spawn_mock_http_server(|req| {
        assert_eq!(req.path, "/v1/audio/transcriptions");
        assert!(req.body.contains("RIFF") && req.body.contains("WAVE"));
        assert!(req.body.contains("name=\"model\"\r\n\r\nsecret-stt-tag"));
        MockHttpResponse::ok_json(&json!({"text": ""}))
    })
    .expect_requests(1);

    let doc_ok = success(eidx_isolated(tmp.path()).args([
        "--speech-url",
        server.url(),
        "--speech-model",
        "secret-stt-tag",
        "--no-semantic",
        "--no-rerank",
        "--json",
        "doctor",
    ]));
    let doc_text = String::from_utf8(doc_ok.stdout).unwrap();
    assert!(!doc_text.contains(server.url()), "{doc_text}");
    assert!(!doc_text.contains("secret-stt-tag"), "{doc_text}");
    let doc_json: Value = serde_json::from_str(&doc_text).unwrap();
    let checks = doc_json["checks"].as_array().unwrap();
    let whisper_cli = checks.iter().find(|c| c["name"] == "whisper_cli").unwrap();
    assert_eq!(whisper_cli["status"], "ok", "{whisper_cli}");
    let stt = checks
        .iter()
        .find(|c| c["name"] == "speech_transcription")
        .unwrap();
    assert_eq!(stt["status"], "ok", "{stt}");
    assert_eq!(stt["detail"], "local HTTP speech transcription ready");

    // Trailing newline in --speech-model with live --speech-url must warn without hitting server.
    let doc_nl = success(eidx_isolated(tmp.path()).args([
        "--speech-url",
        server.url(),
        "--speech-model",
        "secret-stt-tag\n",
        "--no-semantic",
        "--no-rerank",
        "--json",
        "doctor",
    ]));
    let nl_json: Value = serde_json::from_slice(&doc_nl.stdout).unwrap();
    let nl_check = nl_json["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == "speech_transcription")
        .unwrap();
    assert_eq!(nl_check["status"], "warn", "{nl_check}");
    server.join().unwrap();

    // 3. Doctor warns on bad/unreachable --speech-url without echoing URL or model.
    let doc_warn = success(eidx_isolated(tmp.path()).args([
        "--speech-url",
        "http://192.0.2.99:9999/secret",
        "--speech-model",
        "secret-stt-tag",
        "--no-semantic",
        "--no-rerank",
        "--json",
        "doctor",
    ]));
    let warn_text = String::from_utf8(doc_warn.stdout).unwrap();
    assert!(!warn_text.contains("192.0.2.99"), "{warn_text}");
    assert!(!warn_text.contains("secret-stt-tag"), "{warn_text}");
    let warn_json: Value = serde_json::from_str(&warn_text).unwrap();
    let stt_warn = warn_json["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == "speech_transcription")
        .unwrap();
    assert_eq!(stt_warn["status"], "warn", "{stt_warn}");

    // 4. systemd print and launchd print forward --speech-url/--speech-model and suppress
    //    --speech-cmd / --whisper-model / --whisper-bin.
    let common_flags = [
        "--speech-url",
        "http://127.0.0.1:8083",
        "--speech-model",
        "whisper-1",
        "--speech-cmd",
        "should-not-appear",
        "--whisper-model",
        "/tmp/unused.bin",
        "--whisper-bin",
        "/usr/local/bin/custom-whisper",
        "--no-semantic",
        "--no-rerank",
        "--json",
    ];
    for sub in [["systemd", "print"], ["launchd", "print"]] {
        let out = success(eidx_isolated(tmp.path()).args(common_flags).args(sub));
        let j: Value = serde_json::from_slice(&out.stdout).unwrap();
        let args: Vec<&str> = j["program_arguments"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        assert!(args.contains(&"--speech-url"), "{sub:?}: {args:?}");
        assert!(args.contains(&"http://127.0.0.1:8083"), "{sub:?}: {args:?}");
        assert!(
            args.contains(&"--speech-model=whisper-1"),
            "{sub:?}: {args:?}"
        );
        assert!(!args.contains(&"--speech-cmd"), "{sub:?}: {args:?}");
        assert!(!args.contains(&"--whisper-model"), "{sub:?}: {args:?}");
        assert!(!args.contains(&"--whisper-bin"), "{sub:?}: {args:?}");
    }

    // 5. `eidx setup --dry-run --json` makes zero HTTP requests and redacts URL & model.
    let quiet_server = spawn_mock_http_server(|req| {
        panic!(
            "setup --dry-run must not send HTTP requests: {:?}",
            req.path
        );
    })
    .expect_requests(0);
    let setup_out = success(eidx_isolated(tmp.path()).args([
        "--speech-url",
        quiet_server.url(),
        "--speech-model",
        "secret-setup-stt",
        "--no-semantic",
        "--no-rerank",
        "--json",
        "setup",
        "--dry-run",
    ]));
    let setup_stdout = String::from_utf8(setup_out.stdout).unwrap();
    assert!(!setup_stdout.contains(quiet_server.url()), "{setup_stdout}");
    assert!(!setup_stdout.contains("secret-setup-stt"), "{setup_stdout}");
    quiet_server.join().unwrap();
}

#[test]
fn http_speech_per_item_error_does_not_abort_sibling_sync() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let tmp = tempfile::tempdir().unwrap();
    let audio_dir = tmp.path().join("clips");
    fs::create_dir(&audio_dir).unwrap();
    fs::write(audio_dir.join("a_clip.wav"), valid_wav_1s()).unwrap();
    fs::write(audio_dir.join("b_clip.wav"), valid_wav_1s()).unwrap();

    let count = AtomicUsize::new(0);
    let server = spawn_mock_http_server(move |_| {
        if count.fetch_add(1, Ordering::SeqCst) == 0 {
            MockHttpResponse::status(500, "transient failure")
        } else {
            MockHttpResponse::ok_json(&json!({
                "segments": [{"start": 0.0, "end": 0.8, "text": "healthy sibling clip transcript"}]
            }))
        }
    })
    .expect_requests(2);

    success(
        eidx_with_host_path(tmp.path())
            .args(["source", "add", "--name", "clips"])
            .arg(&audio_dir),
    );
    let _ = eidx_with_host_path(tmp.path())
        .args([
            "--speech-url",
            server.url(),
            "--no-semantic",
            "--no-rerank",
            "sync",
        ])
        .output()
        .unwrap();
    server.join().unwrap();

    let hits_out = success(eidx_isolated(tmp.path()).args([
        "--no-semantic",
        "--no-rerank",
        "--json",
        "search",
        "healthy sibling clip transcript",
    ]));
    let hits: Value = serde_json::from_slice(&hits_out.stdout).unwrap();
    assert_eq!(hits.as_array().unwrap().len(), 1, "{hits}");
}
