//! Hands the exact M2b frame-pool linker script to `rust-lld`.
//!
//! The script is passed by absolute path because Cargo resolves relative
//! `-C link-arg` values against the directory the build runs from. It is only
//! applied to AArch64: every other target compiles the inert `other_arch.rs`
//! stub, which uses rust-lld's default layout and is never built, booted or
//! accepted by any script.

fn main() {
    println!("cargo:rerun-if-changed=linker.ld");
    println!("cargo:rerun-if-changed=build.rs");
    let manifest_dir =
        std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR is set by Cargo");
    let target_arch = std::env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
    if target_arch == "aarch64" {
        println!("cargo:rustc-link-arg=-T{manifest_dir}/linker.ld");
    }
}
