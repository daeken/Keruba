# Keruba M3 fixture-entry-stop probe

This document is the normative contract for the first Keruba slice that executes
the M3 decision-case fixture's own bytes: a separate opt-in image that places
the frozen 400-byte init fixture at its planned EL0 addresses, enters it once
with the projected `PC`/`SP`/`SPSR` and a zeroed general-register file, and
stops fail-closed at the fixture's own first `svc #0`, which it never services.
The same crate also has a second, opt-in family of builds that serve that
`svc` and return to EL0 once; its contract is [the syscall-service
slice](m3-syscall-service.md), and every claim in this document is about the
seven stop builds. This is the text `scripts/m3_fixture_smoke.py` checks for
those seven scenarios and the scope the verification inventory records as
`M3-FIXTURE-PROBE`.

The fixture is the exact 400-byte file the Linux oracle booted
(`docs/linux-compatibility.md`, `memory/linux-oracle-boot.md`), committed
byte-identically at `kernel/m3-fixture-probe/fixture/fixture`. The probe embeds
the fixture's loaded span, not the fixture file: `scripts/m3_fixture_package.py`
reads the fixture, admits it against its pinned digest and sole `PT_LOAD`, and
generates the two 4 KiB pages the image carries.

## 1. Scope and non-claims

The probe does exactly this, on the pinned QEMU machine only:

1. Checks the boot state the M1 trampoline promises: EL1h, all of DAIF masked,
affinity 0, `SCTLR_EL1.M` clear, and `ID_AA64MMFR0_EL1.TGran4` reading `0b0000`
(the encoding that states the 4 KiB granule is supported; `0b1111` says it is
not, so the field is required to be zero rather than non-zero).
2. Keeps the whole boot `SCTLR_EL1` value in `M3FP_BOOT_SCTLR` for the refusal
banner, then copies the generated code page and stack page from their named
`#[used]` symbols into two 4 KiB-aligned `.bss` frames while every access is
still Device-nGnRnE, so no cache can make the copy stale.
3. Builds five fixed page tables in `.bss` and verifies every store by reading
it back: an identity map of the image's own pages plus 2 MiB blocks covering
`0x4020_0000..0x4800_0000`, one 2 MiB Device block for the PL011, and one user
region whose mapped pages are the code frame at `0x40_0000` and the stack frame
at `0x42_0000`; `0x41_0000` stays invalid.
4. Installs the vector table, checks all sixteen exported slot labels against
their architectural offsets, writes `VBAR_EL1` and reads it back.
5. Enables the translation regime in the reviewed assembly (ordered `DSB SY;
TLBI VMALLE1; DSB SY; ISB` before the system-register writes and again after
`SCTLR_EL1.M`), reads `MAIR_EL1`, `TCR_EL1`, `TTBR0_EL1`, `TTBR1_EL1` and
`SCTLR_EL1` back, and then checks the regime the tables actually installed:
the two mapped user entries only, the code entry with `UXN` clear and `AP[1]`
set, the stack entry with `UXN` set, `L3_USER[1]` invalid, and every identity
page EL1-only and execute-never.
6. Reads both user pages back through their user virtual addresses and compares
all 4096 bytes to the same source symbols, and requires the entry word and the
first `svc` word explicitly.
7. Prints three pre-entry evidence lines and enters EL0 once through the
self-checking transition leaf: `ELR_EL1 = 0x400078`, the scenario's `SP_EL0` and
`SPSR_EL1`, all three read back and compared, every general register zeroed,
`IC IALLU; DSB SY; ISB; ERET`.
8. Stops at the fixture's first `svc` in the lower-EL AArch64 synchronous slot.
The route saves a full protected frame on SP_EL1, and the Rust stop compares the
nine captured fields plus the installed `SPSR_EL1`/`SP_EL0` against the gate
vector built from the fixture, prints one banner line and powers the machine off
through PSCI. In these seven builds there is no syscall decoding, no service,
no second entry and no return to EL0; the serving family is the separate
contract linked above.

Seven builds are exercised, each with its own pinned outcome: one frozen
fixture that must be admitted, and six discriminators that must each be refused
on exactly the captured vector they were built to produce (§8).

It does **not** claim, and must not be read as claiming:

- any proof: every table value, instruction and system-register write is
  reviewed code, not a verified function (`M3-FIXTURE-PROBE` is
  `specified_unverified`);
- the real materialisation and entry path: the two pages are probe statics in
  `.bss`, not C1/C4-C7 admitted frames, not a live user-memory lease, not a
  scoped copy, not a seal and not a checked entry authority. The design texts
  for that path (`M3-MATERIALIZE-ONLY.md`, `M3-ENTRY-PROJECTION.md`) are held
  and are not implemented here;
- the structural admission or plan the fixture describes: the fixture is
  admitted only as bytes (length, digest, its sole `PT_LOAD` span and its
  entry), not through the planner's `inspect()` and not as the plan it encodes;
- any Linux compatibility: nothing decodes a syscall, models a syscall table,
  loads an ELF, delivers a signal, or implements any ABI. The fixture is inert
  bytes that happen to be Linux's init program;
- a general EL0 facility, a second process, a scheduler, an allocator, user
  memory ownership, or isolation between EL0 programs (there is only one);
- capture, paused execution, or any M2b mechanism;
- behavior on silicon, cache-coherent or otherwise, or on any QEMU machine
  other than the pinned one;
- that the kernel half of the address space stays private from EL0 beyond the
  descriptor permissions written here (`PXN`/`UXN`, `AP`, `WXN`);
- that any unadmitted exception other than the six exercised discriminators is
  contained: every other slot is a terminal stop, which the runner sees as a
  non-expected line, and nothing more.

## 2. Pinned profile

| Item | Value |
| --- | --- |
| Emulator | `qemu-system-aarch64` 11.1.4 (the runner refuses any other release) |
| Machine | `-M virt-10.0,gic-version=3,virtualization=off,secure=off` |
| Accelerator | `-accel tcg,thread=single` |
| CPU / topology | `-cpu cortex-a72 -smp 1` |
| Memory | `-m 128` (RAM at `0x4000_0000`, 128 MiB) |
| Serial | PL011 at `0x0900_0000`, file-backed, no monitor |
| Crate | `kernel/m3-fixture-probe` (its only binary requires the `image` feature) |
| Image | `<target dir>/aarch64-unknown-none-softfloat/release/m3-fixture-probe` |
| Acceptance | `python3 scripts/m3_fixture_smoke.py` |

