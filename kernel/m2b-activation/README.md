# M2b activation-only image

Private to the M2b activation slice. `docs/m2b-platform.md` remains the
normative platform contract; this file records what this image is, what it
claims, and what it deliberately does not claim. Nothing here is shared with
the M1 bootstrap, the M2 entry probe, the authority model or the planner.

## Status

**Static-inspection checkpoint.** The image is built and audited as an exact
three-segment ELF. **No script launches it, not even paused.** There is no
admission check, no receipt, no proof, no hardware result, no EL0 transition
and no ABI claim. `docs/m2b-platform.md` section 1 requires a qualified
same-child launcher that does not exist yet; until it does, running this image
would not be an admissible observation.

## Isolation

* Opt-in crate `kernel/m2b-activation`: `#![no_std]`, `#![no_main]`, no
dependencies, no public API, no shared code or linker script with M1/M2.
* The only bin (`m2b-activation`) requires the `image` feature, so a default
  workspace build compiles nothing from this package.
* `src/aarch64.rs` owns every `unsafe` block: fixed-address volatile reads, the
  slice over the linked table description, and the park loop. There is no
  allocator, capability or authority object, mapping API, MMIO service,
  receipt or timer use. The active table pages remain writable; the reviewed
post-switch path does not write to them.
* `src/other_arch.rs` is an inert stub. The package's `image` feature can be
  compiled in isolation for `x86_64-unknown-none`, but that output is not the
  AArch64 activation image and is never accepted by the static check.

## Exact layout

The linker script asserts every address and size below, the guest re-checks the
linked bounds at run time, and `scripts/m2b_activation_static.py` decodes the
same facts from the file independently. That check also binds each allocated
section to exactly one `PT_LOAD` (memory bounds against `p_memsz`, file bounds
against `p_filesz` and the file, and `sh_offset == p_offset + (sh_addr -
p_vaddr)`), and compares every disassembled instruction's bytes to the loader's
bytes at the same address.

| LOAD | permissions | address | file | memory |
| --- | --- | --- | --- | --- |
| RX | `R-X` | `0x4008_0000` | `0x4000` | `0x4000` |
| RO | `R--` | `0x4008_4000` | `0x1000` | `0x1000` |
| RW | `RW-` | `0x4008_5000` | `0x8` | `0x1_1000` (8 B data + BSS + 64 KiB stack) |

Sections: `.m2b_rx` (`0x4000`, entry + vectors + helpers + literal pools),
`.m2b_ro` (`0x1000`), `.m2b_data` (8 B, `M2B_DATA`), `.m2b_bss` (zeroed by the
entry, `[0x4008_5008, 0x4008_5048)` real bytes, padded to the stack bottom),
`.m2b_stack` (64 KiB NOLOAD, top `0x4009_6000` = image end). No interpreter, no
dynamic section, no relocations, no notes, no orphan sections.

Fixed RO page: descriptor `0x4008_4000..0x4008_4140` (40 words, 320 bytes),
table description `0x4008_4140..0x4008_4380` (36 entries), 21-byte marker
`0x4008_4380..0x4008_4395`, zero padding to `0x4008_5000`.

Fixed RX content: `_start` at `0x4008_0000`, the 16-slot stackless vector table
at `0x4008_1000` (each slot a direct `B` to the park), then the writer, the
scanner and the Rust preflight with its literal pools; used end `0x4008_2100`.

### Descriptor

One linked, read-only `[u64; 40]`: magic `KRBM2BDS`, version 1, profile
`virt10-m/2b-v1`, size 320, the four inert C1 manifest fields, the RAM bank
`0x4000_0000..0x4800_0000`, the prefix `0x4000_0000..0x4008_0000`, the image
span, the arena `0x4020_0000..0x4021_0000`, the pool
`0x4400_0000..0x4400_2000`, and the ten reviewed non-RAM spans. The guest
compares the whole thing against compiled constants; nothing indexes or
dereferences a descriptor field.

### Table description

