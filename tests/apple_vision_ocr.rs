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
}
