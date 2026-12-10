# Keruba M3 EL0 execution probe

This document is the normative contract for the first Keruba slice that runs
instructions at EL0: a separate opt-in image with fixed 4 KiB EL1 translation
tables, one pinned EL0 program, and one authenticated trap back to EL1. It is
the text `scripts/m3_el0_smoke.py` checks and the scope the verification
inventory records as `M3-EL0-PROBE`.

## 1. Scope and non-claims

The probe does exactly this, on the pinned QEMU machine only:

1. Checks the boot state the M1 trampoline promises: EL1h, all of DAIF masked,
affinity 0, `SCTLR_EL1.M` clear, and the CPU reporting the 4 KiB translation
granule (`ID_AA64MMFR0_EL1.TGran4`).
2. Builds five fixed page tables in `.bss` and verifies every store by reading
it back: an identity map of the image and the rest of guest RAM, one 2 MiB
Device block for the PL011 at `0x0900_0000`, and one 2 MiB user region whose
three pages are the EL0 code page, the EL0 read-only page and the EL0 stack
page.
3. Installs the vector table, checks all sixteen exported slot labels against
their architectural offsets, writes `VBAR_EL1`, and reads it back.
4. Enables the translation regime in hand-written assembly with the ordered
`DSB SY; TLBI VMALLE1; DSB SY; ISB` sequence before the system-register writes
and again after `SCTLR_EL1.M` is set, then reads `MAIR_EL1`, `TCR_EL1`,
`TTBR0_EL1`, `TTBR1_EL1` and `SCTLR_EL1` back and requires the exact values.
5. Reads the EL0 program through its user virtual address (proving the map is
live and points at the linked bytes), enters EL0 at the compiled entry with
`SP_EL0 = 0x2000_3000` and `SPSR_EL1 = 0x3c0`, and resumes at EL1 only after
the trap handler has authenticated the compiled event exactly.
6. Prints the exact observation and powers the machine off through PSCI.

Two builds are accepted, each with its own pinned event:

| Scenario | Features | EL0 entry | Event |
| --- | --- | --- | --- |
| `positive` | `image` | `0x2000_0000` | EL0 reads the read-only word and executes `svc #0` at `0x2000_0020` |
| `refused-write` | `image,refused-write-probe` | `0x2000_0040` | EL0 stores to the read-only page and gets a permission fault |

It does **not** claim, and must not be read as claiming:

- any proof: every table value, instruction and system-register write is
  reviewed code, not a verified function (`M3-EL0-PROBE` is
  `specified_unverified`);
- a general EL0 facility: there is one hard-coded program, one process, one
  core and one address-space layout; nothing is allocated, scheduled, shared or
  reclaimed;
- user memory ownership, a mapping API, or any userspace ABI — in particular no
  Linux ABI, syscall table, ELF loading or signal delivery (that is a later
  milestone);
- isolation between EL0 programs (there is only one), a sandbox, or a
  capability system at EL0;
- capture, paused execution, or any M2b mechanism;
- behavior on silicon, cache-coherent or otherwise, or on any QEMU machine other
  than the pinned one;
- that the kernel half of the address space stays private from EL0 beyond the
  descriptor permissions written here (`PXN`/`UXN`, `AP`, `WXN`).

## 2. Pinned profile

| Item | Value |
| --- | --- |
| Emulator | `qemu-system-aarch64` 11.1.4 |
| Machine | `-M virt-10.0,gic-version=3,virtualization=off,secure=off` |
| Accelerator | `-accel tcg,thread=single` |
| CPU / topology | `-cpu cortex-a72 -smp 1` |
| Memory | `-m 128` (RAM at `0x4000_0000`, 128 MiB) |
| Serial | PL011 at `0x0900_0000`, file-backed, no monitor |
| Crate | `kernel/m3-el0-probe` (its only binary requires the `image` feature) |
| Image | `<target dir>/aarch64-unknown-none-softfloat/release/m3-el0-probe` |
| Acceptance | `python3 scripts/m3_el0_smoke.py` |

