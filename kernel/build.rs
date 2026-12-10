//! Hands the linker script to `rust-lld`.
//!
//! Cargo resolves relative `-C link-arg` values against whatever directory the
//! build happens to run from, so the script is passed by absolute path instead
//! and re-run whenever it changes.
//!
//! The script is chosen by target architecture, because the crate holds two
//! images with disjoint link-time contracts: the AArch64 M1 image loaded at
//! `0x4008_0000` and the x86-64 boot probe loaded at `0x0010_0000`. There is no
//! shared script and no script that does both.

fn main() {
    let manifest_dir = std::env::var("CARGO_MANIFEST_DIR")
        .expect("CARGO_MANIFEST_DIR is set by Cargo for build scripts");
    let target_arch = std::env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
    let script = match target_arch.as_str() {
        "x86_64" => "linker-x86_64.ld",
        _ => "linker.ld",
    };
    println!("cargo:rerun-if-changed={script}");
    println!("cargo:rustc-link-arg=-T{manifest_dir}/{script}");
}
