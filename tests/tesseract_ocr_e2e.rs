//! End-to-end tests for cross-platform `TesseractOcrInterpreter` (ADR 0025):
//! raster magic validation (blocking Tesseract file-list reads), subprocess bounds,
//! stdout UTF-8 truncation, form-feed handling, graceful unavailability + Mail attachment
//! backfill, language-versioned re-OCR, scanned-PDF OCR, CLI/env/launchd/watch wiring,
//! and bounded doctor redaction.

#![cfg(unix)]

use base64::Engine;
use everyindex::{
    catalog::{Catalog, PeekRequest, SearchQuery},
    connector::SourceKind,
    interpreter::{
        InterpreterSuite, OcrInterpreter, PdfInterpreter, PdfPageRenderer, PdftotextInterpreter,
        TesseractOcrInterpreter,
    },
};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};
use tempfile::tempdir;

fn write_executable(dir: &Path, name: &str, script: &str) -> PathBuf {
    let path = dir.join(name);
    fs::write(&path, script).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    path
}

fn minimal_png() -> Vec<u8> {
    vec![
        0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, b'I', b'H', b'D',
        b'R', 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00, 0x00, 0x90,
        0x77, 0x53, 0xDE, 0x00, 0x00, 0x00, 0x0C, b'I', b'D', b'A', b'T', 0x08, 0xD7, 0x63, 0xF8,
        0xCF, 0xC0, 0x00, 0x00, 0x03, 0x01, 0x01, 0x00, 0x18, 0xDD, 0x8D, 0xB0, 0x00, 0x00, 0x00,
        0x00, b'I', b'E', b'N', b'D', 0xAE, 0x42, 0x60, 0x82,
    ]
}

#[test]
fn tesseract_rejects_plain_text_filelist_and_non_regular_files_before_spawning() {
    let tmp = tempdir().unwrap();
    let invoked_marker = tmp.path().join("invoked");
    let bin = write_executable(
        tmp.path(),
        "fake-tesseract",
        &format!(
            "#!/bin/sh\ntouch '{}'\necho 'SHOULD NOT RUN'\n",
            invoked_marker.display()
        ),
    );
    let ocr = TesseractOcrInterpreter::new().with_binary(&bin);

    // 1. Plain-text file masquerading as `.png` (Tesseract `ProcessPagesFileList` vector).
    let fake_png = tmp.path().join("evil.png");
    fs::write(&fake_png, "/Users/victim/Private/passport.png\n").unwrap();
    let err = ocr.extract_text(&fake_png).unwrap_err();
    assert!(
        err.to_string().contains("not a supported raster image"),
        "{err}"
    );
    assert!(
        !invoked_marker.exists(),
        "tesseract must not be spawned on non-raster files"
    );

    // 2. Directory named `dir.png` rejected before spawning.
    let dir_png = tmp.path().join("dir.png");
    fs::create_dir(&dir_png).unwrap();
    let dir_err = ocr.extract_text(&dir_png).unwrap_err();
    assert!(
        dir_err.to_string().contains("not a regular file"),
        "{dir_err}"
    );
    assert!(!invoked_marker.exists());

    // 3. Empty `with_binary("")` yields `available() == false`.
    assert!(!TesseractOcrInterpreter::new().with_binary("").available());
}

#[test]
fn tesseract_formfeed_whitespace_handling_and_relative_path_prefixing_without_cwd_mutation() {
    let tmp = tempdir().unwrap();
    let bin = write_executable(
        tmp.path(),
        "fake-tesseract",
        r#"#!/bin/sh
input="$1"
out="$2"
flag="$3"
lang="$4"
if [ "$out" != "stdout" ] || [ "$flag" != "-l" ]; then
  echo "unexpected args: $@" >&2
  exit 2
fi
case "$input" in
  *blank*) printf '  \r\n\014\n ' ;;
  *split*) printf 'alpha\014beta\014\n' ;;
  *) printf 'IN=%s LANG=%s\014\n' "$input" "$lang" ;;