The image is a separate crate with its own linker script, in the style of
`kernel/m2b-activation`: its ELF layout and private entry have nothing in common
with the M1 kernel's. A default `cargo build --workspace` compiles nothing from
this package; the smoke selects the features explicitly. The probe does not
enable the M2 `entry-probe` feature: that feature's vector table deliberately
has no resumable lower-EL route. It reuses only the reviewed M1 bootstrap layer
(startup assembly, `Uart`, panic banner, PSCI power-off).

### ELF layout

All addresses are physical and virtual (identity-mapped); the image is loaded
by QEMU's `-kernel` at `0x4008_0000`.

| PT_LOAD | Address | Size | Sections |
| --- | --- | --- | --- |
| R-X | `0x4008_0000` | `0x8000` | `.text.boot`, `.m3.vectors` at `0x4008_1000`, `.text` |
| R-- | `0x4008_8000` | `0x4000` | `.m3.el0.code` at `0x4008_8000`, EL0 read-only page at `0x4008_9000`, then Rust `.rodata` |
| RW- | `0x4008_c000` | `0x18000` | `.m3.data`, `.m3.bss` (five tables, stack page), `.m3.stack` (`__stack_top = 0x400a_4000`), file size 0 |

The linker script asserts every address and size at link time; the smoke
re-derives the same values from the image and from `llvm-nm`. The EL0 code and
read-only pages are file-backed data in the R-only segment and are **not**
executed there: EL0 executes them only through the user mapping.

## 3. Boot contract and composition

The composition root is `keruba_kernel_main(Uart)`, the same symbol the M1
trampoline (`arch_aarch64::boot::keruba_arch_entry`) calls at EL1h with a valid
EL1 stack, `.bss` zeroed, DAIF masked and one core running. Before touching any
translation state the image requires:

- `CurrentEL == EL1` and `SPSel == 1` (EL1h);
- `DAIF` all masked (checked again inside the trap handler);
- `MPIDR_EL1.Aff0 == 0` (the pinned `-smp 1` machine);
- `SCTLR_EL1.M == 0` (the fixed regime is installed exactly once, from off);
- `ID_AA64MMFR0_EL1.TGran4 != 0` (4 KiB granule supported).

Any other value is a panic banner and PSCI off; the image never tries to
salvage an unknown boot state.

## 4. Fixed translation regime

### Registers

| Register | Value | Meaning |
| --- | --- | --- |
| `MAIR_EL1` | `0x00ff` | attr0 `0xff` Normal inner+outer WB RA/WA; attr1 `0x00` Device-nGnRnE |
| `TCR_EL1` | `0xb590_3519` | T0SZ=25 (39-bit VA), TG0=4 KiB, IRGN0/ORGN0 WB RA/WA, SH0 inner, T1SZ=16, EPD1=1 (TTBR1 disabled), IPS=32-bit |
| `TTBR0_EL1` | `L1` physical address | page aligned, checked |
| `TTBR1_EL1` | `0` | unused because `EPD1=1` |
| `SCTLR_EL1` | set `M|C|I|WXN`, clear `A|SA|SA0|EE|E0E` | little-endian, W^X at EL1/EL0 for writable pages |

`SCTLR_EL1` is read-modify-written from its boot value: only the bits above are
changed. The smoke checks the disassembly of that sequence (the two `MRS`, the
`BIC`/`ORR` masks, the single `MSR`, and the two `TLBI VMALLE1` barriers).

### Tables

Five `#[repr(C, align(4096))]` BSS statics: `L1`, `L2_LOW`, `L2_RAM`, `L3_USER`,
`L3_IMAGE`, plus one 4 KiB `USER_STACK` page. The image checks that no two
tables share a page, every entry reads back after each store, and every
physical address is 4 KiB aligned and below 2^32 (the 32-bit IPS).

