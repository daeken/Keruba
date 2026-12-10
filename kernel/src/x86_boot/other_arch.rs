//! Not the probe: the artifact this bin becomes when it is built for a target
//! other than `x86_64`.
//!
//! Cargo has no way to declare "this `[[bin]]` exists only on one target", and
//! `--all-features` builds every bin of the package whatever the target, so
//! `cargo build --workspace --all-features` on the AArch64 default target must
//! still produce a linked `x86-boot` image. This is that image: the AArch64
//! platform layer's own `_start` runs, hands over a console capability, and
//! this function panics with the standard banner. It is not the x86-64 probe
//! and cannot be mistaken for evidence of one - the probe's hello line comes
//! from `probe.rs`, which is not compiled here.

use core::panic::PanicInfo;

use arch_aarch64::console::Uart;
use arch_aarch64::emergency;

/// Stand-in for the AArch64 composition entry. Panics rather than looping, so a
/// boot of this artifact is unmistakable.
#[allow(unsafe_code)] // export-name attribute only, as in `probe.rs`
#[unsafe(no_mangle)]
pub extern "C" fn keruba_kernel_main(_uart: Uart) -> ! {
    panic!("x86-boot is an x86-64 artifact; this image was built for another architecture")
}

/// The banner path shared with the AArch64 image, so the failure is reported in
/// the project's usual form.
#[panic_handler]
fn panic(info: &PanicInfo<'_>) -> ! {
    emergency::report("\u{a1}AY KERUBA!", info)
}
