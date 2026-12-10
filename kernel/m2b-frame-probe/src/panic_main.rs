//! The M2b terminal-slot panic probe: one deliberate exception from EL1t.
//!
//! This is the second, separately built image of `kernel/m2b-frame-probe`. The
//! clean image (`src/main.rs`) pins seventeen serial lines and only ever enters
//! one vector slot: the recoverable current-EL SP_ELx synchronous slot at
//! `+0x200`. Its other fifteen slots - the terminal ones - are pinned as
//! instructions and never executed by anything. This image executes one of
//! them:
//!
//! 1. Checks the state it was handed: EL1h with `SP_EL1` selected, all of DAIF
//!    masked, affinity 0, the MMU off.
//! 2. Installs the same sixteen-slot vector table from the same `vectors.s`,
//!    checks its address and 2 KiB alignment, writes `VBAR_EL1` and reads it
//!    back; checks the pinned exception record section is where it belongs.
//! 3. Prints one line stating what it is about to do, then enters
//!    `__m2bf_sp0_sync_probe`: `msr sp_el0`, `msr spsel, #0`, `msr nzcv, xzr`,
//!    `isb`, `svc #0`.
//! 4. The exception is taken from EL1 with `SP_EL0` selected, so the vector
//!    table selects the `+0x000` current-EL SP_EL0 synchronous slot. That slot's
//!    body is `mov x0, #0; b m2bf_unexpected`, the terminal path, which prints
//!    the banner with the syndrome registers and powers the machine off.
//!
//! What this image does **not** do: it installs no translation regime (the MMU
//! stays off), has no pool, no window, no lower EL and no interrupt source, and
//! never returns from the exception. `terminal_smoke.py` is the gate: it pins
//! this image's SHA-256, its three-LOAD layout, the sixteen slot bodies, the
//! probe's seven instructions, and the exact banner line (kind, `ESR_EL1`, and
//! `ELR_EL1` as a relation to this image's `__m2bf_sp0_svc` symbol). Nothing
//! here is proved and nothing here is a general exception handler;
//! `docs/m2b-frame-pool.md` section 10 is the normative text.
//!
//! * The image is opt-in (`--features panic-image`), so a default workspace
//!   build compiles nothing from this package.
//! * `panic_image.rs` is the single module that owns `unsafe`.
#![no_std]
#![no_main]
#![deny(unsafe_code)]

#[cfg(target_arch = "aarch64")]
mod panic_image;

// The same inert non-AArch64 stub the clean image links: Cargo cannot restrict
// a `[[bin]]` to one target and `--all-features` builds every bin.
#[cfg(not(target_arch = "aarch64"))]
#[path = "other_arch.rs"]
mod other_arch;
