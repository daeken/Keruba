# Keruba M1 boot contract

This document is normative for milestone **M1** of Keruba. It describes exactly
one artifact: a bare-metal AArch64 image that boots on one pinned QEMU machine,
writes one line to a serial port, and powers off. Every statement below is
either a property of that image or an explicit precondition under which the
image is claimed to work.

M1 is a boot milestone, not a kernel claim. It has **no userspace, no
scheduler, no MMU or paging, no memory protection, no interrupts, no allocator,
no SMP support, no drivers beyond a polled UART, no security boundary of any
kind, and no formal verification.** Nothing here should be read as a claim that
Keruba is a drop-in Linux replacement, that it is secure, or that any code path
has been proven correct. The only claim is the one `scripts/smoke.py` checks.

## 1. Pinned machine

| Item | Value | Where |
| --- | --- | --- |
| Emulator | `qemu-system-aarch64` (verified with 11.1.4) | `scripts/smoke.py` |
| Machine | `virt-10.0,gic-version=2,virtualization=off,secure=off` | `MACHINE` |
| CPU | `cortex-a72` (ARMv8.0-A, no EL2/EL3 entered) | `CPU` |
| Cores | `-smp 1` — the only supported configuration | `SMP` |
| RAM | `-m 128` (128 MiB) | `RAM_MIB` |
| Image | ELF passed with `-kernel` | `ELF_REL` |

The QEMU *executable* is deliberately not pinned to a version or path
(`--qemu`/`$QEMU`/`PATH`); the machine type, CPU model and core count are.

`virt-10.0` is a **versioned** machine type, not the `virt` alias: QEMU keeps
implementing it exactly as QEMU 10.0 did, so a later emulator cannot silently
change M1's assumptions (RAM base, PL011 address, PSCI conduit, where the DTB is
placed). `scripts/smoke.py` checks that the installed QEMU implements the pinned
type and reports an environment problem (exit 3) if it does not, instead of
substituting a different machine.

Compatibility note for the oracle work elsewhere: M1 pins **GICv2**
(`gic-version=2`) even though M1 never enables an interrupt and never touches the
interrupt controller. Do not read that as a design position on GICv3; it is just
the smallest machine description that this milestone can be stated against, and
it can be revisited when IRQ work starts.

### Entry mode

The ELF program headers put the image at physical `0x4008_0000`, and QEMU jumps
to `e_entry`, which equals that address. Neither EL2 nor EL3 is entered
(`virtualization=off`, `secure=off`), so the guest starts at **EL1** with:

* the MMU off and both caches off (AArch64 reset values),
* `DAIF` undefined — `_start` masks IRQ/FIQ/SError as its first instruction,
* `SPSel` undefined, i.e. the selected stack pointer is undefined — `_start`
  executes `msr spsel, #1` and then loads `SP_EL1` from `__stack_top`, so M1 runs
  in EL1h on a stack it owns and never on an undefined `SP_EL0`,
* `.bss`/`.data` contents undefined — `_start` zeroes `.bss`,

and nothing else running: no bootloader, no firmware stub, no other core.

`check_boot_contract` in `kernel/src/main.rs` asserts `CurrentEL == 1`,
`SPSel == 1` and `MPIDR_EL1.Aff0 == 0` — and panics (banner) if any is violated,
so a mislaunched image reports itself instead of misbehaving.

## 2. Static memory layout

All addresses are physical, fixed at link time, and asserted by
`scripts/smoke.py` on every run:

| Symbol | Address | Notes |
| --- | --- | --- |
| `__image_start` / `_start` | `0x4008_0000` | RAM base + 512 KiB, like the arm64 Linux `Image` bias |
| `.text` | `0x4008_0000` | boot asm first, then Rust |
| `.rodata` | after `.text` | strings, including both banners |
| `.data` | page-aligned after `.rodata` | (empty in M1) |
| `__bss_start`..`__bss_end` | 8-byte aligned | (empty in M1) |
| `__stack_bottom`..`__stack_top` | 64 KiB, 16-byte aligned | `NOLOAD`; `sp` starts at the top |
| `__image_end` | end of stack | must stay inside RAM |