Thirty-six `{ u32 offset, u32 reserved, u64 value }` entries in ascending
offset order inside the 16-page arena at `0x4020_0000`: six next-level links
(`0x0000 -> p1`, `0x0008 -> p3`, `0x1240 -> p2`, `0x3000 -> p4`,
`0x3008 -> p5`, `0x3400 -> p6`) and thirty leaves — the PL011 identity page
(Device-nGnRnE, RW, XN), four EL1-only RX image pages, one RO page, seventeen
RW pages covering data/BSS/stack, and seven RW/NX identity-mapped arena pages.
The scratch L3 backing page at PA `0x4020_6000` contains only zero descriptors,
so the scratch VA `0x5000_0000` is invalid. Arena pages 7..15 and the pool have
no mapping.

## Execution order

1. `MSR DAIFSet, #0xf`; `ISB`.
2. Cold checks before any store or stack: `CurrentEL == EL1`, `SPSel == 1`,
   `MPIDR` Aff0-3 zero, `DAIF` masked, `MIDR == 0x410f_d083`, `MMFR0`
   `PARange == 4` and `TGran4 == 0`, `SCTLR_EL1` `EE|I|C|M` clear.
3. `VBAR_EL1` install, `ISB`, readback.
4. The single GIC access in the image: one aligned 32-bit read of
   `GICR_CTLR` at `0x080a_0000`; `EnableLPIs` (bit 0) must be clear.
5. Fixed `SP = 0x4009_6000` (checked against the literal first), then explicit
   BSS zeroing with alignment, order and exact pre-store bounds: the range must
   start at or above `0x4008_5008` and end at or below `0x4008_6000`, checked
   before the first BSS store.
6. Rust preflight: linked bounds, linked descriptor, table description, arena
   write and full 16-page readback. Every failure returns non-zero.
7. `DSB SY`; `IC IALLU`; `DSB SY`; `ISB`; then `MAIR_EL1`, `TCR_EL1`,
   `TTBR0_EL1`, `TTBR1_EL1 = XZR`, `ISB`, and a readback of each while
   translation is still off.
8. `DSB SY`; `TLBI VMALLE1`; `DSB SY`; `ISB`; then exactly one `SCTLR_EL1`
   write whose next instruction is `ISB` (no instruction between the literal
   load and the write).
9. Post-MMU observations: `SCTLR/TCR/MAIR/TTBR0/TTBR1/VBAR/CurrentEL/SPSel/DAIF`
   readbacks, the descriptor magic read through the RO mapping, one stack push
   and pop, the seven-page table scan through the RW mapping, and the RW data
   and eight BSS words. No store other than the one stack word.
10. Only then: private PL011 setup (`CR = 0`, interrupt clear/mask, 115200
    8N1, `CR = UARTEN|TXE|RXE`), the exact 21-byte marker
    `M2B-ACTIVATE-ONLY OK\n` with a 1,000,000-iteration bounded `TXFF` wait,
    `x1`-`x3` cleared, `DSB SY`, one `HVC #0` with `PSCI SYSTEM_OFF` in `x0`,
    and a `B` to the park in case the `HVC` returns.
11. A failed check branches to the silent, stackless terminal park (`WFE`,
    then branch back to `WFE`). Every vector that can be fetched does the same.
    Faults before vector setup or during a broken walk may not reach that park;
    a future runner must fail on missing success or timeout.

## Trust premises (not results)

The guest cannot establish these; they are supplied by the launch policy and
the reviewed machine configuration:

* a future launch must load the image at the exact physical addresses above
  with the reviewed QEMU build, one CPU, 128 MiB, and no bus master reaching the
  pool;
* pre-MMU stores are non-cacheable, with no inherited stale valid data or
  unified-cache lines and no inherited dirty state. Instruction cache
  invalidation and TLBI do not establish that premise;
* the physical RAM map is the declared one; the ten non-RAM spans are the
  reviewed exclusions;
* a successful `GICR_CTLR` read/check would establish `EnableLPIs == 0` only at
  that moment. Lifetime exclusion relies on the pinned machine configuration
  and the absence of any later GIC write or mapping.

### Why the exact pre-activation TLBI stays