| Level | Index | Entry |
| --- | --- | --- |
| L1 | 0 | `L2_LOW` table (VA `0..1 GiB`) |
| L1 | 1 | `L2_RAM` table (VA `1..2 GiB`, covers RAM at `0x4000_0000`) |
| L2_LOW | 72 | 2 MiB Device block `0x0900_0000` (PL011), attr1, EL1 RW, PXN+UXN |
| L2_LOW | 256 | `L3_USER` table (VA `0x2000_0000`) |
| L3_USER | 0 | `0x4008_8000` page: EL0 RO+X, EL1 RO, PXN, UXN clear, nG |
| L3_USER | 1 | `0x4008_9000` page: EL0 RO+NX, EL1 RO, PXN+UXN, nG |
| L3_USER | 2 | EL0 stack page: EL0 RW+NX, EL1 RW, PXN+UXN, nG |
| L2_RAM | 0 | `L3_IMAGE` table |
| L2_RAM | 1..63 | plain 2 MiB Normal RW/NX blocks `0x4020_0000..0x4800_0000` |
| L3_IMAGE | 128..135 | image text pages `0x4008_0000..0x4008_8000`, EL1 RO+X |
| L3_IMAGE | 136..139 | R-only segment pages, EL1 RO+NX |
| L3_IMAGE | 140..163 | RW segment pages and kernel stack, EL1 RW+NX |

Descriptor encodings are pinned by compile-time assertions in `image.rs`:

    RAM block     0x0060_0000_0000_0701   Normal, inner-shareable, AF, EL1 RW, PXN+UXN
    Device block  0x0060_0000_0000_0405   Device-nGnRnE, AF, EL1 RW, PXN+UXN
    kernel text   0x0040_0000_0000_0783   Normal, EL1 RO, PXN clear, UXN set
    kernel RO     0x0060_0000_0000_0783   Normal, EL1 RO, PXN+UXN
    kernel RW     0x0060_0000_0000_0703   Normal, EL1 RW, PXN+UXN
    user code     0x0020_0000_0000_0fc3   Normal, EL0 RO, PXN set, UXN clear, nG
    user RO       0x0060_0000_0000_0fc3   Normal, EL0 RO, PXN+UXN, nG
    user RW       0x0060_0000_0000_0f43   Normal, EL0 RW, PXN+UXN, nG

Everything not listed is an invalid entry. Only the PL011 and RAM are mapped:
the GIC, the RTC and the rest of the `virt` MMIO space have no translation, so
touching them faults. The user mappings are at `0x2000_0000` (code),
`0x2000_1000` (read-only data) and `0x2000_2000..0x2000_3000` (stack, initial
`SP_EL0 = 0x2000_3000`); the code and read-only pages are marked not-global so a
future regime change cannot keep a stale user translation.

### Ordering

Before the system-register writes and after the `SCTLR_EL1.M` write the
assembly executes exactly `DSB SY; TLBI VMALLE1; DSB SY; ISB`. `IC IALLU; DSB SY;
ISB` in `__m3_el0_enter` makes the EL0 instruction bytes visible before ERET.
The probe does **no** data-cache maintenance for the tables or the EL0 code,
because the pinned TCG model does not model caches; on silicon the tables and
the written user bytes would need `DC CIVAC`/`IC IALLU` maintenance around the
regime change. That is a documented limitation, not something this probe
claims.

## 5. EL0 program

The bytes are written as exact `.word` instructions in
`kernel/m3-el0-probe/src/el0_user.s`; the smoke compares the whole code page
and read-only page against the same words, so the linked artifact and the
reviewed listing cannot drift.

Positive entry at code offset `0x00`:

    0x00  d2a40001  movz x1, #0x2000, lsl #16
    0x04  f2820001  movk x1, #0x1000           // x1 = 0x2000_1000
    0x08  b9400020  ldr  w0, [x1]              // w0 = 0x4b45_5255
    0x0c  d2a968a2  movz x2, #0x4b45, lsl #16
    0x10  f28a4aa2  movk x2, #0x5255           // x2 = 0x4b45_5255
    0x14  4a020003  eor  w3, w0, w2
    0x18  35000083  cbnz w3, fail
    0x1c  d503201f  nop
    0x20  d4000001  svc  #0                   // __m3_el0_svc_site
    0x24  14000000  b    .
    0x28  d4200020  brk  #1                   // fail path

