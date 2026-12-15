fn main() {
    #[cfg(target_os = "macos")]
    {
        if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
            return;
        }
        println!("cargo:rerun-if-changed=native/apple_vision_ocr.m");
        println!("cargo:rerun-if-changed=native/apple_contacts.m");
        println!("cargo:rerun-if-changed=native/apple_eventkit.m");
        println!("cargo:rerun-if-changed=native/info.plist");
        println!(
            "cargo:rustc-link-arg-bin=eidx=-Wl,-sectcreate,__TEXT,__info_plist,{}/native/info.plist",
            env!("CARGO_MANIFEST_DIR")
        );
        println!("cargo:rustc-link-lib=framework=Contacts");
        println!("cargo:rustc-link-lib=framework=EventKit");
        cc::Build::new()
            .file("native/apple_vision_ocr.m")
            .file("native/apple_contacts.m")
            .file("native/apple_eventkit.m")
            .flag("-fobjc-arc")
            .compile("eidx_apple_native");
        println!("cargo:rustc-link-lib=framework=Foundation");
        println!("cargo:rustc-link-lib=framework=Vision");
        println!("cargo:rustc-link-lib=framework=ImageIO");
    }
}
