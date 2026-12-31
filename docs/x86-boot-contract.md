# Keruba x86-64 serial boot probe contract

For native Linux userspace, see [the q35 Linux profile](x86-linux.md).
The probe below remains a separate single-line boot test.

This document is normative for the **early x86-64 serial boot probe**. It
describes exactly one artifact: a bare-metal x86-64 image that QEMU boots on one
pinned machine, enters Rust in long mode, writes one line to COM1, and stops the
emulator. It is the sibling `crates/arch-x86_64/` that
[architecture.md](architecture.md) names in its M1 layout paragraph, begun in
parallel with M2 and deliberately **not** on the AArch64 critical path.

It is not milestone 5 parity, not a second kernel, and not a public ABI. It
replaces nothing: M1 remains defined by [boot-contract.md](boot-contract.md) and
the M2 entry probe by [m2-entry-contract.md](m2-entry-contract.md).

## 1. Scope and non-claims

The probe demonstrates on the pinned profile:

* QEMU's documented 64-bit `-kernel` direct loader (PVH) reaches a 32-bit
  physical entry point declared by this image;
* the image's own stub performs the 32-bit to 64-bit transition, with the entry
  mode (`CR0.PE = 1`, `CR0.PG = 0`) and handoff pointer recorded before the stub
  writes anything, and checked by composition;
* exactly `Hello from Keruba` is written to COM1 and the guest stops the
  emulator through the `isa-debug-exit` test device, so the check has both the
  line and a clean exit status as evidence.

There is **no** userspace, scheduler, interrupt handling, IDT, APIC/IOAPIC/PIC
programming, timer, driver framework, DMA/IOMMU, allocator, MMU *policy* (only
the single large page the transition requires), SMP, Linux ABI, or formal
verification. Nothing here is a claim that Keruba is a Linux replacement, is
secure, or has any proved code path. One CPU, one page, one console, one stop.

What a real x86-64 backend would need next - an IDT, an interrupt controller, a
timer, translation authority (C5) with real retirement evidence, and the C1
handoff of a checked RAM map - is out of scope and is not stubbed out here.

## 2. Pinned machine

| Item | Value | Where |
| --- | --- | --- |
| Emulator | `qemu-system-x86_64` (verified with 11.1.4) | `scripts/x86_smoke.py` |
| Machine | `pc-q35-10.0` | `MACHINE` |
| Accelerator | `-accel tcg,thread=single` (explicit; no KVM/HVF fallback, no MTTCG) | `ACCEL` |
| CPU | `qemu64-v1` (the versioned model, not the `qemu64` alias) | `CPU` |
| Cores | `-smp 1` - the only supported configuration | `SMP` |
| RAM | `-m 128` (128 MiB; the probe uses only low memory) | `RAM_MIB` |
| Image | ELF64 with a PVH note, passed with `-kernel`, built at `<target dir>/x86_64-unknown-none/release/x86-boot` | `scripts/x86_smoke.py` |
| Console | COM1, 16550-compatible, I/O port `0x3f8` | `crates/arch-x86_64/src/console.rs` |
| Stop device | `isa-debug-exit` at I/O port `0x501` | `crates/arch-x86_64/src/exit.rs` |

The QEMU *executable* is deliberately not pinned to a version or path
(`--qemu`/`$QEMU`/`PATH`); the machine type, CPU model, core count and accelerator
are.

`pc-q35-10.0` is a **versioned** machine type, not the `q35` alias: QEMU keeps
implementing it exactly as QEMU 10.0 did, so a later emulator cannot silently
change the assumptions this contract is written against (RAM below 4 GiB, ISA
COM1 at `0x3f8`, A20, the PVH option ROM, the `isa-debug-exit` device model).
`scripts/x86_smoke.py` checks the environment positively only: the QEMU
executable exists, `-M help` lists `pc-q35-10.0`, and `-device help` lists
`isa-debug-exit`. A missing element is an environment problem (exit 3) rather
than a silent substitution of different hardware. The same applies to the
`x86_64-unknown-none` target of the pinned toolchain (section 9).

`qemu64-v1` is the **versioned** name of the CPU model. Plain `qemu64` is an
alias that each machine type is allowed to remap to whatever model version it
prefers, so pinning the alias would leave the CPU model to the machine type
rather than to this contract. On `pc-q35-10.0` with QEMU 11.1.4 the two names
expand to identical models - QMP `query-cpu-model-expansion` (`type: full`)
reports 525 properties for each with no difference - so pinning the versioned
name changes no observable CPU feature here while removing the machine type's
freedom to remap it later. There is deliberately **no** separate startup
preflight (no paused guest, no QMP handshake): the scenario command line states
the pinned machine type, accelerator, CPU model, core count and RAM explicitly,
and a QEMU that refuses to start that profile prints its own error, fails the
scenario (exit 1), and has its stderr included in the report. The absence of a
probe is not a weaker check - the launch is the check, and it exercises the
loader and devices the contract is about rather than a stripped-down cousin of
them.

