//! The M2b vector gate probe: one armed GIC group, one slot, one gate.
//!
//! This is the third, separately built image of `kernel/m2b-frame-probe`. The
//! clean image (`src/main.rs`) and the terminal-slot image
//! (`src/panic_main.rs`) each pin the sixteen vector slots as instructions; the
//! terminal image executes the synchronous `+0x000` one. This image executes
//! one of ten slots, one per build: the four *current-EL IRQ/FIQ* ones -
//! `+0x080`, `+0x100`, `+0x280` or `+0x300` - entered by the row's prologue;
//! the three *lower-EL AArch64* ones - `+0x400`, `+0x480` or `+0x500` - entered
//! by an `eret` whose `SPSR_EL1` and `ELR_EL1` the row itself writes; and the
//! three *lower-EL AArch32* ones - `+0x600`, `+0x680` or `+0x700` - entered the
//! same way, by an `eret` whose word sets `nRW`, so the target context is
//! AArch32 User mode. It does not accept the result on the runner's word alone:
//! the terminal path checks the architectural context it was entered with
//! before it prints the banner.
//!
//! 1. Checks the state the M1 boot contract hands over: EL1h with `SP_EL1`
//!    selected, all of DAIF masked, affinity 0, the MMU off.
//! 2. Installs the same sixteen-slot table from the same `vectors.s`, checks its
//!    address and 2 KiB alignment, writes `VBAR_EL1` and reads it back.
//! 3. Arms exactly one GICv3 interrupt: one group (Group 1 for IRQ, Group 0 for
//!    FIQ), one redistributor PPI (INTID 30, the non-secure EL1 physical timer
//!    PPI of the pinned `virt` map), made pending by software so the row has no
//!    timing component. Every step is read back and any deviation panics before
//!    DAIF is touched. The `gate-fail-stray-intid` self-test additionally arms
//!    SGI 5 at a higher priority, so a different INTID is acknowledged.
//! 4. Prints one line naming the row and the armed controller state.
//! 5. Enters the scenario's prologue (`probe_<row>.s`). A current-EL row
//!    clears PSTATE.NZCV, issues one `isb`, runs one `daifclr` and then
//!    self-loops at the exported site label. A lower-EL row instead writes
//!    `SPSR_EL1` and `ELR_EL1` from its own source and `eret`s to EL0, where it
//!    runs the site's `svc` or its self-branch (a raw A32 encoding on the three
//!    AArch32 rows); its exception is the row's only exit. Taking the exception
//!    to EL1 sets `SP_EL1`, so the terminal path runs on the valid boot stack
//!    even for the SP_EL0 and EL0 rows.
//! 6. The slot body is `mov x0, #kind; b m2bf_unexpected`, so the gate in
//!    `m2bf_unexpected` reads `SPSR_EL1`, `ELR_EL1` and one `ICC_IAR{0,1}_EL1`
//!    acknowledge (`src/vector_gate.s`), compares them with the row's pinned
//!    values, and prints exactly one banner line: `ok` when all four match,
//!    `FAIL` with the actual and expected fields otherwise. The machine powers
//!    off in both cases; there is no return path.
//!
//! What this image does **not** do: it installs no translation regime (the MMU
//! stays off), has no pool, no window, no EL0 memory or return path, no timer
//! programming and no exception recovery. It is a terminal fail-stop that happens to take an
//! interrupt first. `vector_gate_smoke.py` is its gate and
//! `docs/m2b-platform.md` (its interrupt-scope paragraph, which allows a
//! pre-admission probe to arm the GIC) plus `docs/m2b-frame-pool.md` section 11
//! are the normative text.
//!
//! * The image is opt-in (`--features vector-gate,row-...`), so a default
//!   workspace build compiles nothing from this package. Exactly one scenario
//!   feature is selected per build; the first in the documented precedence order
//!   wins so `--all-features` still links.
//! * `vector_image.rs` is the single module of this bin that owns `unsafe`.
#![no_std]
#![no_main]
#![deny(unsafe_code)]

#[cfg(target_arch = "aarch64")]
mod vector_image;

// The same inert non-AArch64 stub the other two bins link: Cargo cannot
// restrict a `[[bin]]` to one target and `--all-features` builds every bin.
#[cfg(not(target_arch = "aarch64"))]
#[path = "other_arch.rs"]
mod other_arch;
