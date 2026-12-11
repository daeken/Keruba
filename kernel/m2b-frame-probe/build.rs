//! Hands the exact M2b frame-pool linker script to `rust-lld`.
//!
//! The script is passed by absolute path because Cargo resolves relative
//! `-C link-arg` values against the directory the build runs from. It is only
//! applied to AArch64: every other target compiles the inert `other_arch.rs`
//! stub, which uses rust-lld's default layout and is never built, booted or
//! accepted by any script.

fn main() {
    println!("cargo:rerun-if-changed=linker.ld");
    println!("cargo:rerun-if-changed=linker-panic.ld");
    println!("cargo:rerun-if-changed=build.rs");
    let manifest_dir =
        std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR is set by Cargo");
    let target_arch = std::env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
    if target_arch == "aarch64" {
        // One script per image, selected by bin: `rustc-link-arg` is
        // package-wide and would give both images the same layout, which is
        // exactly what the panic image must not have (it has no tables arena
        // and no regime).
        println!("cargo:rustc-link-arg-bin=m2b-frame-probe=-T{manifest_dir}/linker.ld");
        println!(
            "cargo:rustc-link-arg-bin=m2b-frame-panic-probe=-T{manifest_dir}/linker-panic.ld"
        );
        // The vector-gate image uses the same three-LOAD envelope as the panic
        // image: same RX window and vector page, same record, MMU off. Only the
        // scenario code linked into it differs, so it can share the script.
        println!(
            "cargo:rustc-link-arg-bin=m2b-vector-gate-probe=-T{manifest_dir}/linker-panic.ld"
        );
    }
}
