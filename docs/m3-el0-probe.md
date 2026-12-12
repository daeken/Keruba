# Keruba M3 EL0 execution probe

This document is the normative contract for the first Keruba slice that runs
instructions at EL0: a separate opt-in image with fixed 4 KiB EL1 translation
tables, one pinned EL0 program (and a one-word off-site variant of it), and one
authenticated trap back to EL1. It is
the text `scripts/m3_el0_smoke.py` checks and the scope the verification
inventory records as `M3-EL0-PROBE`.

## 1. Scope and non-claims

The probe does exactly this, on the pinned QEMU machine only:

1. Checks the boot state the M1 trampoline promises: EL1h, all of DAIF masked,
   affinity 0, `SCTLR_EL1.M` clear, and `ID_AA64MMFR0_EL1.TGran4` reading
   `0b0000`, the encoding that states the 4 KiB granule is supported. The field
   is not a presence bit: `0b1111` means the granule is *not* supported, so the
   check requires it to be zero rather than non-zero.
2. Builds five fixed page tables in `.bss` and verifies every store by reading
   it back: an identity map of the image's own pages plus 2 MiB blocks covering
   `0x4020_0000..0x4800_0000`, one 2 MiB Device block for the PL011 at
   `0x0900_0000`, and one 2 MiB user region whose three pages are the EL0 code
   page, the EL0 read-only page and the EL0 stack page. The rest of the image's
   own 2 MiB block (`0x4000_0000..0x4008_0000` and `0x400a_4000..0x4020_0000`)
   is unmapped.
3. Installs the vector table, checks all sixteen exported slot labels against
   their architectural offsets, writes `VBAR_EL1`, and reads it back.
4. Enables the translation regime in hand-written assembly with the ordered
   `DSB SY; TLBI VMALLE1; DSB SY; ISB` sequence before the system-register
   writes and again after `SCTLR_EL1.M` is set, then reads `MAIR_EL1`, `TCR_EL1`,
   `TTBR0_EL1`, `TTBR1_EL1` and `SCTLR_EL1` back and requires the exact values.
5. Reads the EL0 program through its user virtual address (proving the map is
   live and points at the linked bytes) and enters EL0 at the compiled entry with
   `SP_EL0 = 0x2000_3000` and `SPSR_EL1 = 0x3c0`. In the two admitted builds it
   resumes at EL1 only after the trap handler has authenticated the compiled
   event exactly; the `reject` build (`svc #1`) and the `wrong-site` build
   (`svc #0` one word before the compiled site, so the ESR matches and the ELR
   does not) must not resume at all.
6. Prints the exact observation and powers the machine off through PSCI.

Four builds are accepted, each with its own pinned outcome:

| Scenario | Features | EL0 entry | Event |
| --- | --- | --- | --- |
| `positive` | `image` | `0x2000_0000` | EL0 reads the read-only word and executes `svc #0` at `0x2000_0020` |
| `refused-write` | `image,refused-write-probe` | `0x2000_0040` | EL0's control store to its own stack page succeeds, then its store to the read-only page gets a permission fault |
| `reject` | `image,reject-probe` | `0x2000_0080` | EL0 executes `svc #1`, which the handler refuses; the route fail-stops at the banner |
| `wrong-site` | `image,wrong-site-probe` | `0x2000_0000` | the same program with `svc #0` at `0x2000_001c`: the ESR matches but the ELR is one word off the compiled site, so the handler refuses it and the route fail-stops at the banner |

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
  descriptor permissions written here (`PXN`/`UXN`, `AP`, `WXN`);
- that any unadmitted exception other than the two covered mismatches is
  contained: the `reject` build (`svc #1`) and the `wrong-site` build (`svc #0`
  off its compiled site) show that those mismatches take the fail-stop path
  instead of resuming, and nothing more.

## 2. Pinned profile

| Item | Value |
| --- | --- |
| Emulator | `qemu-system-aarch64` 11.1.4 (the runner refuses any other release) |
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
this package; the smoke selects the features explicitly. The image is
release-only: its fixed addresses and segment budgets are sized for release code,
so the workspace check leaves the crate out of unoptimised builds through the
crate's `[package.metadata.keruba] release-only` declaration, and a direct
unoptimised build is refused by `build.rs` before the link with an explicit
message. The probe does not enable the M2 `entry-probe` feature: that feature's
vector table deliberately has no resumable lower-EL route. It reuses only the reviewed M1
bootstrap layer (startup assembly, `Uart`, panic banner, PSCI power-off).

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
- `ID_AA64MMFR0_EL1.TGran4 == 0b0000` (the encoding that says the 4 KiB granule
  is supported; `0b1111` would say it is not, any other value is reserved).