The image is a separate crate with its own linker script, in the style of
`kernel/m3-el0-probe`: its ELF layout and private entry have nothing in common
with the M1 kernel's. A default `cargo build --workspace` compiles nothing from
this package; the runner selects the features explicitly, one scenario at a
time. The image is release-only: its fixed addresses and segment budgets are
sized for release code, so the workspace check leaves the crate out of
unoptimised builds through the crate's `[package.metadata.keruba] release-only`
declaration, and `build.rs` refuses a debug build of the `image` feature before
the link with an explicit message. The probe does not enable the M2
`entry-probe` feature: that feature's vector table deliberately has no resumable
lower-EL route. It reuses only the reviewed M1 bootstrap layer (startup
assembly, `Uart`, panic banner, PSCI power-off).

## 3. The frozen fixture and the generated pages

### Admission

`scripts/m3_fixture_package.py` is the only reader of the fixture for this
image. `admit_path` opens the committed path, reads at most 401 bytes, requires
exactly 400 and EOF, requires the pinned SHA-256, and requires the pinned
geometry of the fixture's own sole `PT_LOAD`:

| Fact | Value |
| --- | --- |
| File size | 400 bytes (`0x190`) |
| File SHA-256 | `cd0543b5fcd847bbcb43e55d06c679898c3003b40b05d7680f28418ca677ca34` |
| Sole `PT_LOAD` | `p_offset = 0`, `p_vaddr = 0x40_0000`, `p_filesz = p_memsz = 0xbb`, flags `0x5` (read + execute), `p_align = 0x1_0000` |
| Entry | `e_entry = 0x40_0078`, 4-byte aligned, inside the load span |
| Loaded SHA-256 | `896bbc717422d68e7a0aa8f0b691b605ed0b478b7f2526d2c0de66802a4606f6` |

The load span is derived from the program header, never from the section table:
the section table is not load authority for this ELF. There is no argument for
a digest, a size, a plan, a load address or a destination, so a caller cannot
widen the admission by handing it a fixture that matches whatever bytes it has.

### The two pages

The generator builds exactly two 4 KiB pages from that span and pins each
digest inside itself:

| Page | Content | SHA-256 |
| --- | --- | --- |
| code | the `0xbb` (187) loaded bytes at offset 0, then zeros to 4096 | `94499781cefd28599aa51fd410ec59b3cce4b4359d6b6d029751ec823777a1d6` |
| stack | zeros `[0, 0xf70)`, then the fixed 144-byte suffix of sixteen little-endian `u64` and `/fixture\0` | `e3277935d1c3b2dd0dedc430f2f78a6f43a722122268c60f4af24359e36bb046` |

The stack suffix is the initial process stack the Linux oracle booted: `argc =
1`, `argv[0] = 0x402ff0`, `envp` empty, and an `auxv` carrying `AT_PHDR =
0x400040`, `AT_PHENT = 0x38`, `AT_PHNUM = 1`, `AT_PAGESZ = 0x1000` and
`AT_ENTRY = 0x400078`, with `/fixture` at `0x402ff0`. Its digest is pinned too
(`43312bb9a6a449c4ff21c132b0c467f11b516e368127deb4ca23cddcbe035e4e`). The
probe never reads the suffix; it is mapped as the EL0 stack's initial content,
and the fixture's prefix does not touch it.

### The entry literals and the gate vector

The probe chooses two entry literals: `SP_EL0 = 0x40_2f70` (the first word of the
stack page's suffix, which is where the Linux oracle's initial process stack
holds `argc`) and `SPSR_EL1 = 0x3c0` (AArch64 EL0t with D, A, I and F masked, NZCV zero).

The same generator emits the nine-word gate vector `M3FP_GATE` that the stop
gate compares against, derived from the frozen page rather than hand-written:

| Word | Field | Value | Where it comes from |
| --- | --- | --- | --- |
| 0 | `esr` | `0x56000000` | EC `0x15` (SVC from AArch64), IL, ISS = the `svc` word's `imm16` |
| 1 | `elr` | `0x40008c` | the `svc` word's VA plus 4 (an SVC's `ELR_EL1` is already the next instruction) |
| 2 | `spsr` | `0x3c0` | the entry literal |
| 3 | `sp_el0` | `0x402f70` | the entry literal |
| 4 | `x0` | `0x1` | the fixture's own `movz x0, #1` |
| 5 | `x1` | `0x4000b0` | the fixture's own `adr x1`, computed at its VA |
| 6 | `x2` | `0xb` | the fixture's own `movz x2, #0xb` |
| 7 | `x8` | `0x40` | the fixture's own `movz x8, #0x40` |
| 8 | `x30` | `0x0` | the entry scrub; a non-zero value would mean a register survived |

To derive the first two words the generator decodes the execution prefix: the
instructions executed strictly before the first `svc`, from `0x400078`. The
acceptance set is closed. A `movz` with `hw = 0` into `x0`, `x2` or `x8`, an
`adr` into `x1` whose target lies inside the loaded span, and an `svc` with any
`imm16` (which ends the prefix and becomes the syndrome) are modelled; any other
word refuses at its own address instead of being skipped, and a `movz` into
another register refuses even though its encoding is one the model knows. The
fixture's second and third `svc` words sit just past the first and are never
decoded as prefix.

### Build-time binding

`build.rs` runs the generator for the `image` feature, then re-hashes the two
emitted arrays itself: each must be exactly 4096 bytes with the pinned digest.
The image's copy loop then proves at run time that what it copied is what the
script produced. The generated source lives under Cargo's `OUT_DIR` and is never
committed. The generator is refused a fixture whose bytes, length or geometry
differ, and its refusal fails the build before the link.

Four discriminator scenarios run a deliberately mutated code page. `build.rs`
pins a digest per mutant and passes the matching `--mutant` to the generator;
the same four digests appear in the generator's own table and in the runner.
Each mutant is exactly a set of whole 4-byte words and nothing else:

| Mutant | Words replaced | Difference |
| --- | --- | --- |
| `svc-imm` | `0x88`: `svc #1` | the syndrome's `imm16`; nothing else changes |
| `wrong-site` | `0x84`: `svc #0`, `0x88`: `movz x8, #0x40` | the trap fires one word early, so `ELR_EL1 = 0x400088` and `x8` never leaves 0 |
| `movz-x2` | `0x80`: `movz x2, #0xa` | only the captured `x2` changes |
| `movz-x8` | `0x84`: `movz x8, #0x41` | only the captured `x8` changes |

The other two discriminator scenarios (`sp-el0`, `spsr-nzcv`) run the frozen
page and change only one installed entry literal, so they must be refused by
the gate's literal comparisons and not by the page digest.

If two discriminator features are combined, `build.rs` applies a fixed
precedence (`svc-imm`, `wrong-site`, `movz-x2`, `movz-x8`) so a combined build is
deterministic; the runner builds one at a time.

## 4. Image layout

All addresses are physical and virtual (identity-mapped); QEMU's `-kernel`
loads the image at `0x4008_0000`.