Refused-write entry at code offset `0x40`:

    0x40  d2a40001  movz x1, #0x2000, lsl #16
    0x44  f2820001  movk x1, #0x1000           // x1 = 0x2000_1000
    0x48  aa1f03e2  mov  x2, xzr
    0x4c  f9000022  str  x2, [x1]              // __m3_el0_store_site
    0x50  d4200ee0  brk  #0x77                // must not run
    0x54  14000000  b    .

The code page (offsets `0x58..0x1000`) and the read-only page (after the one
`0x4b45_5255` word) are zero. EL0 itself writes nothing: the positive program
only loads; the refused program's store is the event under test. The pinned
labels are `__m3_el0_code` (`0x4008_8000` / VA `0x2000_0000`),
`__m3_el0_svc_site` (+`0x20`), `__m3_el0_refused` (+`0x40`),
`__m3_el0_store_site` (+`0x4c`) and `__m3_el0_rodata` (`0x4008_9000` / VA
`0x2000_1000`).

## 6. Transition, trap admission and return

`__m3_el0_enter(pc, sp, spsr)` is an AAPCS64 function that saves `x19..x29` and
`x30` on the EL1 stack (so the Rust caller's state survives both EL0 and the
handler), writes `ELR_EL1 = pc`, `SP_EL0 = sp`, `SPSR_EL1 = spsr`, executes
`IC IALLU; DSB SY; ISB`, and `ERET`s. `SPSR_EL1 = 0x3c0` is EL0t with D, A, I
and F masked and NZCV zero.

The vector table has sixteen 0x80-byte slots in architectural order. Fifteen
are terminal: they put a semantic kind in `x0` and branch to the Rust fail-stop,
which prints the banner and powers off. The one resumable slot is lower-EL
AArch64 synchronous at `+0x400`:

    sub sp, sp, #16
    stp x0, x1, [sp]          // the only EL0 registers the handler inspects
    mov x0, sp
    bl  m3_el0_trap
    add sp, sp, #16
    cbz x0, rejected
    <set ELR_EL1 = __m3_el0_resume>
    <set SPSR_EL1 = 0x3c5>    // EL1h, DAIF masked
    isb
    eret
  rejected:
    mov x0, #0x400             // sentinel: handler rejected the trap
    b   m3_el0_unexpected

The Rust handler (`m3_el0_trap`) does bounded work only and accepts exactly one
compiled event:

1. A load/check/store `HANDLER_ACTIVE` guard (never an atomic RMW, which can
lower to an unbounded exclusive-monitor retry loop). A nested exception panics.
2. Requires DAIF all masked on entry.
3. Reads `ESR_EL1`, `ELR_EL1`, `SPSR_EL1`, `SP_EL0`, `FAR_EL1` and the saved
`x0`/`x1` from the route's frame.
4. Compares them to the per-scenario expectation below; any mismatch returns 0
so the route fails closed instead of resuming.
5. On acceptance, stores the seven records with Relaxed ordering and publishes
`TRAP_COUNT = 1` with Release; the normal context reads it with Acquire.

The handler never writes `ELR_EL1` or `SPSR_EL1`: only the assembly route does,
so a handler bug cannot redirect the return.

| Field | `positive` | `refused-write` |
| --- | --- | --- |
| ESR | exactly `0x5600_0000` (EC `0x15`, IL, imm 0) | EC `0x24`, IL, WnR, DFSC `0x0f` (syndrome-validity fields ignored) |
| ELR_EL1 | `0x2000_0024` (SVC reports the next instruction) | `0x2000_004c` (abort reports the faulting instruction) |
| SPSR_EL1 | `0x3c0` | `0x3c0` |
| SP_EL0 | `0x2000_3000` | `0x2000_3000` |
| FAR_EL1 | ignored | `0x2000_1000` (the read-only page) |
| x0 | `0x4b45_5255` (the loaded word) | `0x2000_0040` (still the entry PC) |
| x1 | `0x2000_1000` | `0x2000_1000` |