Any other value is a panic banner and PSCI off; the image never tries to
salvage an unknown boot state.

## 4. Fixed translation regime

### Registers

| Register | Value | Meaning |
| --- | --- | --- |
| `MAIR_EL1` | `0x00ff` | attr0 `0xff` Normal inner+outer WB RA/WA; attr1 `0x00` Device-nGnRnE |
| `TCR_EL1` | `0xb590_3519` | T0SZ=25 (39-bit VA), TG0=4 KiB, IRGN0/ORGN0 `0b01` (write-back, read-allocate, write-allocate; `0b11` is the no-write-allocate encoding), SH0 inner, T1SZ=16, EPD1=1 (TTBR1 disabled), IPS=32-bit |
| `TTBR0_EL1` | `L1` physical address | page aligned, checked |
| `TTBR1_EL1` | `0` | unused because `EPD1=1` |
| `SCTLR_EL1` | set `M|C|I|WXN`, clear `A|SA|SA0|EE|UCI` | EL1 data accesses little-endian, W^X at EL1/EL0 for writable pages |

`SCTLR_EL1` is read-modify-written from its boot value: only the bits above are
changed. The `BIC` mask is `0x0600_001a`, which is bits 1, 3, 4, 25 and 26 —
`A`, `SA`, `SA0`, `EE` and `UCI`. `EE` is the endianness of explicit data
accesses at EL1, which is what the "EL1 data accesses little-endian" column
rests on. Bit 24 is `E0E`, the same setting for explicit data accesses at EL0:
a writable field, not a reserved bit. This mask does not clear it, and the probe
neither sets nor asserts it, so it is inherited clear from the boot value: the
pinned machine's pre-MMU word, the one `kernel/m3-fixture-probe` records in
`M3FP_BOOT_SCTLR` and its runner pins at `0xc50838`, has bit 24 clear. It stays
deliberately outside this contract. The positive run still checks that
inherited value by consequence: EL0 loads the read-only word with `ldr w0`,
and both the program and the handler compare it against `0x4b45_5255`, so a
model booting with `E0E` set would take the fail path and the smoke would
refuse. The smoke checks the disassembly of that sequence: the two `MRS`, the
exact `BIC`/`ORR` operands (`mov`/`movk` pairs producing `0x0600_001a` and
`0x0008_1005`), the single `MSR` of the ORR result, and the two `TLBI VMALLE1`
barriers.

### Tables

Five `#[repr(C, align(4096))]` BSS statics: `L1`, `L2_LOW`, `L2_RAM`, `L3_USER`,
`L3_IMAGE`, plus one 4 KiB `USER_STACK` page. The image checks that no two
tables share a page, every entry reads back after each store, and every
physical address is 4 KiB aligned and below 2^32 (the 32-bit IPS). `USER_STACK`
is a `repr(C, align(4096))` static of exactly one page, so no other static can
share it: it is the same physical page EL1 maps at `0x2000_2000` and EL0 uses
as its stack, initially from `SP_EL0 = 0x2000_3000` down.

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

Everything not listed is an invalid entry. Only the PL011 and the listed RAM
pages/blocks are mapped: the GIC, the RTC and the rest of the `virt` MMIO space
have no translation, and neither does RAM below the image, the tail of the
image's own 2 MiB block, or RAM at `0x4800_0000` and above, so touching any of
them faults. The user mappings are at `0x2000_0000` (code),
`0x2000_1000` (read-only data) and `0x2000_2000..0x2000_3000` (stack, initial
`SP_EL0 = 0x2000_3000`); the code and read-only pages are marked not-global so a
future regime change cannot keep a stale user translation.

### Ordering

Before the system-register writes and after the `SCTLR_EL1.M` write the
assembly executes exactly `DSB SY; TLBI VMALLE1; DSB SY; ISB`. `IC IALLU; DSB SY;
ISB` in `__m3_el0_enter` makes the EL0 instruction bytes visible before ERET.
The probe does **no** data-cache maintenance for the tables, because the pinned
TCG model does not model caches; on silicon the table stores would need
`DC CIVAC` maintenance before the regime change. The EL0 program and read-only
pages are link-time file contents, not data this image writes at run time, so
the instruction-cache invalidate is the only maintenance they receive; that the
loader's own writes are visible before the first ERET is assumed from QEMU
`-kernel`, not tested here. That is a documented limitation, not something this
probe claims.

