fn main() {
    println!("cargo:rerun-if-changed=assets/bouncer.ico");
    println!("cargo:rerun-if-changed=assets/bouncer.manifest");
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        panic!("Bouncer only builds for Windows");
    }
    let mut res = winresource::WindowsResource::new();
    res.set_icon_with_id("assets/bouncer.ico", "1");
    res.set_manifest_file("assets/bouncer.manifest");
    res.set("ProductName", "Bouncer");
    res.set("FileDescription", "Bouncer");
    res.set("OriginalFilename", "bouncer.exe");
    res.set("InternalName", "bouncer");
    res.set("LegalCopyright", "MIT License");
    res.compile().expect("compiling Windows resources");

    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        // Resolve every import from System32 only. This process runs elevated,
        // so a DLL planted next to a downloaded copy must never be loaded.
        println!("cargo:rustc-link-arg-bins=/DEPENDENTLOADFLAG:0x800");
        // Rarely needed DLLs are mapped on first use to keep the idle footprint small.
        println!("cargo:rustc-link-lib=delayimp");
        for dll in ["pdh.dll", "dbghelp.dll", "wtsapi32.dll", "iphlpapi.dll", "version.dll", "shell32.dll", "ole32.dll"] {
            println!("cargo:rustc-link-arg-bins=/DELAYLOAD:{dll}");
        }
        println!("cargo:rustc-link-arg-bins=/IGNORE:4199");
    }
}
