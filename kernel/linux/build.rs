fn main() {
    println!("cargo:rustc-check-cfg=cfg(keruba_network)");
    let mut root = std::path::PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap());
    if env!("CARGO_PKG_NAME") == "keruba-network" {
        println!("cargo:rustc-cfg=keruba_network");
        root = root.join("../linux");
    }
    let linker = root.join("linker.ld");
    println!("cargo:rerun-if-changed={}", linker.display());
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("none") {
        println!(
            "cargo:rustc-link-arg-bin=keruba-linux=-T{}",
            linker.display()
        );
    }
}