## 5. EL0 program

The bytes are written as exact `.word` instructions in
`kernel/m3-el0-probe/src/el0_user.s` (positive, refused-write and reject) and
`kernel/m3-el0-probe/src/el0_wrong_site.s`, whose only difference is the `0x1c`
word; the smoke compares the whole code page and read-only page against the
same words, so the linked artifact and the reviewed listing cannot drift.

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
    0x44  f2840001  movk x1, #0x2000           // x1 = 0x2000_2000 (stack page)
    0x48  d2a968a2  movz x2, #0x4b45, lsl #16
    0x4c  f28a4aa2  movk x2, #0x5255           // x2 = 0x4b45_5255
    0x50  f9000022  str  x2, [x1]              // control store: must succeed
    0x54  f2820001  movk x1, #0x1000           // x1 = 0x2000_1000 (read-only)
    0x58  f9000022  str  x2, [x1]              // __m3_el0_store_site, faults
    0x5c  d4200ee0  brk  #0x77                // must not run
    0x60  14000000  b    .

The first store is a control: it writes the same word to the program's own
RW/NX stack page, which must succeed, so a mapping where every EL0 store faults
for the wrong reason is caught instead of being read as the event. After the
trap, EL1 reads that word back through the user mapping and requires it; only
then is the faulting store's syndrome the evidence.

Rejection entry at code offset `0x80` (the `reject` build enters here):

    0x80  d4000021  svc  #1                   // __m3_el0_reject, refused by the handler
    0x84  14000000  b    .                   // never reached

Wrong-site payload (the `wrong-site` build enters at `0x00`): the positive
program with the `nop` at offset `0x1c` replaced by `svc #0`, so the code page
carries the SVC word at both `0x1c` and `0x20`. The trap at `0x1c` reports the
same `ESR_EL1 = 0x5600_0000`, `SPSR_EL1 = 0x3c0`, `SP_EL0 = 0x2000_3000`,
`x0 = 0x4b45_5255` and `x1` as the positive event, but `ELR_EL1 = 0x2000_0020`
instead of `0x2000_0024`. Only the admission's ELR comparison separates it from
the admitted event, so this build must not resume.

The code page (offsets `0x88..0x1000`) and the read-only page (after the one
`0x4b45_5255` word) are zero. In the positive build EL0 only loads and traps;
in the wrong-site build it loads and traps at `0x1c` before reaching the
compiled site; in the refused-write build it writes once by design to its own
stack page and once to the read-only page; the rejection program's `svc #1` is
the near-miss the handler must refuse. The pinned labels are `__m3_el0_code`
(`0x4008_8000` / VA `0x2000_0000`), `__m3_el0_svc_site` (+`0x20`),
`__m3_el0_refused` (+`0x40`),
`__m3_el0_store_site` (+`0x58`), `__m3_el0_reject` (+`0x80`) and
`__m3_el0_rodata` (`0x4008_9000` / VA `0x2000_1000`). Every build reads the SVC,
store and rejection site words through the user mapping before entry and
requires the compiled encodings; the wrong-site build additionally requires the
SVC word at `+0x1c` and the unmodified site at `+0x20`.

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
| ELR_EL1 | `0x2000_0024` (SVC reports the next instruction) | `0x2000_0058` (abort reports the faulting instruction) |
| SPSR_EL1 | `0x3c0` | `0x3c0` |
| SP_EL0 | `0x2000_3000` | `0x2000_3000` |
| FAR_EL1 | ignored | `0x2000_1000` (the read-only page) |
| x0 | `0x4b45_5255` (the loaded word) | `0x2000_0040` (still the entry PC) |
| x1 | `0x2000_1000` | `0x2000_1000` |

After the return to EL1 the normal context re-checks `CurrentEL == 1`,
`SPSel == 1`, `SP_EL0 == 0x2000_3000`, DAIF all masked and exactly one trap
record, then prints the observation. In the positive scenario it also re-reads
the read-only page at EL1 and requires the same word EL0 loaded; in the
refused scenario it requires the permission fault, reads the control store's
word back from `0x2000_2000` and publishes it as `stack_word`, and never
re-enters EL0.