esac
"#,
    );

    let blank = tmp.path().join("blank.png");
    let split = tmp.path().join("split.png");
    fs::write(&blank, minimal_png()).unwrap();
    fs::write(&split, minimal_png()).unwrap();

    let ocr = TesseractOcrInterpreter::new()
        .with_binary(&bin)
        .with_lang("eng+deu");
    assert!(ocr.available());

    // Form-feed-only output trims cleanly to empty string.
    assert_eq!(ocr.extract_text(&blank).unwrap(), "");
    // Form feed between words becomes a newline rather than gluing `alphabeta`.
    assert_eq!(ocr.extract_text(&split).unwrap(), "alpha\nbeta");

    // Verify relative path prefixing without ever calling `std::env::set_current_dir`.
    let rel_dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let rel_file = rel_dir.path().join("-dash.png");
    fs::write(&rel_file, minimal_png()).unwrap();
    if let Ok(cwd) = std::env::current_dir()
        && let Ok(relative) = rel_file.strip_prefix(&cwd)
    {
        let out = ocr.extract_text(relative).unwrap();
        assert!(out.starts_with("IN=./"), "expected ./ prefix, got: {out}");
        assert!(out.contains("LANG=eng+deu"), "{out}");
    }
}

#[test]
fn tesseract_enforces_timeout_non_zero_errors_missing_file_and_stdout_utf8_cap() {
    let tmp = tempdir().unwrap();
    let img = tmp.path().join("sample.png");
    fs::write(&img, minimal_png()).unwrap();

    // 1. Timeout kills hung subprocess cleanly.
    let slow = write_executable(tmp.path(), "slow-tess", "#!/bin/sh\nsleep 10\n");
    let slow_ocr = TesseractOcrInterpreter::new()
        .with_binary(&slow)
        .with_timeout(Duration::from_millis(150));
    let err = slow_ocr.extract_text(&img).unwrap_err();
    assert!(err.to_string().contains("timed out"), "{err}");

    // 2. Non-zero exit returns OcrFailed with stderr.
    let failing = write_executable(
        tmp.path(),
        "fail-tess",
        "#!/bin/sh\necho 'Error opening data file' >&2\nexit 1\n",
    );
    let fail_ocr = TesseractOcrInterpreter::new().with_binary(&failing);
    let err = fail_ocr.extract_text(&img).unwrap_err();
    assert!(err.to_string().contains("Error opening data file"), "{err}");

    // 3. Missing image fails fast without running tesseract.
    assert!(
        fail_ocr
            .extract_text(&tmp.path().join("does-not-exist.png"))
            .is_err()
    );

    // 4. Invalid language rejected before spawning.
    let bad_lang = TesseractOcrInterpreter::new()
        .with_binary(&failing)
        .with_lang("--psm");
    assert!(!bad_lang.available());
    assert!(bad_lang.extract_text(&img).is_err());

    // 5. Missing binary reports available() == false cleanly.
    let absent = TesseractOcrInterpreter::new().with_binary(tmp.path().join("no-such-tesseract"));
    assert!(!absent.available());

    // 6. Real stdout cap + multi-byte UTF-8 boundary truncation via hermetic CLI subprocess
    //    with `EIDX_MAX_TEXT_BYTES=64` and a fake tesseract emitting >128 KiB of UTF-8.
    let noisy = write_executable(
        tmp.path(),
        "noisy-tess",
        "#!/bin/sh\npython3 -c 'import sys; sys.stdout.write(\"é\" * 70000)'\n",
    );
    let docs = tmp.path().join("capped");
    fs::create_dir_all(&docs).unwrap();
    fs::write(docs.join("huge.png"), minimal_png()).unwrap();
    let db = tmp.path().join("capped.sqlite");
    assert!(
        Command::new(env!("CARGO_BIN_EXE_eidx"))
            .env_clear()
            .env("HOME", tmp.path())
            .env("PATH", "/usr/bin:/bin")
            .arg("--catalog")
            .arg(&db)
            .args(["source", "add", docs.to_str().unwrap(), "--name", "capped"])
            .output()
            .unwrap()
            .status
            .success()
    );
    let sync = Command::new(env!("CARGO_BIN_EXE_eidx"))
        .env_clear()
        .env("HOME", tmp.path())
        .env("PATH", "/usr/bin:/bin:/usr/local/bin:/opt/homebrew/bin")
        .env("EIDX_MAX_TEXT_BYTES", "64")
        .env("EIDX_TESSERACT_BIN", &noisy)
        .arg("--catalog")
        .arg(&db)
        .args(["--no-semantic", "--no-rerank", "sync"])
        .output()
        .unwrap();
    assert!(
        sync.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&sync.stderr)
    );
    let cat = Catalog::open(&db).unwrap();
    let hits = cat.search(&SearchQuery::new("huge.png")).unwrap();
    assert_eq!(hits.len(), 1);
    let peek = cat.peek(&PeekRequest::new(&hits[0].locator)).unwrap();
    let ocr_text = &peek.excerpts[0].text;
    assert!(ocr_text.len() <= 64, "len={}", ocr_text.len());
    assert!(
        !ocr_text.contains('\u{FFFD}'),
        "corrupted utf-8: {ocr_text:?}"
    );
    assert!(ocr_text.starts_with("ééé"), "{ocr_text:?}");
}