There is no allocator, no heap, no paging structures and no stack guard page. The
image must fit below `0x4800_0000` (RAM end); the smoke check fails if any
`PT_LOAD` leaves `[0x4000_0000, 0x4800_0000)`.

## 3. Device access and ordering

* Exactly one device is touched: the PL011 UART at `0x0900_0000` (QEMU `virt`
  UART0). No GIC, no timer, no RTC, no virtio, no ACPI/DTB access.
* With the MMU off, all data accesses are Device-nGnRnE: uncached,
  non-reorderable, non-speculative. No cache maintenance is required.
* The device is reached through a **capability**, not an ambient module-level
  API: `console::Uart` is obtained exactly once by the boot trampoline
  (`Uart::claim`, crate-private), which programs the PL011 (115200 8N1, FIFOs on,
  all interrupt sources masked, divisors for the 24 MHz refclk) and hands the
  handle to the composition entry point as an argument. Composition code that
  was not given a `Uart` cannot write to the port and cannot construct one.
* Registers are accessed only through `read_volatile`/`write_volatile`, behind
  `Uart`'s private field (`crates/arch-aarch64/src/console.rs`); no code takes a
  reference to MMIO, and the base address is not exported.
* `Uart::sync` (`cpu::full_barrier`: `dsb sy` + `isb`) is executed on every path
  before shutdown. It **orders** prior MMIO writes before the machine can
  disappear; it is **not** a drain and does not wait for `FR.BUSY`/`FR.TXFE`, so
  it does not promise that bytes left the shift register. M1 does not need that
  promise on the pinned QEMU model, where a chardev write happens synchronously
  with the MMIO store and the smoke test's evidence is the bytes it reads back.
  Real hardware would need an explicit `FR.TXFE` wait before power-off; M1 has
  none, and says so.
* Transmit waits are bounded (`console::TX_SPIN_LIMIT`): if the device is wedged
  the byte is dropped instead of spinning forever, so the panic path cannot
  deadlock in the console.

## 4. Interrupts and exceptions

M1 never enables an interrupt and installs no vector table. `VBAR_EL1` is
whatever the reset state left it as, which is irrelevant only because nothing
can raise a synchronous exception that M1 must recover from. Consequence, stated
plainly: **if any exception (IRQ, FIQ, SError, or a fault) occurs, the core
takes an exception whose vector is not set up, and the machine stops making
progress.** The smoke test therefore reports a timeout in that case rather than a
pass, and it never infers success from process lifetime.

## 5. SMP

`-smp 1` is a precondition, not a supported configuration. Defensively, `_start`
reads `MPIDR_EL1.Aff0` and parks every non-zero affinity in an infinite `wfe`
loop *before* touching the stack, and `check_boot_contract` panics if the running
core is not affinity 0. M1 has no locks, no per-CPU data and no IPI path, so
running more than one core through this code is not supported even though the
park makes it unlikely to corrupt anything.

## 6. Shutdown

`psci::system_off` issues `PSCI_SYSTEM_OFF` (`0x8400_0008`) over the HVC conduit,
which is what QEMU `virt` provides to EL1 guests by default. Both the normal exit
and the panic path end there. If PSCI is unavailable or the conduit is wrong, the
call returns or traps and the code parks forever; the smoke test accepts either
outcome as long as the expected line was printed first.

## 7. Unsafe inventory

Every `unsafe` construct in M1, its precondition and its justification. The
composition crate `kernel` is `#![deny(unsafe_code)]`; all unsafe code lives in
`arch-aarch64`, next to the hardware contract it relies on.