In the `reject` scenario nothing returns. That build compiles the positive
expectation and enters the program at `0x2000_0080`, which executes `svc #1`.
The immediate is part of the admitted event, so the handler compares
`ESR_EL1 = 0x5600_0001` against the compiled `0x5600_0000`, returns 0, and the
route takes its rejected branch: `x0 = 0x400` (the rejection sentinel) into
`m3_el0_unexpected`. The machine prints the banner with the captured
`ESR_EL1 = 0x5600_0001` and `ELR_EL1 = 0x2000_0084` and powers off. A handler
that admitted the near-miss, or a route that resumed anyway, would print a
`returned to el1` or `probe complete` line, which the runner rejects. This is
the evidence that the rejection path is taken for an ESR mismatch.

In the `wrong-site` scenario nothing returns either, but the mismatch is the
ELR rather than the ESR. The build compiles the positive expectation and enters
at `0x2000_0000`; the `svc #0` at `0x2000_001c` reports `ESR_EL1 = 0x5600_0000`,
which matches, and `ELR_EL1 = 0x2000_0020`, one word before the compiled
`0x2000_0024`. Every other admission field matches, so the ESR comparison
passes and the ELR comparison fails (the source compares the ESR first and the
ELR second; the release comparison chain happens to end on the ESR). The
handler returns 0, and the route takes the rejected branch: the banner prints
`kind=1024 esr=0x56000000 elr=0x20000020 spsr=0x3c0`. A handler that
authenticated the ESR without the ELR would resume and print a `returned to
el1` line instead, which the runner rejects. Together with `reject`, this
covers two of the ways the compiled event can be near-missed (the ESR and the
ELR). `SPSR_EL1`, `SP_EL0`, `FAR_EL1` where it is not masked out, and the saved
`x0`/`x1` are admission fields too; no build exercises a mismatch in those.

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
non-expected panic, never a hang: in the `positive` and `refused-write`
scenarios the runner treats the banner as a forbidden line, so both a hang and
a wrong event fail. The `reject` and `wrong-site` scenarios invert that: each
requires its pinned banner line with that syndrome and forbids any `returned to
el1` or `probe complete` line, so an admitted near-miss fails too. The runner
checks the expected lines for presence and order; it does not count how many
times an expected line appears, so a repeated banner would not by itself fail
the run. The banner reports the exception kind, `ESR_EL1`, `ELR_EL1` and `SPSR_EL1`;
`FAR_EL1` is not restated on this path (the handler records it only as part of
an accepted trap).

## 8. Test contract

`scripts/m3_el0_smoke.py` (Python standard library only) is the acceptance test
for this image:

    python3 scripts/m3_el0_smoke.py                 # build + boot all four scenarios
    python3 scripts/m3_el0_smoke.py --run           # interactive positive image
    python3 scripts/m3_el0_smoke.py --scenario reject --no-build
    python3 scripts/m3_el0_smoke.py --scenario wrong-site --no-build
    python3 scripts/m3_el0_smoke.py --scenario refused-write --no-build
    python3 scripts/m3_el0_smoke.py --qemu /path/to/qemu-system-aarch64

Exit codes: `0` every scenario produced its exact lines, `1` a scenario failed
(wrong/missing/forbidden line, failed image check, build failure), `2` timeout,
`3` environment problem (no QEMU, a QEMU release other than the pinned
`11.1.4`, or no pinned machine), `4` usage error.

Each scenario builds into its own Cargo target directory
(`target/m3-el0-smoke/build/<scenario>`), so it never overwrites the M1 image at
`target/<triple>/release/kernel` or another scenario's build; `--no-build`
resolves the image from the selected scenario's own directory. Logs default to
`target/m3-el0-smoke/`.

Before boot, the image must pass all of these:

- the M1 static ELF checks (`smoke.verify_elf`: ET_EXEC, AArch64, entry and
  first `PT_LOAD` at `0x4008_0000`, no interpreter/dynamic segment, all loads
  inside RAM), plus this runner's own check that `EI_CLASS` is 2 (64-bit),
  `EI_DATA` is 1 (little-endian) and `EI_VERSION` is 1;