`-accel tcg,thread=single` states the TCG threading mode instead of leaving it
implicit. The probe has one vCPU, no synchronization primitive and no claim
about multi-threaded TCG, so "one vCPU, one TCG thread" is part of the pinned
machine, not a default this contract happens to rely on.

## 3. Entry method

### 3.1 Why PVH and not multiboot

QEMU's `-kernel` loader supports three x86 paths: a Linux bzImage, Multiboot v1,
and PVH (the x86/HVM direct boot ABI). Multiboot v1 is defined around a 32-bit
entry, and the pinned QEMU refuses a 64-bit ELF through that path with
`Cannot load x86-64 image, give a 32bit one.`; the alternative - a 32-bit Rust
target - is not the x86-64 slice this probe exists to test. QEMU's documented
64-bit direct path is PVH: the image declares a 32-bit physical entry address in
an ELF note and QEMU starts it there, which is enough for the image's own stub to
take over.

No firmware is written, shipped, or embedded by this repository. The pinned
machine's default firmware (SeaBIOS) still runs first. QEMU's `-kernel` path
loads the image with QEMU's own ELF loader (`load_elf` in
`hw/i386/x86-common.c`): it reads the ELF, loads the `PT_LOAD` segments at their
physical addresses, and requires the PVH note. The 32-bit handoff itself is then
performed by QEMU's PVH option ROM (`pvh.bin`, built from `pvh.S` and
`pvh_main.c`, shipped in the pinned QEMU installation) - the ROM performs the
handoff, it does not do the loading. That is all platform behaviour, not boot
infrastructure this project maintains, and it is listed as trusted in section
11.

### 3.2 The boot note

The image carries one ELF note (`.note.pvh`, in its own `PT_NOTE` program header;
QEMU scans program headers, not sections):

| Field | Value |
| --- | --- |
| name | `Xen` plus a NUL byte |
| type | `18` (`XEN_ELFNOTE_PHYS32_ENTRY`) |
| descriptor | one 32-bit little-endian physical address: `0x0010_0000` |

The descriptor equals `e_entry` and `_start`. Without this note QEMU raises
`Error loading uncompressed kernel without PVH ELF Note` and boots nothing;
`scripts/x86_smoke.py` re-checks the note (name, type, descriptor length and
value) before booting, so a stripped or re-linked image cannot be passed off as
this artifact.

### 3.3 What the loader guarantees, and what the image does not trust

The PVH ABI (`docs/misc/pvh.pandoc` in the Xen tree) specifies the machine state
at the 32-bit entry point:

* `%ebx` holds the physical address of the PVH `start_info` structure;
* `CR0.PE` is set and every other writeable `CR0` bit is clear, so paging is
  off; `CR4` is all clear;
* `CS` is a 32-bit read/execute segment with base 0 and limit `0xFFFF_FFFF`,
  and `DS`/`ES`/`SS` are 32-bit read/write segments with the same base and
  limit - the *selector values* are unspecified; `TR` is an active 32-bit TSS
  (base 0, limit `0x67`) with an unspecified selector;
* `EFLAGS` has VM, IF and TF clear; its other bits, every other processor
  register and `.bss` contents are unspecified.

This image records `CR0` and `%ebx` before touching any control register, so
composition checks `CR0.PE = 1` and `CR0.PG = 0` afterwards instead of assuming
them. The stub executes `cli` and `cld` anyway: the ABI does not specify `DF`,
and re-clearing `IF` costs nothing. The pinned QEMU ROM (`pvh.S`) happens to
load selectors `0x08`/`0x10` and to execute `CLI`, but no exact selector value is
relied on here.

The PVH option ROM also leaves the entry address in `%ecx`; that is an
implementation detail of the ROM, is not ABI, and is never read here. QEMU keeps
the loaded segments as ROM blobs that are re-applied at reset, and it models no
cache attributes; both are properties of the pinned emulator, trusted for this
slice and neither relied on nor tested.

The flatness the stub uses before the far jump is the ABI's, not an accident of
the pinned ROM: execution runs on the cached `CS`, `rep stosb` writes through
`ES`, and `lgdt` reads through `DS`, all of which the ABI guarantees with base 0
and limit `0xFFFF_FFFF`. No selector value is read or reused, and `LGDT` does not
invalidate the cached descriptors - the cache changes only with the far jump
(which reloads `CS`) and the explicit segment reloads that follow. The page
tables are preloaded in `.data`; their physical address goes into `CR3` as an
immediate, so the stub performs no page-table stores.

The stub's response, in order, before it writes any control register:

1. `cli`, `cld` (`IF` is already clear per the ABI; `DF` is unspecified).
2. Record `CR0` in `%esi` and `%ebx` in `%ebp`, so composition can check the
   documented entry mode afterwards instead of assuming it: `check_boot_contract`
   asserts `CR0.PE = 1`, `CR0.PG = 0`, and that the recorded `start_info` pointer
   is non-null and 4-byte aligned. The structure itself is **not read**: this
   probe claims nothing about the memory map, the command line, or RAM.