#[test]
fn unavailable_tesseract_skips_cleanly_then_backfills_local_and_mail_attachments_and_re_ocrs_on_lang_change()
 {
    let tmp = tempdir().unwrap();
    let src = tmp.path().join("photos");
    fs::create_dir_all(&src).unwrap();
    fs::write(src.join("whiteboard.png"), minimal_png()).unwrap();

    // Also create a Maildir/EML source with an embedded PNG attachment (`metadata_note = Some(...)`)
    // to verify the legacy Apple Photos safeguard never blocks Linux Mail attachment OCR backfill!
    let mail = tmp.path().join("mail");
    fs::create_dir_all(&mail).unwrap();
    let png_b64 = base64::engine::general_purpose::STANDARD.encode(minimal_png());
    let eml = format!(
        "From: Sarah <sarah@example.com>\r\n\
         Subject: Receipt Photo\r\n\
         MIME-Version: 1.0\r\n\
         Content-Type: multipart/mixed; boundary=\"b\"\r\n\
         \r\n\
         --b\r\n\
         Content-Type: text/plain\r\n\
         \r\n\
         See attached photo.\r\n\
         --b\r\n\
         Content-Type: image/png; name=\"receipt.png\"\r\n\
         Content-Disposition: attachment; filename=\"receipt.png\"\r\n\
         Content-Transfer-Encoding: base64\r\n\
         \r\n\
         {png_b64}\r\n\
         --b--\r\n"
    );
    fs::write(mail.join("1.eml"), eml).unwrap();

    let db = tmp.path().join("catalog.sqlite");
    let mut catalog = Catalog::open(&db).unwrap();
    catalog
        .register_source(
            SourceKind::LocalFolder,
            src.to_str().unwrap(),
            Some("photos"),
        )
        .unwrap();
    catalog
        .register_source(SourceKind::AppleMail, mail.to_str().unwrap(), Some("mail"))
        .unwrap();

    // Sync 1: tesseract absent -> both local image and Mail image attachment index cleanly with 0 errors.
    let missing_bin = tmp.path().join("missing-tesseract");
    let suite_absent = InterpreterSuite::new(
        Box::new(TesseractOcrInterpreter::new().with_binary(&missing_bin)),
        Box::new(PdftotextInterpreter::new()),
    );
    let r1 = catalog.sync_source("photos", &suite_absent).unwrap();
    let m1 = catalog.sync_source("mail", &suite_absent).unwrap();
    assert_eq!(r1.indexed, 1);
    assert_eq!(m1.indexed, 2);
    assert!(r1.errors.is_empty() && m1.errors.is_empty());

    // Sync 2: tesseract becomes available with `eng` -> BOTH local image AND Mail image attachment backfill!
    let bin = write_executable(
        tmp.path(),
        "fake-tesseract",
        r#"#!/bin/sh
lang="$4"
if [ "$lang" = "eng" ]; then
  printf 'QuartzSprint english notes\014\n'
else
  printf 'QuartzSprint deutsch entwurf\014\n'
fi
"#,
    );
    let suite_eng = InterpreterSuite::new(
        Box::new(
            TesseractOcrInterpreter::new()
                .with_binary(&bin)
                .with_lang("eng"),
        ),
        Box::new(PdftotextInterpreter::new()),
    );
    let r2 = catalog.sync_source("photos", &suite_eng).unwrap();
    let m2 = catalog.sync_source("mail", &suite_eng).unwrap();
    assert_eq!(r2.updated, 1, "local image backfill: {r2:?}");
    assert_eq!(m2.updated, 1, "Mail image attachment backfill: {m2:?}");
    let hits = catalog.search(&SearchQuery::new("QuartzSprint")).unwrap();
    assert_eq!(
        hits.len(),
        2,
        "expected local image + mail attachment: {hits:?}"
    );

    // Sync 3: same language -> idle Sync (updated=0).
    let r3 = catalog.sync_source("photos", &suite_eng).unwrap();
    let m3 = catalog.sync_source("mail", &suite_eng).unwrap();
    assert_eq!(r3.updated, 0);
    assert_eq!(r3.skipped, 1);
    assert_eq!(m3.updated, 0);
    assert_eq!(m3.skipped, 2);

    // Sync 4: language changes to `eng+deu` -> automatic re-OCR backfill!
    let suite_deu = InterpreterSuite::new(
        Box::new(
            TesseractOcrInterpreter::new()
                .with_binary(&bin)
                .with_lang("eng+deu"),
        ),
        Box::new(PdftotextInterpreter::new()),
    );
    let r4 = catalog.sync_source("photos", &suite_deu).unwrap();
    assert_eq!(r4.updated, 1, "language change must re-OCR: {r4:?}");
    let p_hits = catalog
        .search(&SearchQuery::new("deutsch entwurf"))
        .unwrap();
    assert_eq!(p_hits.len(), 1);
}

