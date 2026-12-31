fn main() {
    println!("cargo:rustc-check-cfg=cfg(keruba_network)");
    let mut root = std::path::PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap());
    if env!("CARGO_PKG_NAME") == "keruba-network" {
        println!("cargo:rustc-cfg=keruba_network");
        root = root.join("../linux");
    }
    println!("cargo:rustc-check-cfg=cfg(keruba_x86)");
    println!("cargo:rerun-if-env-changed=KERUBA_X86_TEST");
    let guest = std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("none");
    let x86 = if guest {
        std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() == Ok("x86_64")
    } else {
        std::env::var("KERUBA_X86_TEST").as_deref() == Ok("1")
    };
    if x86 {
        assert!(
            std::env::var_os("CARGO_FEATURE_SERVER_ROOT").is_none(),
            "server-root needs the Arm memory layout"
        );
        println!("cargo:rustc-cfg=keruba_x86");
    }
    println!("cargo:rustc-check-cfg=cfg(keruba_shared)");
    if !x86 && std::env::var_os("CARGO_FEATURE_LARGE_ROOT").is_some() {
        println!("cargo:rustc-cfg=keruba_shared");
    }
    let linker = root.join(if x86 { "linker-x86_64.ld" } else { "linker.ld" });
    println!("cargo:rerun-if-changed={}", linker.display());
    if guest {
        println!(
            "cargo:rustc-link-arg-bin=keruba-linux=-T{}",
            linker.display()
        );
    }
}
