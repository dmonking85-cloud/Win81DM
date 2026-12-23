fn main() {
    println!("cargo:rerun-if-changed=assets/win81dm.manifest");

    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();

    if target_os == "windows" && target_env == "msvc" {
        let manifest_path = std::env::var("CARGO_MANIFEST_DIR")
            .expect("CARGO_MANIFEST_DIR not set");
        let manifest = format!("{}\\assets\\win81dm.manifest", manifest_path);

        // Embed Windows 8.1 application manifest directly via MSVC link.exe
        println!("cargo:rustc-link-arg-bins=/MANIFEST:EMBED");
        println!("cargo:rustc-link-arg-bins=/MANIFESTINPUT:{}", manifest);
        println!("cargo:rustc-link-arg-bins=/MANIFESTUAC:level='asInvoker' uiAccess='false'");

        // Target Windows 8.1 (NT 6.03) subsystem version explicitly in PE header
        let profile = std::env::var("PROFILE").unwrap_or_default();
        if profile == "release" {
            println!("cargo:rustc-link-arg-bins=/SUBSYSTEM:WINDOWS,6.03");
        } else {
            println!("cargo:rustc-link-arg-bins=/SUBSYSTEM:CONSOLE,6.03");
        }
    }
}