3. Zero `[__bss_start, __bss_end)` with `rep stosb` - RAM contents are not
   guaranteed by anyone, and the page tables live in `.data`, not `.bss`, so the
   zeroing loop cannot erase them.
4. Load `CR3` with the static page tables in `.data`.
5. Set `CR4.PAE`, then `EFER.LME`, then load the image's own GDT, then set
   `CR0.PG` (which enters IA-32e mode because `EFER.LME` is already set), and
   far-jump through selector `0x08` into 64-bit code, where `DS`/`ES`/`SS`/`FS`/
   `GS` are reloaded from the image's own GDT. The loader's cached descriptors
   serve only the 32-bit steps above; after the reload no selector value from
   the loader is in use and none of its GDT is reused.
6. Install the image's 64 KiB stack, then call
   `extern "C" fn keruba_arch_entry(start_info: u32, entry_cr0: u32) -> !` with
   `%edi`/`%esi`.

No other loader input is consumed. There is no multiboot header, no memory-map
parsing, no E820/ACPI walk, and no command line.

### 3.4 Control-register sequence and its trust

The sequence (PAE before LME, LME before `CR0.PG`, `LGDT` before the far jump) is
the one the Intel SDM prescribes for entering IA-32e mode from protected mode. It
is assembly, it is trusted, and it is inventoried in section 8. What is *checked*
is the result: composition asserts `CR0.PE`, `CR0.PG`, `CR4.PAE`, `EFER.LME` and
`EFER.LMA` are all set, that CPUID reports 64-bit support, and that `RFLAGS.IF`
is clear. A mislaunched or miscompiled image therefore reports itself through the
panic banner instead of running with a false assumption.

## 4. Static memory layout

All addresses are physical, fixed at link time, and asserted by
`scripts/x86_smoke.py` on every run:

| Symbol | Address | Notes |
| --- | --- | --- |
| `__image_start` / `_start` / `e_entry` | `0x0010_0000` | 1 MiB, the conventional direct-load address |
| `.text` | `0x0010_0000` | boot stub first, then Rust |
| `.note.pvh` | after `.text` | own `PT_NOTE` segment |
| `.rodata` | after the note | strings, including both banners |
| `.data` | page-aligned | GDT and the three static page-table pages |
| `__bss_start`..`__bss_end` | 8-byte aligned | `NOLOAD`; zeroed by the stub |
| `__stack_bottom`..`__stack_top` | 64 KiB, 16-byte aligned | `NOLOAD`; `%rsp` starts at the top |
| `__image_end` | end of stack | link-time `ASSERT(__image_end <= 0x0020_0000)` |

There is no allocator, no heap, no guard page and no other memory use.

### 4.1 The one mapped page

The page tables are static and fully initialised in `.data` (they are loaded from
the file, not built at runtime):

* `PML4[0]` -> `PDPT`, `PDPT[0]` -> `PD` (present, writable);
* `PD[0]` = `0x0000_0000_0000_0083`: one 2 MiB large page covering
  `[0x0000_0000, 0x0020_0000)` with `P | RW | PS`;
* every other entry is not present.

The image, its `.bss` and its stack all lie inside that window; COM1 is port I/O
in a separate address space and is not mapped at all. That single page is
identity mapped, supervisor-only, **writable and
executable**: the probe makes no W^X, isolation, or translation-authority claim,
and it deliberately maps nothing else - no other RAM, no device MMIO, no user
pages. Widening the map is a C5 decision with its own contract, not a boot
detail.

## 5. Device access and ordering

x86-64 has three address classes: RAM, MMIO, and the 16-bit **port I/O** space
reached with `in`/`out`. The probe's devices are both port I/O. Under C7 a fixed
bootstrap device may be touched privately; port I/O is a class of its own and
this crate is its only user. No general port or MMIO authority is exposed, and no
composed component receives a device handle other than the console capability.

* **COM1**, 16550-compatible, at `0x3f8` (QEMU `pc-q35` ISA serial, IRQ 4 - never
  unmasked). Programmed by `Uart::claim` in `console.rs`: interrupt sources
  masked, divisor 1 (115200 from the traditional 1.8432 MHz reference), 8N1,
  FIFOs enabled and cleared, DTR/RTS asserted. Transmit waits (bounded by
  `TX_SPIN_LIMIT`) for `LSR.THRE`; the byte is dropped rather than spinning
  forever if the device is wedged.
* `Uart::sync` waits (bounded) for `LSR.TEMT`, which on a real 16550 means the
  holding and shift registers are empty, and orders the exit request after the
  bytes in program order. It is not a proof of drain on the pinned QEMU model (the
  chardev write accompanies the port write) and no hardware claim is made.