After the return to EL1 the normal context re-checks `CurrentEL == 1`,
`SPSel == 1`, `SP_EL0 == 0x2000_3000`, DAIF all masked and exactly one trap
record, then prints the observation. In the positive scenario it also re-reads
the read-only page at EL1 and requires the same word EL0 loaded; in the
refused scenario it requires the permission fault and never re-enters EL0.

Note the architectural detail this probe pins: an SVC's `ELR_EL1` is already
the following instruction (no `+4` fixup), while an abort's is the faulting
instruction; and the ESR `WnR` bit of a data abort is bit 6 (bit 8 is `CM`).

## 7. Failure containment

Any unexpected exception kind (including `BRK`, lower-EL IRQ/FIQ/SError, and
any current-EL exception), a duplicate or nested trap, any state readback
mismatch, and any trap that does not match the compiled expectation go through
the M1 panic banner (`¡AY KERUBA!`) and PSCI `SYSTEM_OFF`. The handler has no
console access, no locks, no allocation, no loops over input, and no atomic RMW
in the image (the smoke disassembles it and rejects any exclusive-monitor
instruction). A wrong `refused-write` expectation therefore ends in a
non-zero-evidence panic, never a hang: the runner treats the banner as a
forbidden line, so both a hang and a wrong event fail.

## 8. Test contract

`scripts/m3_el0_smoke.py` (Python standard library only) is the acceptance test
for this image:

    python3 scripts/m3_el0_smoke.py                 # build + boot both scenarios
    python3 scripts/m3_el0_smoke.py --run           # interactive positive image
    python3 scripts/m3_el0_smoke.py --scenario refused-write --no-build
    python3 scripts/m3_el0_smoke.py --qemu /path/to/qemu-system-aarch64

Exit codes: `0` every scenario produced its exact lines, `1` a scenario failed
(wrong/missing/forbidden line, failed image check, build failure), `2` timeout,
`3` environment problem (no QEMU or pinned machine), `4` usage error.

Each scenario builds into its own Cargo target directory
(`target/m3-el0-smoke/build/<scenario>`), so it never overwrites the M1 image at
`target/<triple>/release/kernel` or another scenario's build; `--no-build`
resolves the image from the selected scenario's own directory. Logs default to
`target/m3-el0-smoke/`.

Before boot, the image must pass all of these:

- the M1 static ELF checks (`smoke.verify_elf`: ET_EXEC, AArch64, entry and
  first `PT_LOAD` at `0x4008_0000`, no interpreter/dynamic segment, all loads
  inside RAM);
- the exact R-X (`0x8000` at `0x4008_0000`) and R-- (`0x4000` at `0x4008_8000`)
  loads plus the RW load at `0x4008_c000`;
- the common marker `M3 EL0: probe complete` and its own mode marker
  (`M3 EL0 positive probe` / `M3 EL0 refused-write probe`), and neither the
  other mode's marker nor M1's `M1 panic-path probe` nor M2's
  `M2 entry: probe complete`;
- `llvm-nm`: `__m3_vectors = 0x4008_1000` and all sixteen slot labels at their
  offsets; `__m3_el0_code = 0x4008_8000`, `__m3_el0_svc_site = +0x20`,
  `__m3_el0_refused = +0x40`, `__m3_el0_store_site = +0x4c`,
  `__m3_el0_rodata = 0x4008_9000`; `__image_start = 0x4008_0000` and
  `__image_end = __stack_top = 0x400a_4000`; exactly one
  `__m3_el0_resume` inside the text segment; and the handler/fail-stop symbols;
- the EL0 code page and read-only page bytes through the PT_LOAD mapping equal
  the reviewed words above (every other word zero);
- `llvm-objdump`: no exclusive-monitor instruction anywhere; the exact
  `__m3_enable_mmu` token sequence (two `MRS`/one `MSR` of `SCTLR_EL1` and
  exactly two `TLBI VMALLE1`); the exact six-pair save/`IC IALLU`/`ERET` entry
  sequence and the six-pair restore/`RET` resume sequence; and the exact
  lower-EL AArch64 sync route with exactly one `ERET`, an `MSR` of `ELR_EL1`, an
  `MSR` of `SPSR_EL1` and the `0x3c5` immediate.