- exactly three `PT_LOAD`s and no others: R-X (`0x8000` at `0x4008_0000`), R--
  (`0x4000` at `0x4008_8000`) and RW (`0x4008_c000`, memory size `0x18000`). The
  RW segment is zero-initialised, so its memory size is pinned and its file
  size only has to fit; the other two have equal file and memory sizes;
- the common marker `M3 EL0: probe complete` and its own mode marker
  (`M3 EL0 positive probe` / `M3 EL0 refused-write probe` / `M3 EL0 reject
  probe` / `M3 EL0 wrong-site probe`), and neither of the other modes' markers
  nor M1's
  `M1 panic-path probe` nor M2's `M2 entry: probe complete`;
- `llvm-nm`: `__m3_vectors = 0x4008_1000` and all sixteen slot labels at their
  offsets; `__m3_el0_code = 0x4008_8000`, `__m3_el0_svc_site = +0x20`,
  `__m3_el0_refused = +0x40`, `__m3_el0_store_site = +0x58`,
  `__m3_el0_reject = +0x80`, `__m3_el0_rodata = 0x4008_9000`;
  `__image_start = 0x4008_0000` and
  `__image_end = __stack_top = 0x400a_4000`; exactly one
  `__m3_el0_resume` inside the text segment; and the handler/fail-stop symbols;
- the EL0 code page and read-only page bytes through the PT_LOAD mapping equal
  the reviewed words above (every other word zero), with the `wrong-site` build
  replacing the `0x1c` word by `svc #0`;
- `llvm-objdump`: no exclusive-monitor or LSE atomic instruction anywhere;
  the exact `__m3_enable_mmu` token sequence (two `MRS`/one `MSR` of `SCTLR_EL1` and
  exactly two `TLBI VMALLE1`), followed by the exact `BIC`/`ORR` operands
  after the second `SCTLR_EL1` read — `mov x4, #0x1a`, `movk x4, #0x600,
  lsl #16`, `bic x3, x3, x4`, `mov x5, #0x1005`, `movk x5, #0x8, lsl #16`,
  `orr x3, x3, x5`, `msr SCTLR_EL1, x3`; the exact six-pair save/`IC
  IALLU`/`ERET` entry sequence and the six-pair restore/`RET` resume sequence;
  and the exact lower-EL AArch64 sync route with exactly one `ERET`, an `MSR` of
  `ELR_EL1`, an `MSR` of `SPSR_EL1` and the `0x3c5` immediate.

`llvm-nm` and `llvm-objdump` are the ones installed beside the compiler cargo
would run (`RUSTC`/`CARGO_BUILD_RUSTC` when set, otherwise `rustc` on PATH,
selected by `scripts/rust_tools.py`), so a compiler override cannot build the
image and leave another compiler's tools checking it; a tool that cannot answer
fails the image check instead of passing it, and a set `RUSTC_WRAPPER`,
`RUSTC_WORKSPACE_WRAPPER` or `CARGO_BUILD_RUSTC_WRAPPER` is refused as an
environment problem (exit 3) because the wrapper can leave the compiler
unidentified. This script does not verify that
compiler against `rust-toolchain.toml` - `scripts/x86_smoke.py` is the smoke
with the pin guard - so no evidence here names a compiler version.

Runtime, the serial log must contain the scenario's expected lines in order.
Every other `M3 EL0:` line is forbidden, and so is the panic banner unless it
is one of the expected lines (only `reject` and `wrong-site` expect it):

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
    M3 EL0: el0 write refused ec=0x24 dfsc=0xf wnr=yes far=0x20001000 far_matches=yes elr=0x20000058 elr_matches=yes spsr=0x3c0 sp_el0=0x20003000 x0=0x20000040 stack_word=0x4b455255
    M3 EL0: probe complete, outcome=refused-write

`reject` (same first three lines, then):

    M3 EL0: entering el0, pc=0x20000080 sp=0x20003000 spsr=0x3c0
    ¡AY KERUBA! kernel panic: M3 EL0: unexpected exception kind=1024 esr=0x56000001 elr=0x20000084 spsr=0x3c0

`wrong-site` (same first three lines, then):

    M3 EL0: entering el0, pc=0x20000000 sp=0x20003000 spsr=0x3c0
    ¡AY KERUBA! kernel panic: M3 EL0: unexpected exception kind=1024 esr=0x56000000 elr=0x20000020 spsr=0x3c0

The banner's following `  at <file>:<line>:<col>` line is not matched (the
source line moves with edits); the message and syndrome are.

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