| PT_LOAD | Address | File / memory size | Sections |
| --- | --- | --- | --- |
| R-X | `0x4008_0000` | `0x8000` / `0x8000` | `.m3fp_rx` (entry assembly, `.m3fp.vectors` at `0x4008_1000`, text, literal pools) |
| R-- | `0x4008_8000` | `0x5000` / `0x5000` | `.m3fp_gate` (`0x4008_8000`), `.m3fp_code` (`0x4008_9000`), `.m3fp_stack` (`0x4008_a000`), `.m3fp_ro` (two pages of Rust `.rodata`) |
| RW- | `0x4008_d000` | `0` / `0x1c000` | `.m3fp_data`, `.m3fp_bss` (five tables, the two frames), `.m3fp_boot_stack` (64 KiB, `__stack_top = __image_end = 0x400a_9000`) |

The linker script asserts every fixed address and size at link time, so the
guest's checks and the runner re-verify a link-time fact rather than a
convention: `_start == __image_start == 0x4008_0000`, `__m3fp_vectors ==
0x4008_1000`, the RX LOAD exactly `0x8000`, the gate vector at `0x4008_8000` and
not overlapping the code page, the code and stack pages at `0x4008_9000` and
`0x4008_a000`, each of those sections exactly one page, the RO tail exactly two
pages, the BSS inside the RW LOAD, and the boot stack from `0x4009_9000` to
`0x400a_9000`.

The two generated pages are file-backed bytes in the R-only LOAD and are only
ever read there: the copy loop streams them into the two `.bss` frames before
the MMU is enabled, and the runtime maps those frames at the user virtual
addresses. Nothing writes the source pages after link, and the frames have no
file bytes at all, so a digest of a section cannot stand in for the symbol
binding.

The named symbols the contract uses are `__m3fp_vectors`, the sixteen
`__m3fp_vector_<slot>` labels, `M3FP_GATE` (72 bytes), `M3FP_CODE_PAGE` and
`M3FP_STACK_PAGE` (4096 bytes each), `M3FP_BOOT_SCTLR` (8 bytes),
`M3FP_CODE_FRAME` and `M3FP_STACK_FRAME` (4096-byte `.bss` frames, 4 KiB
aligned, inside the RW LOAD), `m3f_lower_a64_capture`, `m3f_lower_a64_park`,
`m3f_entry_self_check`, `m3f_entry_refused`, `m3f_lower_a64_stop`,
`m3f_unexpected`, `m3f_enable_mmu`, `m3f_copy_pages` and `keruba_kernel_main`.
The runner pins the addresses and sizes the layout fixes and only the presence
and reviewed sequences of the code symbols, whose offsets move with any edit.

## 5. Fixed translation regime

### Registers

| Register | Value | Meaning |
| --- | --- | --- |
| `MAIR_EL1` | `0x00ff` | attr0 `0xff` Normal inner+outer WB RA/WA; attr1 `0x00` Device-nGnRnE |
| `TCR_EL1` | `0xb590_3519` | T0SZ=25 (39-bit VA), TG0=4 KiB, IRGN0/ORGN0 `0b01` (write-back, read-allocate, write-allocate), SH0 inner, T1SZ=16, EPD1=1, IPS=32-bit |
| `TTBR0_EL1` | `L1` physical address | page aligned, checked |
| `TTBR1_EL1` | `0` | unused because `EPD1=1` |
| `SCTLR_EL1` | set `M|C|I|WXN`, clear `A|SA|SA0|E0E|EE|UCI` | little-endian, W^X at EL1/EL0 for writable pages |

`SCTLR_EL1` is read-modify-written from its boot value: the `BIC` mask is
`0x0700_001a` (bits 1, 3, 4, 24, 25, 26 — `A`, `SA`, `SA0`, `E0E`, `EE`, `UCI`)
and the `ORR` mask is `0x0008_1005` (bits 0, 2, 12, 19 — `M`, `C`, `I`, `WXN`).
`E0E` is bit 24 and not bit 26: when set it makes explicit data accesses at EL0
big-endian, so it belongs in the register contract and is cleared like the rest
rather than left to the boot value. This fixture issues no load or store before
its `svc`, so no observable line here depends on it; the mask is what keeps a
future page from inheriting the boot value's choice. The whole boot value is
kept in `M3FP_BOOT_SCTLR` before the copy; that symbol is pinned at
`0x4008_d000`, the start of the RW LOAD, and the handover is pinned too: the
runner requires the value stored there to be the one `mrs SCTLR_EL1` read, by
def-use (§9), so a constant in place of the readback is refused. The refusal
banner reports it: it is the emulator's pre-MMU value, read back rather than
claimed, and the runner compares it with the pinned `0xc50838` of §9.

### Tables

Five `#[repr(C, align(4096))]` BSS statics: `L1`, `L2_LOW`, `L2_RAM`, `L3_USER`,
`L3_IMAGE`. The image checks that no two tables share a page, that every entry
reads back after each store, and that every physical address is 4 KiB aligned
and below 2^32 (the 32-bit IPS).