Runtime, the serial log must contain exactly the expected lines, in order,
with the panic banner forbidden (so a partially resumed fault fails):

`positive`:

    M3 EL0: boot ok, el=1 daif_masked=yes aff0=0
    M3 EL0: tables active, mair_ok=yes tcr_ok=yes ttbr0_ok=yes ttbr1_zero=yes mmu_on=yes wxn_set=yes
    M3 EL0: user pages mapped, code=0x20000000 code_word=0x4b455255 rodata=0x20001000 stack=0x20002000 sp=0x20003000
    M3 EL0: entering el0, pc=0x20000000 sp=0x20003000 spsr=0x3c0
    M3 EL0: returned to el1 current_el=1 sp_el0=0x20003000
    M3 EL0: svc trapped ec=0x15 imm=0 elr=0x20000024 elr_matches=yes spsr=0x3c0 sp_el0=0x20003000 x0=0x4b455255
    M3 EL0: el0 observed 0x4b455255 matches=yes el1_read=0x4b455255
    M3 EL0: probe complete, outcome=svc

`refused-write` (same first three lines, then):

    M3 EL0: entering el0, pc=0x20000040 sp=0x20003000 spsr=0x3c0
    M3 EL0: returned to el1 current_el=1 sp_el0=0x20003000
    M3 EL0: el0 write refused ec=0x24 dfsc=0xf wnr=yes far=0x20001000 far_matches=yes elr=0x2000004c elr_matches=yes spsr=0x3c0 sp_el0=0x20003000 x0=0x20000040
    M3 EL0: probe complete, outcome=refused-write

A QEMU exit status other than 0 after those lines is a failure. The runner also
rejects an M1 image or a mutated EL0 code word placed in a scenario directory
(the checks that make that true are the static checks above).

## 9. Evidence and external trust

The verification inventory records:

| Kind | Id |
| --- | --- |
| claim | `M3-EL0-PROBE` (`specified_unverified`) |
| proof obligations | `PO-M3-EL0-TABLES`, `PO-M3-EL0-TRAP`, `PO-M3-EL0-EL0ONLY` (all open) |
| trusted code | `TRUST-M3-EL0-ASM`, `TRUST-M3-EL0-UNSAFE`, `TRUST-M3-EL0-LINK`, plus the reused `BOOT-ENTRY-TCB`, `BOOT-MMIO-TCB`, `TRUST-PANIC-PATH` |
| external specifications | `SPEC-ARM-EXCEPTIONS`, `SPEC-ARM-VMSA`, `SPEC-PSCI` |
| hardware assumption | `HW-QEMU-VIRT-MMU` (the pinned invocation above) |
| tool assumption | `TOOL-RUST-LLVM-M3` |

In words: the table contents are reviewed Rust constants whose stores are read
back; the transition, enable, and trap-return assembly is reviewed line by line
and partly pinned in the smoke disassembly; the architecture's behavior
(descriptor fields, TCR/MAIR/SCTLR effects, exception entry, ERET, preferred
return addresses, fault syndrome fields) is external specification, not a proof.

## 10. References

- ARM Architecture Reference Manual for A-profile, ARMv8-A: exception model,
  vector table, `ELR_EL1`/`SPSR_EL1`/`ESR_EL1`/`FAR_EL1`, `ERET`.
- ARM VMSA-format translation tables: descriptor formats, `TCR_EL1`,
  `MAIR_EL1`, stage-1 permissions (`AP`, `PXN`, `UXN`, `WXN`), fault reporting.
- PSCI specification: `SYSTEM_OFF` over the HVC conduit.
- [M2 entry contract](m2-entry-contract.md) for the reviewed bootstrap layer
  and the architectural vector/ELR facts this probe reuses.
- [Linux compatibility plan](linux-compatibility.md) and `docs/contracts.md`
  for where the future M3 Linux-fixture milestone sits relative to this probe.