* **`isa-debug-exit`**, a QEMU test device on I/O port `0x501`, supplied by this
  probe's own command line (`-device isa-debug-exit,iobase=0x501,iosize=0x4`). A
  **byte** write makes QEMU exit with status `(byte << 1) | 1`; the probe writes
  `0x10` on success (status 33) and `0x11` on the panic path (status 35). Write
  width is part of the contract. If the device is absent, the write is ignored and
  the CPU parks in `cli; hlt`: the probe then has marker-only evidence, and
  `scripts/x86_smoke.py` **fails** because it requires the status.

Not touched, and therefore also not claimed: PCI configuration space, ACPI
tables, the 8259 PIC, local/IO APICs, PIT, HPET, RTC, USB, any MMIO window, any
network or block device. Nothing in the image issues DMA. The firmware that ran
before the handoff (sections 3.1 and 11) is not this image's code.

## 6. Interrupts, exceptions and SMP

The probe runs with maskable interrupts masked for its whole lifetime: the stub
`cli`s at entry and composition asserts `RFLAGS.IF = 0`. It installs **no IDT**,
so the IDTR stays whatever the platform left behind (a trust accepted in section
11), and the image defines no handler in either execution mode. Maskable
interrupts are therefore covered by the flag alone; the remaining case is a
*delivered* exception.

Before the mode transition (`CR0.PG = 0`, 32-bit protected mode) an exception - a
fault, an `int` instruction, or an NMI, which `cli` cannot mask - is dispatched
through that stale IDTR as a 32-bit protected-mode gate, against the probe's own
GDT, stack and the control state the stub has already changed. After the
transition the same dispatch happens in long mode, against the probe's new page
tables, GDT and 64-bit stack. Neither is a path this image defines, so the
contract promises no particular outcome: the observed one is a triple fault, and
with `-no-reboot` QEMU then exits with a status that is not the scenario's, so
the smoke test reports a failure - never a pass. A guest that wedges instead is
also not evidence: it shows up as a timeout (exit status 2), which is a failure
too. There is no recovery path, by design: nothing here can quarantine partial
state, which is exactly what C2 requires before a faulted core resumes.

`-smp 1` is a precondition, not a supported configuration. The image never sends
INIT/SIPI and never starts an application processor, so no other CPU ever executes
this code; there are no locks, no per-CPU data and no IPI path. On x86 the APs
stay in the platform's wait-for-SIPI state precisely because this image never
pokes them, unlike the AArch64 stub which parks affinities defensively.

## 7. Shutdown

Both paths end at `exit::qemu_exit`: a byte write to `isa-debug-exit` (status 33
normally, 35 on panic) and, if that write has no effect, `cli; hlt` forever. The
guest cannot architecturally power off an x86 machine, and this probe does not
try: ACPI shutdown would mean parsing firmware tables, which is boot
infrastructure this slice refuses to build. The emulator's exit status is the
stop evidence, and the smoke test treats "line seen, wrong or missing exit" as
failure rather than success.

## 8. Unsafe inventory

Every `unsafe` construct, its precondition and its justification. The composition
crate `kernel` is `#![deny(unsafe_code)]`; all unsafe code lives in
`arch-x86-64`, next to the hardware contract it relies on.

| Location | Construct | Precondition / justification |
| --- | --- | --- |
| `crates/arch-x86_64/src/boot.s` | hand-written 32-bit entry, mode transition, GDT, far jump | runs before any Rust; touches `CR0`/`CR3`/`CR4`/`EFER`, `LGDT`, `DS`/`ES`/`SS`/`FS`/`GS`, `%rsp` and `.bss`; bounds come from linker symbols; reached once, on the single CPU, from the PVH handoff |
| `crates/arch-x86_64/src/boot.rs` | `global_asm!` | includes `boot.s` only; no other assembly is generated |
| `boot.rs` `keruba_arch_entry` | `unsafe extern "C"` call across crates | the trusted bootstrap step: claims the `Uart`, then transfers to `extern "C" fn(BootFacts, Uart) -> !` under the preconditions listed on that function |
| `console.rs` `out_port`/`in_port` | `out`/`in` at COM1 offsets | fixed 16550 register map, one device, one CPU, interrupts masked, no reference is ever taken to a port; the handle is only obtainable through `Uart::claim`/`reclaim_for_emergency` |
| `cpu.rs` `cr0`/`cr3`/`cr4`/`efer` | `mov ..., %cr*`, `rdmsr` | read-only control/MSR reads at ring 0; no side effects, no memory operand |
| `cpu.rs` `interrupts_enabled` | `pushfq`/`pop` | round-trips `RFLAGS` on the boot stack, which is valid by construction |
| `cpu.rs` `long_mode_supported` | `cpuid` | pure architectural query, available at ring 0 |
| `cpu.rs` `park` | `cli`/`hlt` loop | deliberate, documented halt with interrupts masked |
| `exit.rs` `qemu_exit` | `out` at `0x501` | the pinned profile's test device; an unclaimed port ignores the write, in which case the CPU parks |
| `emergency.rs` `Uart::reclaim_for_emergency` | re-claim of the console | the panic path cannot receive the capability; sound because there is one COM1 at one fixed port, one CPU, and the device is already programmed (no FIFO reset, so bytes in flight are not discarded) |
| `kernel/src/x86_boot/probe.rs` `keruba_kernel_main` | `#[unsafe(no_mangle)]` under `#![deny(unsafe_code)]`, with a single `#[allow(unsafe_code)]` | a linker symbol-name contract (reached from `boot.rs` as `extern "C" fn(BootFacts, Uart) -> !`), not an unsafe operation; no other item relaxes the lint |