| Location | Construct | Precondition / justification |
| --- | --- | --- |
| `crates/arch-aarch64/src/boot.s` | hand-written entry (`msr`, `mrs`, `ldr`, stores) | runs before any Rust; only touches `DAIF`, `SPSel`, `MPIDR_EL1`, `SP_EL1`, `.bss`; bounds come from linker symbols |
| `crates/arch-aarch64/src/boot.rs` | `global_asm!` | includes `boot.s` only; no other assembly is generated by M1 |
| `crates/arch-aarch64/src/boot.rs` `keruba_arch_entry` | `unsafe extern "C"` call across crates | the trusted bootstrap step: claims the `Uart`, then transfers to `extern "C" fn(Uart) -> !` under the preconditions listed on the function |
| `crates/arch-aarch64/src/emergency.rs` | `Uart::reclaim_for_emergency` | the panic path cannot receive the capability; sound because there is one PL011 at one fixed address, one core, and the device is already programmed (no FIFO reset, so bytes in flight are not discarded) |
| `cpu.rs` `mpidr_aff0` | `mrs mpidr_el1` | read-only register at EL1, no memory operand |
| `cpu.rs` `current_el` | `mrs currentel` | read-only register, no memory operand |
| `cpu.rs` `sp_sel` | `mrs spsel` | read-only register at EL1, no memory operand |
| `cpu.rs` `full_barrier` | `dsb sy` / `isb` | barrier instructions cannot fault at EL1 |
| `cpu.rs` `park` | `wfe` loop | deliberate, documented halt |
| `console.rs` `Uart::write_reg`/`read_reg` | `write_volatile`/`read_volatile` at `0x0900_0000 + off` | address is the QEMU `virt` PL011, 4-byte aligned, MMIO with the MMU off, the only mapping of that page used by M1, no Rust reference is ever created, and the handle is only obtainable through `Uart::claim`/`reclaim_for_emergency` |
| `psci.rs` `system_off` | `hvc #0` | documented HVC PSCI conduit at EL1; `x1..x3` declared clobbered; a trapping `hvc` stops the core instead of continuing |
| `kernel/src/main.rs` `keruba_kernel_main` | `#[unsafe(no_mangle)]` under `#![deny(unsafe_code)]`, with a single `#[allow(unsafe_code)]` | a linker symbol-name contract (reached from `boot.rs` as `extern "C" fn(Uart) -> !`), not an unsafe operation; no other item relaxes the lint |

The kernel crate's only way to reach hardware is the safe API of
`arch-aarch64`, and the console half of it requires the capability it was handed:
`Uart::{write_line, write_text, write_args, sync}`, plus the argument-free
`cpu::{current_el, sp_sel, mpidr_aff0}`, `psci::system_off` and `cpu::park`.

### Two deliberate ambient operations

M1 keeps these two as plain functions and records why, so they do not silently
become provider contracts as the kernel grows:

* `psci::system_off` — an unconditional, irreversible machine-wide action. It
  cannot corrupt memory and cannot be meaningfully owned, but it is ambient: any
  future component allowed to call it can power off the machine. In M1 the only
  caller is the composition root (and the emergency path); a later milestone with
  more than one component must hand out an explicit shutdown capability instead.
* `emergency::report` — unavoidable: a `#[panic_handler]` receives no arguments,
  so the capability cannot be passed to it. It is confined to
  `crates/arch-aarch64/src/emergency.rs`, does exactly one thing (banner +
  shutdown), and is not a logging facility.

## 8. Toolchain and build

* `aarch64-unknown-none-softfloat` — a stock tier-2 target whose feature set has
  `fp-armv8` and `neon` off, so LLVM emits no floating point or SIMD
  instructions anywhere, including its `memcpy`/`memset` lowering. Nothing has to
  be initialised or trapped via `CPACR_EL1`; the alternative (a custom target
  JSON) would require `-Z build-std`, i.e. a nightly compiler.
* `-C relocation-model=static`, `-C target-cpu=cortex-a72` (matches the pinned
  `-cpu`; newer CPUs run the same code), `-C linker=rust-lld`,
  `-C link-arg=--build-id=none`, `-C link-arg=-zmax-page-size=4096`
  (`.cargo/config.toml`), plus `-T kernel/linker.ld` passed by absolute path from
  `kernel/build.rs`.
