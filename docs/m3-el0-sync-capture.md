# M3: lower-AArch64 synchronous capture fragment

Status: **specified, unverified**. Inventory row `M3-EL0-SYNC-CAPTURE =
specified_unverified`. Gate: `bash crates/el0-sync-capture/check.sh`.

This page is the normative contract for one non-bootable AArch64 `ET_REL`
object: the instruction sequence intended as the direct target of the future
`VBAR_EL1 + 0x400` (lower AArch64 synchronous) vector slot. It captures the
interrupted context and hands the frame address to a private composition
continuation, and it does nothing else.

## 1. Scope, and what is deliberately absent

Present: one assembly fragment (`crates/el0-sync-capture/src/capture.S`),
assembled by the pinned toolchain into the crate object, one exported entry
symbol, one local non-returning park, and exactly one unresolved external edge.

Absent by design, and checked to be absent:

- no vector table, no `VBAR_EL1` write, and no installation path;
- no image, linker script, launcher, loader or guest: the artifact is `ET_REL`
  with no program headers and entry `0x0`;
- no `eret`, no `ret`, no call (`bl`/`blr`/`br`) and no exception entry
  instruction;
- no `eret`-based resume, no restoration, no dispatcher, no scheduler, no
  allocator, no MMIO, no user access, no fixture bytes and no PC fixup;
- no FP/SIMD instruction (the argument list is GPR-only and the target is
  soft-float, which alone does not constrain EL0 - see §5).

This object retires one code-generation and ABI risk. It is not evidence that
lower-EL entry works, that a context is authenticated, or that user memory is
owned.

## 2. The frame, and the exact sequence

The caller (the future vector slot) must already hold EL1h with a private,
16-byte-aligned, mapped and capacity-checked `SP_EL1` and an exclusive one-PE
exception path. The fragment itself checks none of that; it is a precondition,
not a claim.

The frame is 0x120 bytes below the entry `SP`, always aligned: 0x120 is a
multiple of 16, and the only `SP` write in the object is that one subtraction.
GPR `i` is saved at `8*i` for `i` in 0..=30 (`x0`..`x30` at `0x00`..`0xf0`), then
the five special registers:

| slot | register |
| ---- | -------- |
| `0xf8` | `SP_EL0` |
| `0x100` | `ELR_EL1` |
| `0x108` | `SPSR_EL1` |
| `0x110` | `ESR_EL1` |
| `0x118` | `FAR_EL1` |

`FAR_EL1` is diagnostic: it may be invalid or meaningless for a given
syndrome, and it is never a pointer, an address for a later access, or
authority of any kind.

The 33 instructions, in order:

1. `sub sp, sp, #0x120` - the whole frame, before any register is touched;
2. fifteen `stp` pairs covering `x0..x29` at `0x00`..`0xe0`, then
   `str x30, [sp, #0xf0]` - all 31 GPRs are saved before any of them is
   reused;
3. five `mrs`/`str` pairs, each reading one special register into `x0` and
   storing it at its slot above, in table order;
4. `mov x0, sp` - the continuation's only argument is the frame address;
5. `adrp`/`add` of the local park into `x1`, then `mov x30, x1` - the live LR
   is replaced before the branch, so a continuation that returns lands in the
   park instead of resuming the interrupted lower-EL context at EL1;
6. `b KerubaEl0SyncContinuation` - the single external edge;
7. the park: `b KerubaEl0SyncCapturePark` at `0x80`, one self-branch.

## 3. The seam

`KerubaEl0SyncContinuation` is undefined in this object and carries exactly one
`R_AARCH64_JUMP26`. Nothing else is external: the only other relocations are the
two halves of the park's own address, which resolve inside `.text`. Whatever
composes this fragment must supply that symbol and must itself be the trusted
C2/C8 composition, which authenticates active context, address space and
principal, validates `EL0t` and the syndrome, and decides whether and how to
restore. Capturing an `ELR`, a syndrome or a slot is not admitting anything.

## 4. What the gate checks

`bash crates/el0-sync-capture/check.sh` resolves one compiler through
`scripts/rust_tools.py` (refusing a compiler-wrapper variable), assembles the
fragment with the pinned toolchain, and audits the object - not the source:

- ELF identity: `ET_REL`, `EM_AARCH64`, zero program headers, entry `0x0`;
- allocated sections are exactly `['.text']`, and `.text` is 33 instructions;
- the exported entry is a global function at offset 0 of the documented size;
  the park is local and one instruction;
- symbols: exactly one undefined symbol, the continuation;
- relocations: exactly three - one `JUMP26` to the continuation and the two
  park-address halves, both pointing at the park; nothing else;
- instructions: the exact sequence of §2, instruction by instruction, with the
  documented operands;
- no forbidden instruction (§1) and no SIMD/FP register anywhere;
- one `SP` write, and it is instruction 0;
- frame coverage: every one of the 36 slots written exactly once, each holding
  the register the layout gives it, and no store outside the layout;
- capture before clobber: no register is written before its own slot is
  stored;
- the live LR is reassigned before the branch, and the branch is followed
  immediately by the one-instruction park, with nothing after it.

The gate then rebuilds eleven deliberately broken sources and requires the
audit to reject each for its own stated reason: a changed frame size, a moved
`x30` slot, a dropped save, swapped slots, a register clobbered before capture,
a call before capture, the live LR left in place, a `ret` added after the park,
a second external edge, a late stack adjustment, and an uncaptured `FAR_EL1`.
Those mutations live in the repository (`capture_check.py`), so a check that
silently stops noticing one of these failures turns the gate red rather than
leaving a claim in prose.

## 5. Trust, and the limits of this evidence

Trusted: the assembler and disassembler (`rustc`'s LLVM tools at the pinned
version), and the assumption that the pinned `llvm-objdump` renders every
instruction in this object as text - a word it renders as data would not be
matched by the instruction audit, exactly as the frame-probe scan documents for
literal-pool words. The gate has no such word today; it pins the whole
32-bit encoding sequence through the disassembly, so a data-rendered
instruction would also break the sequence check.

Not covered: whether the caller's `SP_EL1` is really private, aligned, mapped
and large enough; whether the exception path is really exclusive; whether the
continuation exists, is correct, or is composed against the right context;
frame lifetime and the total stack budget including the trusted Rust that will
consume this frame; any routing, restoration or terminal transfer; and any
non-GPR state. FP/SIMD preservation is deliberately out of scope: the future
profile must constrain EL0 so that no FP/SIMD state can be live, because
soft-float code generation does not do that on its own.

No proof is claimed for any part of this object, and no runtime behaviour is
observed: the artifact cannot be loaded and is never executed.

## 6. Where this came from

The slice is the one proposed in the fixture-intake note
`EL0-INTEGRATION-SLICE.md` (owner copy, M3 intake): build the real lower-A64
synchronous trap capture as one non-bootable `ET_REL` object, capture before
clobbering, replace the live LR with a local park, end at one private
continuation, and add no vector, image, launcher, `eret` or dummy dispatcher.
The interface entry, the capture layout and the one-seam composition rule were
accepted before implementation; this page is the published contract for
it.

Before this object may become a consumer of the real entry gate it needs a
paired review of the exact source **and** the generated instructions, and
before anything runs it needs the M2b foundation - reviewed platform ingress,
exclusive leases, admitted frames, checked copy/zero, exact withdrawal and
ordered scrub - which nothing here provides or substitutes for.
