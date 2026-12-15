fn main() {
    #[cfg(target_os = "macos")]
    {
        if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
            return;
        }
        println!("cargo:rerun-if-changed=native/apple_vision_ocr.m");
        println!("cargo:rerun-if-changed=native/apple_contacts.m");
        println!("cargo:rerun-if-changed=native/contacts.plist");
        println!(
            "cargo:rustc-link-arg-bin=eidx=-Wl,-sectcreate,__TEXT,__info_plist,{}/native/contacts.plist",
            env!("CARGO_MANIFEST_DIR")
        );
        println!("cargo:rustc-link-lib=framework=Contacts");
        cc::Build::new()
            .file("native/apple_vision_ocr.m")
            .file("native/apple_contacts.m")
            .flag("-fobjc-arc")
            .compile("eidx_apple_native");
        println!("cargo:rustc-link-lib=framework=Foundation");
        println!("cargo:rustc-link-lib=framework=Vision");
        println!("cargo:rustc-link-lib=framework=ImageIO");
    }
}
