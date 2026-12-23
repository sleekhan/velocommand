fn main() {
    println!("cargo:rerun-if-changed=src/platform/macos_open.m");
    println!("cargo:rerun-if-changed=src/platform/macos_drag.m");
    println!("cargo:rerun-if-changed=src/platform/macos_clipboard.m");

    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os == "macos" {
        cc::Build::new()
            .file("src/platform/macos_open.m")
            .file("src/platform/macos_drag.m")
            .file("src/platform/macos_clipboard.m")
            .flag("-fobjc-arc")
            .flag("-Wno-deprecated-declarations")
            .compile("macos_open");

        println!("cargo:rustc-link-lib=framework=Cocoa");
        println!("cargo:rustc-link-lib=framework=Foundation");
        println!("cargo:rustc-link-lib=framework=AppKit");
        println!("cargo:rustc-link-lib=framework=CoreServices");
    }
}
