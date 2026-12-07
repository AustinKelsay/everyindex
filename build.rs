fn main() {
    #[cfg(target_os = "macos")]
    {
        println!("cargo:rerun-if-changed=native/apple_vision_ocr.m");
        cc::Build::new()
            .file("native/apple_vision_ocr.m")
            .flag("-fobjc-arc")
            .compile("eidx_apple_vision_ocr");
        println!("cargo:rustc-link-lib=framework=Foundation");
        println!("cargo:rustc-link-lib=framework=Vision");
        println!("cargo:rustc-link-lib=framework=ImageIO");
    }
}