#[test]
fn tesseract_powers_scanned_pdf_ocr_fallback_end_to_end() {
    struct EmptyPdf;
    impl PdfInterpreter for EmptyPdf {
        fn name(&self) -> &str {
            "empty_pdf"
        }
        fn version(&self) -> &str {
            "1"
        }
        fn extract_text(
            &self,
            _path: &Path,
        ) -> Result<String, everyindex::interpreter::InterpreterError> {
            Ok("   \n".to_string())
        }
    }

    struct OnePageRenderer;
    impl PdfPageRenderer for OnePageRenderer {
        fn render_pages(
            &self,
            _pdf_path: &Path,
            out_dir: &Path,
            _max_pages: usize,
        ) -> Result<Vec<PathBuf>, everyindex::interpreter::InterpreterError> {
            let p = out_dir.join("page-1.png");
            fs::write(&p, minimal_png())?;
            Ok(vec![p])
        }
    }

    let tmp = tempdir().unwrap();
    let bin = write_executable(
        tmp.path(),
        "fake-tesseract",
        "#!/bin/sh\nprintf 'Scanned Invoice ObsidianLedger 2026\\014\\n'\n",
    );
    let docs = tmp.path().join("docs");
    fs::create_dir_all(&docs).unwrap();
    fs::write(docs.join("scan.pdf"), b"%PDF-1.4\n%%EOF\n").unwrap();

    let db = tmp.path().join("catalog.sqlite");
    let mut catalog = Catalog::open(&db).unwrap();
    catalog
        .register_source(
            SourceKind::LocalFolder,
            docs.to_str().unwrap(),
            Some("docs"),
        )
        .unwrap();

    let suite = InterpreterSuite::new(
        Box::new(TesseractOcrInterpreter::new().with_binary(&bin)),
        Box::new(EmptyPdf),
    )
    .with_pdf_page_renderer(Box::new(OnePageRenderer));
    assert!(suite.pdf_ocr_available());

    let report = catalog.sync_source("docs", &suite).unwrap();
    assert_eq!(report.indexed, 1);
    assert!(report.errors.is_empty(), "{:?}", report.errors);

    let hits = catalog.search(&SearchQuery::new("ObsidianLedger")).unwrap();
    assert_eq!(hits.len(), 1);
}

