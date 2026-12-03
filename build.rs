fn main() {
    println!("cargo:rerun-if-changed=assets/icon/boothmate.rc");
    println!("cargo:rerun-if-changed=assets/icon/boothmate.ico");
    // File icon of the .exe (Explorer, desktop shortcuts). Window and tray icons are set at
    // runtime in src/window.rs.
    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        embed_resource::compile("assets/icon/boothmate.rc", embed_resource::NONE)
            .manifest_optional()
            .unwrap();
    }
}
