//! Gives the program on Windows its icon, and the details that Windows shows for it. Lets
//! the one for the Mac start on an older macOS.

fn main() -> std::io::Result<()> {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=assets/icon.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").is_ok_and(|system| system == "macos") {
        // `cpal` can record what others play, for which macOS has functions since 14.2.
        // RuneDesk never does. An older macOS would not start it if one were missing.
        println!("cargo:rustc-link-arg-bins=-weak_framework");
        println!("cargo:rustc-link-arg-bins=CoreAudio");
    }
    if std::env::var_os("CARGO_CFG_WINDOWS").is_none() {
        return Ok(());
    }
    // Some editions of Windows lack this library, and would not even start RuneDesk.
    // `platform::video` looks for it before anything needs it.
    println!("cargo:rustc-link-arg-bins=/DELAYLOAD:mfplat.dll");
    println!("cargo:rustc-link-arg-bins=delayimp.lib");
    winresource::WindowsResource::new()
        .set_icon("assets/icon.ico")
        .set("ProductName", "RuneDesk")
        .set("FileDescription", "RuneDesk")
        .set("LegalCopyright", "Copyright (c) 2026 RuneDesk")
        .compile()
}