The kernel crate's only way to reach hardware is the safe API of `arch-x86-64`:
`Uart::{write_text, write_line, write_args, sync}`, the argument-free
`cpu::{cr0, cr3, cr4, efer, in_long_mode, interrupts_enabled,
long_mode_supported, park}` probe functions, and `exit::qemu_exit`.

### Two deliberate ambient operations

These mirror the AArch64 M1 decisions and are recorded so they do not silently
become provider contracts:

* `exit::qemu_exit` - an unconditional, irreversible, machine-wide action that
  takes no authority argument. In this profile the only callers are the
  composition root and the emergency path; a later milestone with more than one
  component must hand out an explicit shutdown capability instead.
* `emergency::report` - unavoidable: a `#[panic_handler]` receives no arguments,
  so the capability cannot be passed to it. It is confined to
  `crates/arch-x86_64/src/emergency.rs`, does exactly one thing (banner + stop),
  and is not a logging facility.

## 9. Toolchain and build

* Rust **1.100.1** (pinned by the root `rust-toolchain.toml`), target
  `x86_64-unknown-none` - a stock tier-2 bare-metal target with soft-float in its
  feature set. The target is deliberately **not** in the root
  `rust-toolchain.toml` target list: an AArch64 checkout should not download a
  target that only this optional slice builds. It is an explicit opt-in, added
  once per machine with `rustup target add x86_64-unknown-none` (inside this
  repository that resolves to the pinned 1.100.1). `scripts/x86_smoke.py` asks
  the compiler it would build with (the next bullet) for `--print sysroot`, and
  reports a target missing from that sysroot as an environment problem (exit 3)
  naming that command, instead of letting it surface as a `can't find crate for
  \`core\`` build error. The `rustlib` directory it stats is under the sysroot
  the compiler reports, so the target is looked for in the toolchain that will
  build these images rather than in whichever `rustc` `PATH` happens to select,
  and a query that cannot be answered at all is the same environment problem
  rather than a missing-target claim. Nothing about the AArch64 target changed.
* `scripts/x86_smoke.py` refuses to run on an unpinned toolchain. It reads
  `channel` from the root `rust-toolchain.toml` and compares it with what `rustc
  --version` and `cargo --version` report, exiting `5` with both the observed and
  the expected version when they differ (or when either command cannot be run at
  all). Bare `cargo` and `rustc` from `PATH` are rustup shims that honour that
  file, but a foreign toolchain installed earlier on `PATH` bypasses the pin
  silently, and nothing else in the evidence would show it. The script does not
  try to fix `PATH`; it declines to build these images with a compiler this
  contract does not name. It compares reported versions only, so it is not proof
  of which binary answered. Those shims resolve `rust-toolchain.toml` from the
  process working directory, so the script runs every `rustc`, `cargo` and
  `llvm-objdump` call with the repository root as its cwd; invoking it by
  absolute path from another directory compares the pin the builds use rather
  than whatever that other directory resolves to. The check is not conditional
  on building: `--no-build` runs it too, because the image checks ask that
  compiler for `--print target-libdir` and disassemble the image with the
  `llvm-objdump` installed beside it, which puts an unpinned compiler into the
  evidence even when nothing is compiled.
* The compiler the check probes is the compiler cargo would run, and a compiler
  it cannot identify is refused rather than assumed. `RUSTC` and its config
  spelling `CARGO_BUILD_RUSTC` take precedence over `PATH` for cargo, so when
  either is set the script probes that executable and names the variable in the
  message; a set `RUSTC_WRAPPER`, `RUSTC_WORKSPACE_WRAPPER` or
  `CARGO_BUILD_RUSTC_WRAPPER` is a refusal (exit `5`, naming the variable and its
  value), not a pass, because a wrapper chooses or wraps the compiler itself and
  its own `--version` is not the compiler's version. Every later toolchain query
  reuses that one choice - the sysroot for the target check, and the target
  libdir the disassembler is found from - so a `RUSTC` override cannot be
  pin-checked while a different compiler answers the probes that follow.
  Declining is the honest answer there: passing on trust would let a build this
  contract cannot attribute produce the evidence. The guard reads reported
  versions only and cannot see a `build.rustc` or `build.rustc-wrapper` set in a
  Cargo config file, so it is not proof of which binary answered.
