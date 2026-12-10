//! Hands the linker script to `rust-lld`.
//!
//! Cargo resolves relative `-C link-arg` values against whatever directory the
//! build happens to run from, so the script is passed by absolute path instead
//! and re-run whenever it changes.

fn main() {
    let manifest_dir = std::env::var("CARGO_MANIFEST_DIR")
        .expect("CARGO_MANIFEST_DIR is set by Cargo for build scripts");
    println!("cargo:rerun-if-changed=linker.ld");
    println!("cargo:rustc-link-arg=-T{manifest_dir}/linker.ld");
}
