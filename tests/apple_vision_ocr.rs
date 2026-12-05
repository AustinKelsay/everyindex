#[cfg(target_os = "macos")]
mod macos_vision {
    use organize_everything::interpreter::{AppleVisionOcrInterpreter, OcrInterpreter};
    use std::path::Path;

    #[test]
    fn apple_vision_ocr_extracts_text_from_real_png_fixture() {
        let ocr = AppleVisionOcrInterpreter::new();
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/receipt_sample.png");
        let extracted = ocr.extract_text(&fixture).unwrap();
        let upper = extracted.to_ascii_uppercase();

        assert!(
            upper.contains("INVOICE") && upper.contains("4821"),
            "expected OCR text to contain INVOICE 4821, got: {extracted:?}"
        );
        assert!(
            upper.contains("ACME"),
            "expected OCR text to contain ACME, got: {extracted:?}"
        );
    }

    #[test]
    fn apple_vision_ocr_returns_error_for_missing_image() {
        let ocr = AppleVisionOcrInterpreter::new();
        let missing = Path::new("/nonexistent/missing_receipt.png");
        assert!(ocr.extract_text(missing).is_err());
    }

    #[test]
    fn apple_vision_ocr_skips_tiny_images_under_three_pixels() {
        let dir = tempfile::tempdir().unwrap();
        let tiny_png = dir.path().join("tiny_2x18.png");
        let status = std::process::Command::new("ffmpeg")
            .args([
                "-y",
                "-f",
                "lavfi",
                "-i",
                "color=c=white:s=2x18:d=0.1",
                "-frames:v",
                "1",
            ])
            .arg(&tiny_png)
            .output()
            .expect("ffmpeg should be available to generate 2x18 PNG");
        assert!(
            status.status.success(),
            "ffmpeg failed: {}",
            String::from_utf8_lossy(&status.stderr)
        );

        let ocr = AppleVisionOcrInterpreter::new();
        let extracted = ocr
            .extract_text(&tiny_png)
            .expect("tiny <3px image should be skipped cleanly without error");
        assert_eq!(extracted, "");
    }
}