* That selection rule is shared, not copied. `scripts/rust_tools.py` holds the
  probe order (`RUSTC`, `CARGO_BUILD_RUSTC`, then `PATH`), the stdout-only rule
  and the target-libdir lookup. The AArch64 smokes (`scripts/smoke.py`,
  `scripts/entry_smoke.py`, `scripts/m3_el0_smoke.py` and
  `crates/frame-pool/frame_smoke.py`) take the compiler they print a version for
  from it, and their LLVM tools where they use one: `entry_smoke.py` and
  `crates/frame-pool/frame_smoke.py` disassemble with `llvm-objdump`,
  `m3_el0_smoke.py` reads symbols with `llvm-nm` and disassembles with
  `llvm-objdump`, and `scripts/smoke.py` derives no LLVM tool at all. Those
  scripts do **not** check that compiler against `rust-toolchain.toml`: the pin
  guard described in this section is `scripts/x86_smoke.py`'s alone, and no
  other smoke's evidence names a compiler version. They do share the refusal of
  an unidentified compiler: a set `RUSTC_WRAPPER`, `RUSTC_WORKSPACE_WRAPPER` or
  `CARGO_BUILD_RUSTC_WRAPPER` is `wrapper_problem` in that module, the three
  `scripts/` smokes exit `3` with the variable and its value when it is set, and
  the target-libdir lookup refuses before it will locate a tool, so none of them
  can fall back to a compiler that cannot be attributed. That shared rule has
  its own host tests, `python3 scripts/rust_tools_test.py`: the probe order, the
  stdout-only version rule, the wrapper refusal before any lookup, and the
  compiler attribution carried by a failed tool run. The M2b activation audit is
  the deliberate exception - `scripts/m2b_activation_static.py` and its build
  script pin the `rustc` on `PATH` and refuse `RUSTC` and the wrappers with exit
  `3`, because the image they audit is the one that build script compiled; see
  `kernel/m2b-activation/README.md`.
* Only a line that actually looks like a version counts. The script reads the
  version from the `<tool> <version> ...` line of the command's **stdout** and
  keeps stderr separate, because rustup announces its own work (`info: syncing
  channel updates for '1.100.1-...'`) while it installs a channel: a first run on
  a fresh clone would otherwise be refused with that notice quoted as the
  compiler's version. Any other line is treated as noise, reported as the reason
  a version could not be read and never used as the answer.
* `.cargo/config.toml` sets, for this target only: `linker=rust-lld`,
  `relocation-model=static` (the boot stub loads absolute physical addresses),
  `target-cpu=x86-64` (the architecture baseline: SSE2, no AVX; matches the
  `qemu64-v1` CPU model), `--build-id=none`, `-zmax-page-size=4096`.
* `kernel/build.rs` selects `kernel/linker-x86_64.ld` from `CARGO_CFG_TARGET_ARCH`;
  the AArch64 script is untouched and still selected for AArch64. The x86-64 bin
  only has `arch-x86_64` in scope, the AArch64 image only `arch-aarch64`; neither
  can be composed with the other's hardware code by accident.
* No GNU cross toolchain, no `objcopy`, no external download: `rust-lld` ships
  with rustc and consumes the ELF directly.
* Workspace profiles keep `panic = "abort"`, `codegen-units = 1`,
  `incremental = false`, so panics cannot unwind and the build is deterministic
  for a given compiler.
* The M1 workspace build keeps working, which the new member and bin could
  otherwise break silently: `crates/arch-x86_64` is `#![cfg(target_arch =
  "x86_64")]`, so on any other target it compiles to an empty rlib rather than
  carrying x86-only code into an AArch64 build; the `x86-boot` bin is a dispatch
  file (`probe` for x86-64, `other_arch` for anything else). Building that bin
  for AArch64 - which `--all-features` does - links a deliberate stub that only
  panics with `x86-boot is an x86-64 artifact; this image was built for another
  architecture`; it defines no `_start` (the AArch64 image owns that symbol) and
  is not part of any image. `scripts/x86_smoke.py` builds the workspace three
  ways as a regression check, so breaking it fails this slice rather than the
  next AArch64 build (see section 10 for the exact commands and for how a crate
  declares that its image links only in release).
* The image contains **no floating-point or SIMD instruction**: the target is
  soft-float and the stub never enables SSE state (`CR4.OSFXSR` stays 0), so
  `scripts/x86_smoke.py` disassembles the image with the pinned LLVM tools and
  rejects any vector/FPU instruction. This is a codegen observation, not a proof
  about the compiler.

## 10. Smoke contract

`scripts/x86_smoke.py` (Python standard library only) is the acceptance test and
the exact independently runnable check:

    python3 scripts/x86_smoke.py             # both scenarios, exit code is the verdict
    python3 scripts/x86_smoke.py --run       # interactive boot for humans
    python3 scripts/x86_smoke.py --scenario banner --no-build

| Scenario | Build | Target dir | Required serial records, in order | Required QEMU exit status |
| --- | --- | --- | --- | --- |
| `banner` | `--features x86-boot` | `target/x86-banner/` | `Hello from Keruba` | 33 |
| `panic` | `--features x86-boot,panic-probe` | `target/x86-panic-probe/` | `Hello from Keruba`, then `¡AY KERUBA! kernel panic: x86-64 boot panic-path probe` | 35 |