`MAIR_EL1` encodes the two attributes this regime needs: `0xff` is Normal
memory, Inner and Outer Write-Back non-transient with Read-Allocate and
Write-Allocate, and `0x00` is Device-nGnRnE (Arm DDI0601 2026-09, `MAIR_EL1`,
https://support.arm.com/documentation/ddi0601/2026-09/AArch64-Registers/MAIR-EL1--Memory-Attribute-Indirection-Register--EL1-).
The same reference records that `MAIR_EL1` may be cached in TLBs, and `TCR_EL1`
and the `TTBR` registers are translation state in the same sense. The one
`DSB SY; TLBI VMALLE1; DSB SY; ISB` sequence before the `SCTLR_EL1` write is
therefore a requirement of the design, not ceremonial ordering: it discards
cached translation and attribute state a stale walk could otherwise reuse.

A run cannot substitute for it. Booting this image identity-mapped and
printing the marker would show only that some translation regime worked; it
would not evidence stale-translation or cached-attribute behaviour, so a green
run must not relax this sequence or the check that pins it. The static check
requires exactly one `TLBI VMALLE1`, with `DSB SY` on both sides and `ISB`
after it, immediately before the single `SCTLR_EL1` write.

## Reproduce

```
bash scripts/m2b_activation_build.sh
```

Builds `aarch64-unknown-none-softfloat` with the pinned Rust 1.100.1 into
`target/m2b-activation-static/` and runs `scripts/m2b_activation_static.py`
on the linked ELF. It never starts QEMU. Exit codes: `0` every static check
passed, `1` a build or check failure, `3` unusable environment (wrong toolchain,
missing target core, missing pinned disassembler, or a compiler override set),
`4` called with arguments.

This pipeline pins the compiler `PATH` resolves and deliberately does not
follow `RUSTC`. Cargo does honour `RUSTC` and `CARGO_BUILD_RUSTC`, and a
`RUSTC_WRAPPER`, `RUSTC_WORKSPACE_WRAPPER` or `CARGO_BUILD_RUSTC_WRAPPER` can
pick or wrap the compiler itself, so the audit and the build it examines are
self-consistent only while all of them are unset: an image built under one of
them is one whose compiler the version check and the `llvm-objdump` of this
audit would not name. Both the build script and the static check therefore
refuse a set variable with exit `3`, before a build and before the audit reads
any tool, rather than accept a compiler the evidence cannot speak for. The smoke scripts
share a different rule - `scripts/rust_tools.py`, which does follow `RUSTC` and
says so - and that rule has its own host tests in
`scripts/rust_tools_test.py`.

Pinned artifact of the reviewed source: 27,888 bytes,
sha256 `206b136bb99eed10d1f4132c4f6af19760ab298c29daf267d9c750482cc5b074`.

The static check decodes the ELF header, program headers, sections and symbols
with its own reader (not the toolchain's), binds every allocated section to one
`PT_LOAD` as described above, and compares the 40 descriptor words and all 36
table entries to a checker-owned expectation. It disassembles the image with
the `llvm-objdump` shipped in the pinned toolchain (LLVM 23.1.5-rust-1.100.1),
requires each reported line's bytes to equal the loader's bytes, and checks
local instruction sequences only: initial DAIF mask/ISB, `IC IALLU` and the
MAIR/TCR/TTBR writes, `TLBI VMALLE1`/`SCTLR_EL1` with barriers, and the PSCI
call and unconditional branch to park. The section/load binding has its own
synthetic regression (`scripts/m2b_activation_static_test.py`), including
split, ambiguous, offset-mismatched and file-claimed `NOBITS` views.

The independent review of the exact ELF above additionally traced the linked
paths for the GIC/UART addresses, BSS and stack bounds, preflight, register
readbacks, post-switch loads and fail-closed marker path. The static lint does
not verify those paths, cover all instructions or prove dynamic ordering. Host
checks ran; no guest instruction ran.

## Not established

* No execution of any kind: no cold-entry result, no post-switch value, no
  marker on a real serial port, no PSCI shutdown.
* No formal proof, no Verus model, no inventory promotion; the M2b contract
  stays `specified_unverified`.
* No admission path, launcher or receipt; the pool and spare table pages are
  unmapped only under the launch premises above.
* No TLB, cache, barrier or ATM observation; barriers are checked as
  instructions in order, not as hardware effects. In particular nothing here,
  and no future identity-mapped run of this image, establishes how cached
  translations or cached `MAIR_EL1` attributes would behave; that needs
targeted experiments, not a marker.
* No hardware result: this is the pinned QEMU `virt-10.0` profile only.
* The PL011 `TXFF` wait is bounded but untested; a stuck transmitter parks
  instead of dropping bytes, which is a design choice, not a measured
  behaviour.
* The single `HVC` conduit is untested. If it returns, the caller branches
  to the park; there is no claim about other monitor behavior.