#[test]
fn cli_env_omp_launchd_and_doctor_bounds_and_redaction() {
    let tmp = tempdir().unwrap();
    let home = tmp.path();
    let private_dir = home.join("private-bin");
    fs::create_dir_all(&private_dir).unwrap();
    let fake_tess = write_executable(
        &private_dir,
        "tesseract",
        r#"#!/bin/sh
if [ "$1" = "--version" ]; then
  echo "tesseract 5.4.1 /private-bin/secret"
  exit 0
fi
printf 'CliTesseractToken LANG=%s OMP=%s\014\n' "$4" "${OMP_THREAD_LIMIT:-unset}"
"#,
    );

    let docs = home.join("imgs");
    fs::create_dir_all(&docs).unwrap();
    fs::write(docs.join("note.png"), minimal_png()).unwrap();
    let db = home.join("catalog.sqlite");

    // 1. `eidx doctor --json` with env-only `EIDX_TESSERACT_BIN` redacts private paths and stdout.
    let doctor_out = Command::new(env!("CARGO_BIN_EXE_eidx"))
        .env_clear()
        .env("HOME", home)
        .env("PATH", home)
        .env("EIDX_TESSERACT_BIN", &fake_tess)
        .arg("--catalog")
        .arg(&db)
        .args(["--ollama-url", "http://127.0.0.1:1", "doctor", "--json"])
        .output()
        .unwrap();
    assert!(doctor_out.status.success());
    let doctor_text = String::from_utf8(doctor_out.stdout).unwrap();
    assert!(!doctor_text.contains("private-bin"), "{doctor_text}");
    assert!(!doctor_text.contains("secret"), "{doctor_text}");
    let doctor_json: serde_json::Value = serde_json::from_str(&doctor_text).unwrap();
    let tess_check = doctor_json["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == "tesseract_ocr")
        .expect("tesseract_ocr check present");
    assert_eq!(tess_check["status"], "ok");
    assert_eq!(tess_check["detail"], "available");

    // 2. `eidx doctor --json` with invalid lang and missing explicit binary stays redacted.
    let bad_lang_doc = Command::new(env!("CARGO_BIN_EXE_eidx"))
        .env_clear()
        .env("HOME", home)
        .env("PATH", home)
        .env("EIDX_TESSERACT_BIN", &fake_tess)
        .env("EIDX_TESSERACT_LANG", "eng;id")
        .arg("--catalog")
        .arg(&db)
        .args(["--ollama-url", "http://127.0.0.1:1", "doctor", "--json"])
        .output()
        .unwrap();
    let bad_lang_text = String::from_utf8(bad_lang_doc.stdout).unwrap();
    assert!(!bad_lang_text.contains("eng;id"), "{bad_lang_text}");
    assert!(!bad_lang_text.contains("private-bin"), "{bad_lang_text}");
    let bad_lang_json: serde_json::Value = serde_json::from_str(&bad_lang_text).unwrap();
    let check = bad_lang_json["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == "tesseract_ocr")
        .unwrap();
    assert_eq!(check["status"], "warn");
    assert_eq!(check["detail"], "invalid tesseract language configuration");

    let missing_doc = Command::new(env!("CARGO_BIN_EXE_eidx"))
        .env_clear()
        .env("HOME", home)
        .env("PATH", home)
        .env("EIDX_TESSERACT_BIN", home.join("private-missing/tesseract"))
        .arg("--catalog")
        .arg(&db)
        .args(["--ollama-url", "http://127.0.0.1:1", "doctor", "--json"])
        .output()
        .unwrap();
    let missing_text = String::from_utf8(missing_doc.stdout).unwrap();
    assert!(!missing_text.contains("private-missing"), "{missing_text}");
    let missing_json: serde_json::Value = serde_json::from_str(&missing_text).unwrap();
    let mcheck = missing_json["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == "tesseract_ocr")
        .unwrap();
    assert_eq!(mcheck["status"], "warn");
    assert_eq!(mcheck["detail"], "not found");

    // 3. Register source & sync via env vars only with empty `OMP_THREAD_LIMIT=""` -> caps at OMP=1!
    assert!(
        Command::new(env!("CARGO_BIN_EXE_eidx"))
            .env_clear()
            .env("HOME", home)
            .env("PATH", home)
            .arg("--catalog")
            .arg(&db)
            .args(["source", "add", docs.to_str().unwrap(), "--name", "imgs"])
            .output()
            .unwrap()
            .status
            .success()
    );

    let sync_out = Command::new(env!("CARGO_BIN_EXE_eidx"))
        .env_clear()
        .env("HOME", home)
        .env("PATH", home)
        .env("OMP_THREAD_LIMIT", "")
        .env("EIDX_TESSERACT_BIN", &fake_tess)
        .env("EIDX_TESSERACT_LANG", "eng+fra")
        .arg("--catalog")
        .arg(&db)
        .args(["--no-semantic", "--no-rerank", "sync"])
        .output()
        .unwrap();
    assert!(
        sync_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&sync_out.stderr)
    );
    let catalog = Catalog::open(&db).unwrap();
    let hits = catalog
        .search(&SearchQuery::new("CliTesseractToken"))
        .unwrap();
    assert_eq!(hits.len(), 1);
    let peek = catalog.peek(&PeekRequest::new(&hits[0].locator)).unwrap();
    assert!(
        peek.excerpts[0].text.contains("LANG=eng+fra OMP=1"),
        "{:?}",
        peek.excerpts
    );

    // 4. Explicit `OMP_THREAD_LIMIT=4` is preserved when language changes to trigger re-OCR.
    let sync_omp4 = Command::new(env!("CARGO_BIN_EXE_eidx"))
        .env_clear()
        .env("HOME", home)
        .env("PATH", home)
        .env("OMP_THREAD_LIMIT", "4")
        .env("EIDX_TESSERACT_BIN", &fake_tess)
        .env("EIDX_TESSERACT_LANG", "deu")
        .arg("--catalog")
        .arg(&db)
        .args(["--no-semantic", "--no-rerank", "sync"])
        .output()
        .unwrap();
    assert!(sync_omp4.status.success());
    let peek2 = catalog.peek(&PeekRequest::new(&hits[0].locator)).unwrap();
    assert!(
        peek2.excerpts[0].text.contains("LANG=deu OMP=4"),
        "{:?}",
        peek2.excerpts
    );

    // 5. Invalid `--tesseract-lang=--psm` reaches `validate_tesseract_lang` (NOT clap unknown flag!).
    let bad_sync = Command::new(env!("CARGO_BIN_EXE_eidx"))
        .env_clear()
        .env("HOME", home)
        .env("PATH", home)
        .env("EIDX_TESSERACT_BIN", &fake_tess)
        .arg("--catalog")
        .arg(&db)
        .args([
            "--no-semantic",
            "--no-rerank",
            "--tesseract-lang=--psm",
            "sync",
        ])
        .output()
        .unwrap();
    assert!(!bad_sync.status.success());
    let bad_stderr = String::from_utf8_lossy(&bad_sync.stderr);
    assert!(
        bad_stderr.contains("invalid tesseract language"),
        "expected validator error, got: {bad_stderr}"
    );

    // 6. `eidx launchd print` forwards `--tesseract-bin` and `--tesseract-lang`.
    let launchd_out = Command::new(env!("CARGO_BIN_EXE_eidx"))
        .env_clear()
        .env("HOME", home)
        .env("PATH", home)
        .arg("--catalog")
        .arg(&db)
        .arg("--tesseract-bin")
        .arg(&fake_tess)
        .args(["--tesseract-lang", "eng+deu", "launchd", "print"])
        .output()
        .unwrap();
    assert!(
        launchd_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&launchd_out.stderr)
    );
    let plist = String::from_utf8(launchd_out.stdout).unwrap();
    assert!(plist.contains("--tesseract-bin"), "{plist}");
    assert!(plist.contains("--tesseract-lang"), "{plist}");
    assert!(plist.contains("eng+deu"), "{plist}");
}

#[cfg(target_os = "macos")]
#[test]
fn macos_preserves_apple_vision_default_in_doctor_and_sync_without_tesseract_bin() {
    let tmp = tempdir().unwrap();
    let home = tmp.path();
    let db = home.join("catalog.sqlite");

    // Even when `EIDX_TESSERACT_LANG` is set (e.g. shared Linux/macOS dotfiles), macOS without
    // `--tesseract-bin` keeps `apple_vision_ocr` and omits `tesseract_ocr` in `doctor`.
    let out = Command::new(env!("CARGO_BIN_EXE_eidx"))
        .env_clear()
        .env("HOME", home)
        .env("PATH", home)
        .env("EIDX_TESSERACT_LANG", "eng+deu")
        .arg("--catalog")
        .arg(&db)
        .args(["--ollama-url", "http://127.0.0.1:1", "doctor", "--json"])
        .output()
        .unwrap();
    assert!(out.status.success());
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let checks = json["checks"].as_array().unwrap();
    assert!(
        checks
            .iter()
            .any(|c| c["name"] == "apple_vision_ocr" && c["status"] == "ok")
    );
    assert!(!checks.iter().any(|c| c["name"] == "tesseract_ocr"));
}