Both are built with `cargo build --release --locked --offline --target
x86_64-unknown-none -p kernel --bin x86-boot --features ...`, always with
`CARGO_TARGET_DIR` set to that scenario's own directory. The variable is set
unconditionally, never inherited, so an exported `CARGO_TARGET_DIR` cannot move
the artifact away from the path the script verifies. The script writes nothing at
an inherited path and deletes nothing anywhere; that property is checked by a
developer test rather than by fixture directories inside the run, for example
`CARGO_TARGET_DIR=/tmp/x86-unrelated python3 scripts/x86_smoke.py`, which must
pass and leave `/tmp/x86-unrelated` untouched.

Before it builds or disassembles anything - `--no-build` included - the script
requires the compiler it would use (`rustc` on `PATH`, or the executable
`RUSTC` / `CARGO_BUILD_RUSTC` names) and `cargo` to report exactly the version
pinned in `rust-toolchain.toml`. It exits `5`, naming the observed and the
expected version or the variable it could not confirm, otherwise (section 9), so
a foreign toolchain earlier on `PATH`, a compiler override or a compiler wrapper
cannot build these images or contribute to their evidence unnoticed.

Before the scenarios, the script builds the whole workspace for the default M1
target three times, each `--target aarch64-unknown-none-softfloat --locked
--offline` into `target/x86-workspace-check/`, because the workspace member and
bin this slice adds are otherwise never built by any AArch64 check:

| Build | Why that profile |
| --- | --- |
| `--workspace` | the plain dev-profile build a developer runs from the root; no feature selects an image, so this compiles the libraries |
| `--workspace --all-features --exclude <release-only crates>` | dev-profile links of every bin that can link unoptimized |
| `--workspace --all-features --release` | every bin, release-only images included, in the profile the project actually links |

`<release-only crates>` is not a list kept in the script. A crate whose
`linker.ld` pins exact LOAD addresses and region sizes links only when optimized,
so it declares that in its own manifest:

    [package.metadata.keruba]
    release-only = true

`scripts/x86_smoke.py` runs `cargo metadata --no-deps --format-version 1 --locked
--offline`, prints the names it found, and passes one `--exclude` for each to the
unoptimized bin build. The declaration travels with the crate's own commit, so
the exclusion cannot go stale and the order the crates and this script land in
does not matter: a crate is excluded as soon as a build sees its declaration.
Declaring it is still the crate's own obligation - a crate whose `linker.ld` pins
region sizes and which lands without the declaration fails this dev-profile build
until it adds one - so this derives the exclusion rather than removing the need
for the declaration. A key spelled differently only in case or in `_` versus `-`
is accepted, so a near miss cannot silently drop the exclusion.

Declaring `release-only` is only for fixed region budgets, never to hide a
compile or link error: removing the declaration from a crate makes that crate's
unoptimized link fail here again, and that reproduction is how the derivation is
shown to be doing real work. For the M3 EL0 probe the failure is its dev-profile
text and bss against the RX and BSS budgets, and rodata against RO once its
`wrong-site` feature is selected; the M2b frame probe overflows its own RX budget
the same way. Every script that builds one of them, `scripts/m3_el0_smoke.py`
included, uses `--release`. The release build above still covers every bin, so a
broken layout fails here too, and a failure is reported as a workspace defect
rather than attributed to this slice.

Before booting, each image is checked for: ELF64, `ET_EXEC`, `EM_X86_64`,
`e_entry == 0x0010_0000`, `e_phentsize` of the ELF64 program-header size, a
program-header table and every segment's file range inside the file, an
executable `PT_LOAD` containing the entry, `p_paddr == p_vaddr` on every
`PT_LOAD` (the boot stub identity maps physical memory), no
`PT_INTERP`/`PT_DYNAMIC`, every `PT_LOAD` inside `[0x0010_0000, 0x0020_0000)`, a
well-formed PVH note whose 32-bit entry equals `e_entry` (note headers and
payloads bounds-checked against their segment), the presence or absence of the
probe marker (`x86-64 boot panic-path probe`), and the absence of
floating-point/SIMD instructions.

Each scenario has its own Cargo target directory, so a probe build cannot
overwrite - or be accepted as - the normal image. Each *run* also writes into a
fresh `target/x86-smoke/run-XXXX/` directory, so a log from an earlier run can
never be read as this run's evidence.

While a scenario runs the script does not read the serial log at all: it waits for
QEMU to stop (or for `--timeout`, then `SIGTERM`s the QEMU process group and
`SIGKILL`s it if it survives 5 seconds, so no emulator is leaked), and only then
reads the log **once** and decides. The guest has written everything it ever will
by that point, so no read/poll race can lose its last line, and the verdict and
the reported lines describe the same bytes.