* No GNU cross toolchain, no `objcopy`, no external download: `rust-lld` ships
  with rustc and consumes the ELF image directly.
* Profiles set `panic = "abort"`, `codegen-units = 1`, `incremental = false`
  (workspace `Cargo.toml`), so panics cannot unwind and the build is
  deterministic for a given compiler.
* `rust-toolchain.toml` (pinned channel + the `aarch64-unknown-none-softfloat`
  target) lives at the repository root and is owned outside this milestone.

## 9. Smoke contract

`scripts/smoke.py` (Python standard library only) is the acceptance test:

    python3 scripts/smoke.py            # both scenarios, exit code is the verdict
    python3 scripts/smoke.py --run      # interactive boot for humans
    scripts/build.sh                    # build + sha256 of the image

For each scenario it builds the image, checks the ELF (entry `0x4008_0000`, first
`PT_LOAD` at `0x4008_0000`, no `PT_INTERP`/`PT_DYNAMIC`, all `PT_LOAD`s inside
RAM), checks that the image is the build the scenario asked for, boots the
pinned command line with serial redirected to a file, and polls that file for an
**exact line**:

| Scenario | Build | Target dir | Required exact line |
| --- | --- | --- | --- |
| `banner` | `-p kernel` | `target/` | `Hello from Keruba` |
| `panic` | `-p kernel --features panic-probe` | `target/panic-probe/` | `¡AY KERUBA! kernel panic: M1 panic-path probe` |

Build isolation and evidence checking, so one scenario's binary can never be
passed off as another's:

* each scenario has its own Cargo target directory, so the probe build cannot
  overwrite the image `scripts/build.sh` reports at
  `target/aarch64-unknown-none-softfloat/release/kernel`;
* the probe string `M1 panic-path probe` is present in a probe image and absent
  from a normal one, and that is checked before booting — a probe binary is
  rejected as normal-boot evidence (it panics on purpose), and a normal image is
  rejected as panic-banner evidence.

It does not require the emulator to stay alive or to exit: the line decides, the
process state only explains a failure (`qemu exited (0)` after the banner is a
pass; `no banner` is a failure; `no banner within the timeout` is a timeout).
Every run — pass, fail or timeout — ends by `SIGTERM`ing the QEMU process group
and `SIGKILL`ing it if it survives 5 seconds, so no emulator is ever leaked.

Exit codes: `0` both lines seen, `1` failure (missing/wrong line, build error,
bad image, wrong-build evidence), `2` timeout waiting for a line, `3`
environment problem (no QEMU, or this QEMU does not implement `virt-10.0`), `4`
the script was called wrongly (bad flag, non-finite or negative `--timeout`).
`--no-build` reuses the pre-built image of each selected scenario, reading it
from that scenario's own target directory.

`--timeout` defaults to 20 s of wall clock per scenario and is an external bound
the guest does not participate in; the poll loop never sleeps past it, and a
non-finite value (NaN, infinity) is rejected outright because a NaN deadline
never expires. Timeout is the expected outcome for a wedged or exception-taking
guest, so it is reported distinctly from a wrong banner.

## 10. References

Design follows public, MIT-compatible documentation only; no Linux source is
copied.

* ARM Architecture Reference Manual, ARMv8-A: exception levels, `DAIF`,
  `MPIDR_EL1`, `CurrentEL`, `wfe`, `dsb`/`isb`, device memory attributes.
* ARM PrimeCell PL011 UART Technical Reference Manual: register map used in
  `console.rs`.
* QEMU documentation for the `virt` machine (memory map, `-kernel` loading, PSCI
  conduit) and the PSCI specification (SMC/HVC function ids).
* The Rust `aarch64-unknown-none*` target documentation, `rust-lld`, and
  `core::arch::{asm, global_asm}` documentation.
* QEMU's versioned machine-type documentation (`virt-10.0` keeps 10.0
  semantics).
