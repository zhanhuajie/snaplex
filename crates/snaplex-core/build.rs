fn main() {
    #[cfg(target_os = "macos")]
    {
        let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
        if target_os == "macos" {
            println!("cargo:rerun-if-changed=src/macos/bridge.h");
            println!("cargo:rerun-if-changed=src/macos/bridge.m");
            println!("cargo:rerun-if-changed=src/macos/ui.m");
            println!("cargo:rerun-if-changed=src/macos/overlay.m");

            cc::Build::new()
                .file("src/macos/bridge.m")
                .file("src/macos/ui.m")
                .file("src/macos/overlay.m")
                .include("src/macos")
                .flag("-fobjc-arc")
                .flag("-Wno-unused-parameter")
                .flag("-Wno-deprecated-declarations")
                .compile("snaplex_macos");

            for fw in [
                "AppKit",
                "Foundation",
                "CoreFoundation",
                "CoreGraphics",
                "ApplicationServices",
                "ScreenCaptureKit",
                "Vision",
                "Security",
                "SystemConfiguration",
                "QuartzCore",
                "CoreVideo",
            ] {
                println!("cargo:rustc-link-lib=framework={fw}");
            }
        }
    }
}