| Level | Index | Entry |
| --- | --- | --- |
| L1 | 0 | `L2_LOW` table (VA `0..1 GiB`) |
| L1 | 1 | `L2_RAM` table (VA `1..2 GiB`) |
| L2_LOW | 72 | 2 MiB Device block `0x0900_0000` (PL011) |
| L2_LOW | 2 | `L3_USER` table (VA `0x0040_0000`) |
| L2_RAM | 0 | `L3_IMAGE` table (the image's own 2 MiB block) |
| L2_RAM | 1..63 | plain 2 MiB Normal RW/NX blocks `0x4020_0000..0x4800_0000` |
| L3_USER | 0 | code frame: EL0 RO+X, EL1 RO, PXN, UXN clear, nG |
| L3_USER | 1 | invalid (`0x41_0000` is the gap) |
| L3_USER | 2 | stack frame: EL0 RW+NX, EL1 RW, PXN+UXN, nG |
| L3_IMAGE | 128..135 | RX LOAD pages `0x4008_0000..0x4008_8000`, EL1 RO+X |
| L3_IMAGE | 136..140 | R-only LOAD pages `0x4008_8000..0x4008_d000`, EL1 RO+NX |
| L3_IMAGE | 141..168 | RW LOAD and boot stack `0x4008_d000..0x400a_9000`, EL1 RW+NX |

Descriptor encodings are pinned by compile-time assertions in `image.rs`:

    RAM block     0x0060_0000_0000_0701   Normal, inner-shareable, AF, EL1 RW, PXN+UXN
    Device block  0x0060_0000_0000_0405   Device-nGnRnE, AF, EL1 RW, PXN+UXN
    kernel text   0x0040_0000_0000_0783   Normal, EL1 RO, PXN clear, UXN set
    kernel RO     0x0060_0000_0000_0783   Normal, EL1 RO, PXN+UXN
    kernel RW     0x0060_0000_0000_0703   Normal, EL1 RW, PXN+UXN
    user code     0x0020_0000_0000_0fc3   Normal, EL0 RO, PXN set, UXN clear, nG
    user RW       0x0060_0000_0000_0f43   Normal, EL0 RW, PXN+UXN, nG

A further set of compile-time assertions states the property the runtime then
re-reads: the code entry has `AP[1]` set and `UXN` clear, the stack entry has
`AP[1]` set and `UXN` set, and the kernel text entry does not have `AP[1]` set.
This matters because `AP[1]` is the bit that makes a page accessible at EL0 at
all: with it clear the descriptor describes an EL1-only page whatever `AP[0]`
says, so a wrong shift in that field would silently give the entry a page EL0
cannot execute. (The first implementation had exactly that inversion, `1 << 7`
instead of `1 << 6`; it made the whole tail of `keruba_kernel_main` dead code at
link time and the runtime readback is what now catches it.)

Everything not listed is an invalid entry. Only the PL011, the listed RAM blocks
and the image's own pages are mapped: the GIC, the RTC and the rest of the
`virt` MMIO space have no translation, and neither does RAM below the image, the
rest of the image's 2 MiB block, or RAM at `0x4800_0000` and above. The user
mappings are at `0x40_0000` (code frame), `0x41_0000` (invalid) and `0x42_0000`
(stack frame, initial `SP_EL0 = 0x402f70`); both mapped pages are not-global so a
future regime change cannot keep a stale user translation.

The RW entries stop at `__image_end`: the builder and the readback loop both use
the same 28-page count, `141..168`, exactly the RW `PT_LOAD`'s `memsz` of
`0x1c000`, so nothing past `0x400a_9000` is mapped even though it is RAM.

### Ordering

Before the system-register writes and after `SCTLR_EL1.M` the assembly executes
exactly `DSB SY; TLBI VMALLE1; DSB SY; ISB`, and the runner pins that sequence
inside `m3f_enable_mmu` together with the two `MRS` of `SCTLR_EL1`, the one
`MSR` of it, and the exact `BIC`/`ORR` operands (`x4 = 0x0600_001a`, `x5 =
0x0008_1005`). `IC IALLU; DSB SY; ISB` in the transition leaf makes the copied
page visible to instruction fetch before `ERET`. The probe does no data-cache
maintenance, because the pinned TCG model does not model caches; on silicon the
table and page stores would need `DC CIVAC` maintenance before the regime change.
That is a documented limitation, not something this probe claims.

## 6. Boot path and the one EL0 entry

The composition root is `keruba_kernel_main(Uart)`, the same symbol the M1
trampoline calls at EL1h with a valid EL1 stack, `.bss` zeroed, DAIF masked and
one core running. The checked order inside it is: one store of the boot
`SCTLR_EL1` value into `M3FP_BOOT_SCTLR`, then `m3f_copy_pages`, then
`m3f_enable_mmu`, then the single call to `m3f_entry_self_check`. The runner
pins that order and that each call happens exactly once from the boot function,
and that the leaf is called from nowhere else. It also checks the handover
behind that store by def-use: scanning back in the same block, the nearest
instruction that writes the stored register must be that `mrs SCTLR_EL1`, so a
constant in place of the readback is refused rather than counted as a store.

After the regime readback the probe prints, in order:

    M3 fixture probe: tables active, mair_ok=yes tcr_ok=yes ttbr0_ok=yes ttbr1_zero=yes
    M3 fixture probe: pages read back, code=0x400000 stack=0x402000 sp=0x402f70
    M3 fixture probe: entering EL0 at 0x400078 sp=0x402f70 spsr=0x3c0

(`sp=` and `spsr=` are the build's installed literals, so the two discriminator
builds print their own.)

`m3f_entry_self_check(pc, sp, spsr)` saves nothing, uses no stack, contains no
`bl`, and cannot return. It writes `ELR_EL1`, `SP_EL0` and `SPSR_EL1` from its
three arguments, `ISB`s, reads all three back and compares each to its argument;
a mismatch leaves the symbol through a branch to an out-of-symbol stub that loads
`x0` with 1, 2 or 3 and branches to `m3f_entry_refused`, which panics with that
field number. It then zeroes all 31 general registers (including `x18`),
executes `IC IALLU; DSB SY; ISB; ERET`. A leaf bug therefore cannot masquerade as
a model difference: the refusal paths are outside the leaf's own symbol, and the
runner checks that each refusal branch targets its own stub and not something
inside the leaf.

Because every general register is zeroed, the captured `x0`/`x1`/`x2`/`x8`/`x30`
are exactly the values the fixture's own prefix produced: `x30 = 0` witnesses the
scrub, and `x1 = 0x4000b0` witnesses that the fixture's `adr` ran at the real
virtual address rather than at a relocated one.

## 7. The terminal capture and the stop gate

The vector table has sixteen 0x80-byte slots in architectural order. Fifteen are
terminal: they put a semantic kind in `x0` and branch to `m3f_unexpected`, which
prints the banner with `ESR_EL1`, `ELR_EL1` and `SPSR_EL1` and powers off. The
lower-EL AArch64 synchronous slot at `+0x400` is one direct branch, with no
veneer and no prior register write, to `m3f_lower_a64_capture`:

    sub sp, sp, #0x120
    str x0..x30 at [sp, 8*i]          // 31 stores, x30 at 0xf0
    mrs x0, sp_el0;  str x0, [sp, #0xf8]
    mrs x0, elr_el1; str x0, [sp, #0x100]
    mrs x0, spsr_el1; str x0, [sp, #0x108]
    mrs x0, esr_el1; str x0, [sp, #0x110]
    mrs x0, far_el1; str x0, [sp, #0x118]
    mov x0, sp
    bl  m3f_lower_a64_stop
    b   m3f_lower_a64_park        // stackless self-branch; unreachable

Hardware has already selected SP_EL1 and masked DAIF, so the frame lands on the
probe's own boot stack, below the interrupted `SP_EL1` and not on any address
EL0 can reach. The body stores every general register before it writes one, and
apart from the one stack adjustment its only register writes are `x0` (the five
specials, then the frame address) and `x30` (the single `bl`). It never reads `x29`, so live `x29` is left as
captured rather than cleared: the design prose permits clearing it, and clearing
a register nothing reads would be a write the audited set does not need.

`m3f_lower_a64_stop` performs no `mrs`, and the runner refuses one in this
symbol and in every callee it finds reachable from it, so every value it prints
or compares is a captured scalar or a gate word. It loads the nine frame slots
and the nine gate words as individual volatile accesses and accepts only if all
nine captured fields equal their gate words, and additionally the captured
`SPSR_EL1` and `SP_EL0` equal the literals this build installed. The
acceptance is:

    esr == gate.esr && elr == gate.elr && spsr == gate.spsr && spsr == installed_spsr
    && sp_el0 == gate.sp_el0 && sp_el0 == installed_sp
    && x0 == gate.x0 && x1 == gate.x1 && x2 == gate.x2 && x8 == gate.x8
    && x30 == gate.x30

On acceptance it prints one banner line `first svc from the fixture` with the
nine fields; on refusal it prints `first svc refused` with the same nine fields
plus the pinned `sctlr=` word read back from `M3FP_BOOT_SCTLR`. Both are the M1
panic path: banner, message, `  at <file>:<line>:<col>`, PSCI `SYSTEM_OFF`.
In a stop build there is no service, no second entry and no `ERET` that returns
to EL0; the image contains exactly one `ERET` instruction, inside the leaf.

The two transparency comparisons are what make the gate a check on the machine
rather than on its own literals: the gate vector is built at build time from the
frozen page and the chosen literals, and the captured half is compared against
the literals this build actually installed. A build that installed a different
`SPSR_EL1` or `SP_EL0` than the gate expects therefore refuses even though the
page is frozen.

## 8. Scenarios and exact evidence

| Scenario | Features | Page | `SP_EL0` / `SPSR_EL1` | Expected outcome |
| --- | --- | --- | --- | --- |
| `fixture` | `image` | frozen | `0x402f70` / `0x3c0` | accepted |
| `svc-imm` | `image,svc-imm` | `svc #1` | frozen | refused: `esr=0x56000001` |
| `wrong-site` | `image,wrong-site` | `svc #0` at `0x84` | frozen | refused: `elr=0x400088`, `x8=0x0` |
| `movz-x2` | `image,movz-x2` | `movz x2, #0xa` | frozen | refused: `x2=0xa` |
| `movz-x8` | `image,movz-x8` | `movz x8, #0x41` | frozen | refused: `x8=0x41` |
| `sp-el0` | `image,sp-el0` | frozen | `0x402f80` / `0x3c0` | refused: `sp_el0=0x402f80` |
| `spsr-nzcv` | `image,spsr-nzcv` | frozen | `0x402f70` / `0x800003c0` | refused: `spsr=0x800003c0` |

Every scenario prints the three pre-entry lines of §6, then exactly one terminal
line, then (from the panic path) the `  at` location line. Each terminal line is
required character for character, including the `sctlr=` tail on a refusal. The
exact terminal lines are:

`fixture`:

    ¡AY KERUBA! kernel panic: M3 fixture probe: first svc from the fixture esr=0x56000000 elr=0x40008c spsr=0x3c0 sp_el0=0x402f70 x0=0x1 x1=0x4000b0 x2=0xb x8=0x40 x30=0x0

`svc-imm` (refused; the line ends with the pinned `sctlr=0xc50838`):

    ¡AY KERUBA! kernel panic: M3 fixture probe: first svc refused esr=0x56000001 elr=0x40008c spsr=0x3c0 sp_el0=0x402f70 x0=0x1 x1=0x4000b0 x2=0xb x8=0x40 x30=0x0 sctlr=0xc50838

`wrong-site`:

    ¡AY KERUBA! kernel panic: M3 fixture probe: first svc refused esr=0x56000000 elr=0x400088 spsr=0x3c0 sp_el0=0x402f70 x0=0x1 x1=0x4000b0 x2=0xb x8=0x0 x30=0x0 sctlr=0xc50838

`movz-x2`:

    ¡AY KERUBA! kernel panic: M3 fixture probe: first svc refused esr=0x56000000 elr=0x40008c spsr=0x3c0 sp_el0=0x402f70 x0=0x1 x1=0x4000b0 x2=0xa x8=0x40 x30=0x0 sctlr=0xc50838

`movz-x8`:

    ¡AY KERUBA! kernel panic: M3 fixture probe: first svc refused esr=0x56000000 elr=0x40008c spsr=0x3c0 sp_el0=0x402f70 x0=0x1 x1=0x4000b0 x2=0xb x8=0x41 x30=0x0 sctlr=0xc50838

`sp-el0`:

    ¡AY KERUBA! kernel panic: M3 fixture probe: first svc refused esr=0x56000000 elr=0x40008c spsr=0x3c0 sp_el0=0x402f80 x0=0x1 x1=0x4000b0 x2=0xb x8=0x40 x30=0x0 sctlr=0xc50838

`spsr-nzcv`:

    ¡AY KERUBA! kernel panic: M3 fixture probe: first svc refused esr=0x56000000 elr=0x40008c spsr=0x800003c0 sp_el0=0x402f70 x0=0x1 x1=0x4000b0 x2=0xb x8=0x40 x30=0x0 sctlr=0xc50838

What each discriminator shows:

- `svc-imm` changes only the syndrome's immediate: the refusal proves the gate
  compares `ESR_EL1` and not merely the fact of a trap.
- `wrong-site` moves the `svc` one word early and changes **both** the return
  address (`elr=0x400088` against the gate's `0x40008c`) and `x8` (`0x0`
  against `0x40`), because the word it replaces is the fixture's `movz x8`.
  It therefore isolates neither field: what it shows is that a trap one word
  early with an identical syndrome is not admitted.
- `movz-x2` and `movz-x8` change one captured general register each: the
  refusals prove the gate reads the captured `x2` and `x8` rather than only the
  special registers. `x8` is isolated by `movz-x8`, whose page keeps the `svc`
  word unchanged.
- `sp-el0` installs `SP_EL0 = 0x402f80`: the captured `SP_EL0` equals the
  installed literal (so the transparency comparison passes by construction) but
  not the gate's frozen `0x402f70`, so the comparison against the gate vector is
  what refuses. The scenario therefore exercises the gate word and not only the
  installed-literal check.
- `spsr-nzcv` installs `SPSR_EL1 = 0x800003c0` (N set): the page is frozen and
  the captured `SPSR_EL1` equals what this build installed, but the gate's
  `spsr` word is the frozen literal `0x3c0`, so the third comparison
  `spsr == gate.spsr` is what refuses. That is deliberate: it shows the
  captured-equals-literal check is not the only `SPSR_EL1` gate.

Five of the six discriminators change one field each (`esr`, `x2`, `x8`, the
gate's `sp_el0`, the gate's `spsr`); `wrong-site` changes two, as its bullet
says. `elr`, `x0`, `x1` and `x30` therefore rest on the accepted build's exact
line plus review of the same comparison expression — no one-word page mutation
isolates them, and this contract says so rather than implying a discriminator it
does not have.

The `sctlr=` value on a refusal line is QEMU's pre-MMU boot `SCTLR_EL1`, read
back from `M3FP_BOOT_SCTLR` rather than claimed, and the runner requires
exactly `0xc50838`. That literal is a pin on this profile (QEMU 11.1.4,
`cortex-a72`) in the same way `spsr=0x3c0` is: a model whose reset state differs
must refuse the log rather than pass it silently, and a refusal is the
reviewable outcome. The value is not a claim about other machines.

## 9. Test contract

`scripts/m3_fixture_smoke.py` (Python standard library only) is the acceptance
test for this image:

    python3 scripts/m3_fixture_smoke.py                       # build + boot all seven
    python3 scripts/m3_fixture_smoke.py --scenario fixture --no-build
    python3 scripts/m3_fixture_smoke.py --scenario spsr-nzcv
    python3 scripts/m3_fixture_smoke.py --interactive         # frozen image, console in the terminal
    python3 scripts/m3_fixture_smoke.py --qemu /path/to/qemu-system-aarch64
    python3 scripts/m3_fixture_smoke.py --selftest            # host negatives, no build or boot

Exit codes: `0` every selected scenario produced its exact evidence, `1` a
scenario failed (a wrong, missing or forbidden line, a failed image check, or a
build failure), `2` a timeout, `3` the environment is unusable (no QEMU, another
QEMU release than the pinned `11.1.4`, a machine without `virt-10.0`, an
unusable compiler or LLVM tool, a set compiler wrapper, or a committed fixture
that is missing or not the frozen one), `4` a usage error.

Each scenario builds into its own Cargo target directory
(`target/m3-fixture-smoke/build/<scenario>`), so it never overwrites the M1
image at `target/<triple>/release/kernel` or another scenario's build;
`--no-build` resolves the image from the selected scenario's own directory.
Serial logs default to `target/m3-fixture-smoke/logs/<scenario>.serial.log` and
QEMU's stderr to `<scenario>.qemu.stderr`.

### Static checks

Before boot, the image must pass all of these; a failure prints the reason and
the image is not run.

- The M1 static ELF checks (`smoke.verify_elf`: `ET_EXEC`, AArch64, entry and
  first `PT_LOAD` at `0x4008_0000`, no interpreter or dynamic segment, every
  load inside RAM), plus `EI_CLASS = 2`, `EI_DATA = 1`, `EI_VERSION = 1`.
- The build marker for this scenario and for no other scenario, and none of the
  M1, M2 entry, M2b or M3 EL0 markers. (The marker is retained in `.rodata` and
  never printed; the runner reads the image bytes.)
- Exactly three `PT_LOAD`s with the geometry of §4, and the eight allocated
  sections (`.m3fp_rx`, `.m3fp_gate`, `.m3fp_code`, `.m3fp_stack`, `.m3fp_ro`,
  `.m3fp_data`, `.m3fp_bss`, `.m3fp_boot_stack`) with their exact addresses,
  sizes, types and flags (`.m3fp_rx` has no `SHF_WRITE`, the data sections have
  no `SHF_EXECINSTR`, `SHF_ALLOC` is required), and no other allocated section
  anywhere in the image.
- `llvm-nm -S`: `__m3fp_vectors = 0x4008_1000` (2 KiB aligned) and all
  sixteen slot labels at their offsets; `M3FP_GATE = 0x40088000` with size
  `0x48`; the two generated pages at their addresses with size 4096;
  `M3FP_BOOT_SCTLR` at `0x4008_d000`, 8 bytes;
  the two frames 4 KiB aligned, 4096 bytes, in the RW LOAD, not equal to each
  other or to a generated page; and the presence of the nine code symbols. A
  symbol defined twice is refused.
- Aloneness: `M3FP_GATE`, `M3FP_CODE_PAGE` and `M3FP_STACK_PAGE` each alone in
  its own named section, which starts exactly at the symbol and is exactly one
  page, and the symbol does not extend past it.
- Page contents: the code page and stack page equal the pages the generator
  derives from the committed fixture; the code page equals its pinned digest and
  differs from the frozen page in exactly the scenario's declared mutant word
  set; the gate section equals the derived gate vector and is zero after it.
- No duplicate: the code page, the stack page and the gate vector each appear
  only once in the image's allocated file-backed sections and file-backed
  symbols, except for the symbols that legitimately carry them. A planted second
  copy is refused.
- No `::` symbol in any of these images names a syscall, dispatch, pipe,
  descriptor, errno or exit-status concept: these builds hold no syscall
  machinery. This guard reads names from a second, demangled `llvm-nm -C` run,
  because nm prints mangled names by default and a mangled name never contains
  `::`; the pins and
  the duplicate check keep the mangled names, since demangling is not injective
  (of this image's 92 defined symbols, three demangle to `<&str as
  core::fmt::Display>::fmt` - they differ only by crate disambiguator, `_4core`,
  `_12arch_aarch64` and `_16m3_fixture_probe` - and `<arch_aarch64::console::Uart
  as core::fmt::Write>::write_char` and `…::write_fmt` each demangle to two).
  A demangled name may contain spaces, which is why that line is parsed by nm's
  columns rather than split.
- Disassembly, for all sixteen slots, the capture body, the park, the stop
  handler, the leaf, the boot function and the copy loop: the exact instruction
  sequences of §6 and §7 (the `+0x400` slot is one `b` to the capture symbol;
  every other slot is a kind load and one `b` to `m3f_unexpected`); the capture
  body's 31 stores at the exact offsets, five `mrs`/`str` pairs, `mov x0, sp`,
  one `bl` to the stop and a fall-through to the park, where the park is one
  self-branch; the stop handler's nine frame loads at the exact offsets, nine
  gate-word loads by symbol, one load of the boot SCTLR word at its pinned
  address, no other load, no load through `sp`, every load it performs is the
  8-byte `ldr` into an x-register - a `ldrb` at a slot offset would read part of
  an 8-byte field and leave the nine-offset list unchanged, a `ldr w9` at the
  same offset reads the low half, which is the whole value of every field here,
  and the contract pins the `ldr` itself rather than any eight-byte load, so a
  `ldur` at a slot offset is refused though it reads the same eight bytes; the
  same width rule holds at a gate address, where a `ldrh` or `ldur` beside the
  counted nine would sit inside the gate range with no offset for the list to
  disagree with, so the range refuses any load there that is not the `ldr` it
  counts - a store at a gate word is refused by the separate rule that no store
  leaves the handler's own frame, not by this one, which skips store forms - no
  `mrs`, no pair load, and no store outside its own stack frame in any of the
  seven store forms, bounded by each form's own width - a `strb` at `0xff` ends
  exactly at `0x100` and is accepted, a `strh` there is refused, and a
  `w`-register `str` at `0xfc` is refused because the bound uses the
  x-register width, so the mistake that width could make is to refuse, never to
  accept; the leaf's exact sequence with each refusal branch outside the leaf
  and targeting its own stub; the boot order of §6 with exactly one call of
  each and no other caller of the leaf, the copy or the enable sequence; the
  boot SCTLR handover by def-use, the value stored at `0x4008_d000` written by
  the nearest preceding instruction that writes that register, which must be
  the `mrs SCTLR_EL1`, so
  a stored constant is refused, and a store whose source is not an x-register,
  so `str w8` after that `mrs` is refused as well - `0xc50838` fits in 32 bits,
  so the truncated store would print the same banner value; that `mrs` reading
  into an x-register, a defensive rule no build can exercise - rustc's
  integrated assembler refuses `mrs w0, ELR_EL1` because `MRS` has no width bit
  - so `mrs w8, SCTLR_EL1` behind an accepted `str x8` would be refused from the
  other end of the same truncation, and nothing in the seven images reaches it;
  and the copy loop loading from both page symbols, writing both frames and
  setting up exactly two one-page copies. One rule, enforced only on the
  instructions the checker names - the stop handler's nineteen loads, the boot
  SCTLR load and the store and `mrs` behind it - and resting on source review
  everywhere else in the chain (the capture body's five special-register
  stores, the panic-argument stores through `sp`, the argument-pointer `add`s
  and the nine gate
  comparisons), where a `w` changes no observation because no captured value or
  gate literal exceeds `0xffff_ffff`; the checks pin the form of the
  instructions they name, not the arithmetic of the whole chain. That bound is
  stated, not assumed: two images that widen nothing else do pass the whole
  runner - the capture body's `str x0, [sp, #0x100]` narrowed to `str w0`, slot
  `0x100` being the `ELR_EL1` special, and the gate's `esr == want_esr`
  rewritten as a `u32` comparison, which assembles as `cmp w8, w18` - because
  every gate literal and every captured value in all seven builds is at most
  `0xffff_ffff`, so the low half is the whole value everywhere the log can see.
  A captured GPR above 2^32 would expose the capture-body case, and a gate
  literal above it the comparison case; neither occurs here, and neither is
  checked.
  Underlying all of these, every `ldr`/`ldp`/`ldur`/`str`/`stp`/`stur` (each
  width form) in those blocks and in the enable sequence must carry a single
  `[base]` or `[base, #imm]` operand: the address checks read that operand and
  would otherwise pass over a post-index, pre-index, register-offset or
  literal-pool access silently, so such a form is refused by name as "an
  addressing mode this check does not model". The boot function
  `keruba_kernel_main` is not covered: it is compiler-generated code with
  register-offset forms (`[x21, x11, lsl #3]`), and no check claims to enumerate
  its memory accesses.
- No `eret`, `svc`, `hvc`, `br`, `blr`, `ret`, `ldp` or atomic read-modify-write
  in any slot, the capture body, the park or the stop handler; no `msr` of
  `ELR_EL1`, `SP_EL0`, `SPSR_EL1` or `DAIF` there; in these seven builds exactly
  one `ERET` and exactly one `HVC` in the linked text and no `SVC` instruction
  in it (the fixture's three `svc` words are data in the non-executable
  `.m3fp_code` section, not instructions of this image); and the `HVC` is the
  PSCI `SYSTEM_OFF` call, prepared as `w0 = 0x84000008` and followed by `wfe`
  and a self-branch with no `ret`.
- Every callee reachable from the stop handler is a named symbol on the panic
  and power-off path, and the reachable set includes
  `core::panicking::panic_fmt`, `__rustc::rust_begin_unwind` and the report
  routine. The allowance is an explicit list of `core`'s formatter machinery,
  its trait implementations, the unwind entry, the report routine and this
  crate's own terminal handlers; anything else fails the check. The `mrs`
  prohibition above is enforced in the stop handler and in every callee the
  runner finds reachable from it — in these builds `panic_fmt`,
  `core::fmt::write`, `rust_begin_unwind` and the report routine.

The runner prints the built image's SHA-256 and does not pin it: the digest moves
with any code edit, and the things that must not move are pinned individually
above. `scripts/m3_fixture_package.py --selftest` is the host negative set for
the generator, run by itself and not by the smoke: coverage of the fixture's
non-loaded section-header table, a section/loader drift vector, four geometry
vectors with their own digests, two decoder vectors (a `nop` where the prefix
must hold a modelled instruction and an `hvc` where the terminator must be an
`svc`), a register-set control, the planted duplicate page with its exempt
control, and the four mutant word-set and byte-set assertions.

### Runtime checks

The serial log must be exactly: the three pre-entry lines of §6, then one
terminal line, then optionally one `  at <path>:<line>:<col>` line. The terminal
line is compared to the exact expected text in every build — the accepted line
and, on a refusal, the line including its pinned ` sctlr=0xc50838` tail — as one
string, so there is no second, looser path for either kind. More than one banner
line, more than one stop line, any extra line, a duplicated pre-entry line, a
tampered field, a `sctlr` value other than the pinned one, a missing `sctlr`
value, a later `svc`'s next PC (`0x4000a0` or `0x4000ac`), and the payload's raw
bytes or its hexadecimal form are all refused.

`--selftest` is the host negative set for that analysis, run with no build and
no emulator and driven by the committed fixture: the accepted line and the
refused line each pass; the accepted line plus a stray ` sctlr=`, the accepted
line with one tampered gate field, the refused line with `0xc50837`, the
refused line without its `sctlr` field, the refused line with an extra field, an
extra line and a repeated pre-entry line are each refused for the named reason.
The same run plants in a synthetic stop block one `ldr` through `sp` (refused as
a read through `sp`), a `stur` through `sp` at offset zero (accepted, which pins
the write side of that branch), a `strb` at the frame's last byte `0xff`
(accepted, since one byte ends exactly at `0x100`), a `strh` at `0xff` and a
`str` at `-0x8` (each refused as a write outside the frame, which pins the
bound in both directions and its use of each store's width), a `strb` through
the captured frame at slot offset zero (refused as a write outside the
handler's frame) and a `ldrb` from it at the same offset (refused as a load that
is not the 8-byte `ldr`); the nine frame loads, the nine gate-word loads and the
boot SCTLR load each narrowed at once to `w` destinations, giving nine, nine and
one errors respectively, all of them "not an x-register"; a `ldrh` planted
beside those nine gate loads, which no offset list can see because it is a tenth
access at a counted address (refused as a gate word read with something other
than the 8-byte `ldr`, again the only error in its block); the boot-SCTLR
handover put through `check_boot` rather than the rule alone with `str w8` in
place of `str x8` (refused as not an x-register, exactly one error, so the
narrow store
did not starve the ordered-boot-path rule into a second one) and again with
`mrs w8, SCTLR_EL1` in place of `mrs x8, SCTLR_EL1` (refused the same way and
with the same single error), the unplanted synthetic boot block passing as the
control for both; a post-index `str` through `sp`, a literal-pool `ldr` and a
`ldr` with a decimal `#08` operand (each refused as an addressing mode the
check does not model), moves `M3FP_BOOT_SCTLR` off its pinned address
(refused), and replaces the boot-SCTLR `mrs` handover with a `movz`/`movk` of
the same `0xc50838` (refused), with the unplanted synthetic blocks as the
controls. So the `sctlr` pin, the handover behind it, the addressing-mode rule,
the store-width bound, the three load-width rules - each on the access form and
on the register width, the boot `mrs` one defensive since no build emits its
narrow form - and the two image gates are falsifiable without a virtual machine.

The guest must power itself off within the settle window (`--settle`, default
10 s); an exit before the terminal line is a failure.

An image built for one scenario is refused when it is presented in another
scenario's slot: the marker check, the per-scenario gate vector and the mutant
word-set check each fire. Observed refusals: the frozen image presented
as `svc-imm` fails five checks (first: it lacks the `svc-imm` build marker);
the `sp-el0` image presented as `spsr-nzcv` fails two; the `movz-x2` image
presented as `movz-x8` fails five.

The runner's disassembly checks are text-shaped and have six honest limits.
They match mnemonics and operand text, so an encoding outside the modelled set
fails the sequence check rather than being decoded semantically; and the set of
mnemonics treated as a memory access is itself an enumerated list,
`MEMORY_MNEMONICS`, so `ldar`, `stlr`, `ldnp`, `stnp`, `ldpsw` and their
relatives are in neither it nor the atomic-RMW scan - such an instruction in a
block matched by constraint rather than as an exact sequence (the stop handler,
the copy loop) would reach no address check at all. The seven images contain 14
distinct `ld*`/`st*` mnemonics, 74 distinct mnemonics in all, and every one of
the fourteen is in the list; a future appearance would show up only as a changed
digest for a reader to notice. Blocks are bounded by the symbol size `llvm-nm -S`
reports, with no second reader to cross-check that size against the section
table. The bound can cut only one way that matters: a size smaller than the
symbol quietly shortens the window a check reads, and the runner cannot see
that — the built image's SHA-256 is printed on every run, so a changed size
shows up as a changed digest for a reader to notice rather than being caught; a
size larger than the symbol only adds instructions to a check that must match
an exact sequence, which then fails rather than passes.
And the atomic-RMW scan matches mnemonic prefixes, so an encoding newer than the
pinned disassembler renders as an unknown mnemonic and passes; the image digest
bounds that, and nothing else does. Last, the boot-SCTLR def-use rule counts a
write as a mnemonic in an explicit list writing its first operand, so an
intervening write in a form outside that list would not be seen; the constant
the rule exists to refuse (`movz`/`movk`) is in the list, and the digest bounds
the rest in the same way. Two further shapes are recorded rather than checked.
`m3f_unexpected`'s 25-instruction body is pinned only by its presence and by
being the branch target of the fifteen terminal slots; unlike the blocks in
`PINNED_BLOCKS` it is not matched as a sequence, so a changed body inside the
same symbol would show up only as a changed image digest. And
`check_addressing_modes` walks `PINNED_BLOCKS` with `blocks.get(name, [])`, so a
pinned block missing from the disassembly contributes no instruction and raises
no error from that check - it is the exact-sequence check for the same block
that refuses a missing block, and every member of `PINNED_BLOCKS` has one.

The runner does not verify the compiler against `rust-toolchain.toml`:
`scripts/x86_smoke.py` is the smoke with the pin guard, so no evidence here
names a compiler version. `llvm-nm` and `llvm-objdump` are the ones installed
beside the compiler cargo would run (`RUSTC`/`CARGO_BUILD_RUSTC` when set,
otherwise `rustc` on `PATH`, selected by `scripts/rust_tools.py`), so a compiler
override cannot build the image and leave another compiler's tools checking it.
An LLVM tool that cannot answer, a compiler that cannot be run, and a set
`RUSTC_WRAPPER`, `RUSTC_WORKSPACE_WRAPPER` or `CARGO_BUILD_RUSTC_WRAPPER` are
all environment problems, and each exits `3` rather than reporting a failed
scenario. A set wrapper and an unrunnable compiler are refused after the
fixture load and before the QEMU probe, so they print a single environment
problem line and neither a `scenario` heading nor a `FAIL` line. An LLVM tool that
cannot answer is discovered later, inside the image checks: the output is that
scenario's heading, the `environment problem` line naming the tool and the
compiler that chose it, and then the run's own `m3-fixture-smoke: FAIL` line -
so the exit status, not the word `FAIL`, is what separates an unusable toolchain
from a scenario that ran and failed.

## 10. Evidence and external trust

The verification inventory records:

| Kind | Id |
| --- | --- |
| claim | `M3-FIXTURE-PROBE` (`specified_unverified`) |
| trusted code | `TRUST-M3-FIXTURE-ASM`, `TRUST-M3-FIXTURE-UNSAFE`, `TRUST-M3-FIXTURE-LINK`, plus the reused `BOOT-ENTRY-TCB`, `BOOT-MMIO-TCB`, `TRUST-PANIC-PATH` |
| external specifications | `SPEC-ARM-EXCEPTIONS`, `SPEC-ARM-VMSA`, `SPEC-PSCI` |
| hardware assumption | `HW-QEMU-VIRT-MMU`, `HW-QEMU-VIRT-EXCEPTION-TRANSFER` (the pinned invocation above) |
| tool assumption | `TOOL-RUST-LLVM-M3` |

The serving family of the same crate has its own claim, `M3-SYSCALL-SERVICE`,
recorded in [the syscall-service contract](m3-syscall-service.md); it reuses
the trusted-code, specification and hardware-assumption entries above.

In words: the page contents are offline-derived from one pinned fixture with
digests pinned at generation time and re-hashed at build time; the table
contents are reviewed Rust constants whose stores are read back; the vectors,
the capture body, the leaf, the enable sequence and the stop handler are
reviewed line by line and largely pinned in the smoke disassembly; the
architecture's behaviour (descriptor fields, `TCR`/`MAIR`/`SCTLR` effects,
exception entry, `ERET`, the preferred return addresses, fault syndromes) is
external specification, not a proof. No proof obligation is recorded for this
probe, because nothing here is proved.

## 11. References

- ARM Architecture Reference Manual for A-profile, ARMv8-A: exception model,
  vector table, `ELR_EL1`/`SPSR_EL1`/`ESR_EL1`/`FAR_EL1`, `ERET`.
- ARM VMSA-format translation tables: descriptor formats, `TCR_EL1`,
  `MAIR_EL1`, stage-1 permissions (`AP`, `PXN`, `UXN`, `WXN`), fault reporting.
- PSCI specification: `SYSTEM_OFF` over the HVC conduit.
- [M3 EL0 probe](m3-el0-probe.md) for the fixed-regime probe this image is
  modelled on and the architectural facts it reuses.
- [M3 fixture segment](m3-fixture-segment.md) for the offline byte binding of
  the same 400 bytes into a carrier ELF; that artifact is still never linked or
  booted.
- [Linux compatibility plan](linux-compatibility.md) and [contracts](contracts.md)
  for where the future M3 Linux-fixture milestone sits relative to this probe.