A scenario passes only when the scenario's exit status, the required records in
order, *and* a log ending on a record boundary (newline-terminated, no half
written last line) are all observed; a match against a partially written line is
not evidence, and only complete lines are matched at all. QEMU being killed,
exiting with the wrong status, or not stopping within `--timeout` is a failure;
the timeout is an external bound the guest does not participate in.

Exit codes: `0` both scenarios passed, `1` failure (missing/wrong/partial line,
wrong exit status, build error, bad image, wrong-build evidence, QEMU refusing to
launch the pinned profile, or a broken default-target workspace build), `2`
timeout, `3` environment problem (no QEMU, this QEMU does not list
`pc-q35-10.0` or `isa-debug-exit`, the pinned toolchain has no
`x86_64-unknown-none` target or cannot report its own sysroot or target libdir,
or its `llvm-objdump` cannot disassemble the image; the summary then says
`FAIL (environment problem)` rather than plain `FAIL`), `4` the script was
called wrongly (bad flag, non-finite or negative `--timeout`), `5` the `rustc`
or `cargo` that would build does not report the pinned version, or a compiler
override or wrapper leaves the compiler unconfirmed (section 9). A QEMU that
cannot start the pinned profile is *not* an environment problem the script tries
to diagnose in advance: it exits the scenario with a failure and its own stderr
in the report.

What the run proves, precisely: on the pinned QEMU machine and CPU under TCG, the
whole chain from QEMU's ELF/PVH loader through the image's mode transition to the
Rust composition entry works, the recorded entry state matches section 3.3, the
exact line reaches COM1, and the guest stops the emulator with its own status. It
proves nothing about silicon, other QEMU machines, or any code path the probe does
not execute.

## 11. Trust and evidence

This probe is **tested, not verified**. Its inventory entry is `X86-BOOT-PROBE`
with status `specified_unverified`; the smoke run is evidence, not proof.
Accepted and trusted, with no in-repo proof:

* QEMU's `-kernel` ELF loader, its PVH option ROM (`pvh.bin`), the `pc-q35-10.0`
  machine model, the `qemu64-v1` CPU model, single-threaded TCG execution, the
  16550 model, chardev ordering, and `isa-debug-exit` semantics;
* the firmware that runs before the handoff (SeaBIOS on this machine type) and
  the platform state it leaves behind, including the IDTR the probe never
  replaces, and the exact selector values and `CLI` that its PVH ROM happens to
  use (the stub relies only on the ABI's flat *cached* descriptors, section
  3.3);
* rustc/LLVM code generation, `rust-lld` layout, and the assembler's handling of
  `boot.s`;
* the correctness of the Intel-documented control-register sequence that `boot.s`
  implements.

Explicitly not claimed: that any of the above is specified in a machine-checkable
way, that the mapping is safe against anything (it is RWX and supervisor-only),
that the console cannot drop bytes, that `start_info` describes real RAM, or that
the image would behave the same on another machine, CPU, accelerator, or QEMU
version.

## 12. Composition boundary

`kernel/src/x86_boot/probe.rs` (the x86-64 arm of the `x86-boot` bin's dispatch)
cannot name a port, register, page-table address or function pointer it was not
handed. It receives `Uart` and the recorded `BootFacts`, checks the documented
entry contract, prints, and stops. This is the
same capability discipline as the AArch64 M1 image and is the reason the x86-64
backend is a sibling crate rather than a `cfg`-split inside `arch-aarch64`.

## 13. References

Design follows public, MIT-compatible documentation only; no Linux source is
copied and no QEMU source is vendored.

* QEMU documentation for x86 system emulation, the `-kernel` loader, PVH direct
  boot, versioned machine types (`pc-q35-10.0` keeps 10.0 semantics), and the
  `isa-debug-exit` test device as reported by the pinned QEMU's own `-device help`
  and `-M help` output.
* The PVH / x86 HVM direct boot ABI, `docs/misc/pvh.pandoc` in the Xen tree: the
  `Xen` ELF note, its `XEN_ELFNOTE_PHYS32_ENTRY` type, and the documented entry
  state - 32-bit protected mode with paging off, flat cached `CS`/`DS`/`ES`/`SS`
  with unspecified selectors, `EFLAGS` VM/IF/TF clear, `%ebx` carrying
  `start_info`.
* ELF gABI note-section format (namesz/descsz/type/name/desc, 4-byte padding).
* Intel 64 and IA-32 Architectures Software Developer's Manual: IA-32e mode entry
  (`CR0.PG`, `CR4.PAE`, `IA32_EFER.LME/LMA`), GDT descriptors, `in`/`out` port I/O,
  `CPUID.8000_0001H:EDX.LM`, `RFLAGS`, `HLT`.
* 16550 UART datasheet register map (IER/LCR/FCR/MCR/LSR, DLL/DLM, THRE/TEMT).
* The Rust `x86_64-unknown-none` target documentation, `rust-lld`, and
  `core::arch::{asm, global_asm}` documentation.