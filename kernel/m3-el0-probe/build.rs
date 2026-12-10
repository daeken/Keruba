//! Hands the exact M3 EL0 linker script to `rust-lld`.
//!
//! The script is passed by absolute path because Cargo resolves relative
//! `-C link-arg` values against the directory the build runs from. It is only
//! applied to AArch64: every other target compiles the inert `other_arch.rs`
//! stub, which uses rust-lld's default layout and is never built, booted or
//! accepted by any script.
//!
//! The script's fixed addresses and segment budgets are part of the image
//! contract (`docs/m3-el0-probe.md`), and only release code fits them: a debug
//! build of the same sources overflows the RX and BSS segments. That is a
//! property of the pinned layout, not a bug to paper over, so an `image` build
//! for a debug profile stops here with that explanation instead of a rust-lld
//! overflow. `scripts/m3_el0_smoke.py` and `scripts/x86_smoke.py` build the
//! image with `--release` (the latter never boots it).

fn main() {
    println!("cargo:rerun-if-changed=linker.ld");
    println!("cargo:rerun-if-changed=build.rs");
    let manifest_dir =
        std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR is set by Cargo");
    let target_arch = std::env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
    if target_arch != "aarch64" {
        return;
    }
    let image = std::env::var_os("CARGO_FEATURE_IMAGE").is_some();
    let profile = std::env::var("PROFILE").unwrap_or_default();
    if image && profile == "debug" {
        eprintln!(
            "error: m3-el0-probe's `image` binary links only with the release profile: the \
             pinned linker script gives it fixed segment budgets (RX/BSS and, for \
             `wrong-site-probe`, RO) that a debug build exceeds. Rebuild with `--release`; no \
             script boots or accepts a debug image."
        );
        std::process::exit(1);
    }
    println!("cargo:rustc-link-arg=-T{manifest_dir}/linker.ld");
}
