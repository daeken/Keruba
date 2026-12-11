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

Absent by design. The gate audits one object, so these are properties of its
instruction sequence, its section table and its symbol table rather than one
check each; a fragment that added any of them would change what the gate reads.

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
   is replaced before the branch, so a continuation that performs a conventional
   LR-based return lands in the park instead of resuming the interrupted
   lower-EL context at EL1. That is all it catches: a continuation that reloads
   the saved `x30` from the frame, or that erets deliberately, can still resume
   the interrupted context, and nothing in this object prevents it;
6. `b KerubaEl0SyncContinuation` - the single external edge;
7. the park: `b KerubaEl0SyncCapturePark` at `0x80`, one self-branch.

## 3. The seam

`KerubaEl0SyncContinuation` is undefined in this object and carries exactly one
`R_AARCH64_JUMP26`, at the word of the branch itself. Nothing else is external:
the only other relocations are the two halves of the park's own address, at the
`adrp` and `add` words that build it and against `.text` with the park's own
value as addend. The gate binds each relocation to its offset, its type, its
symbol and the instruction that must be at that offset, so a half cannot be
moved onto another word and still pass. Whatever
composes this fragment must supply that symbol and must itself be the trusted
C2/C8 composition, which authenticates active context, address space and
principal, validates `EL0t` and the syndrome, and decides whether and how to
restore. Capturing an `ELR`, a syndrome or a slot is not admitting anything.

## 4. What the gate checks

`bash crates/el0-sync-capture/check.sh` resolves one compiler through
`scripts/rust_tools.py` (refusing a compiler-wrapper variable), assembles the
fragment with the pinned toolchain, and audits the object - not the source:

- ELF identity: `ET_REL`, `EM_AARCH64`, zero program headers, entry `0x0`;
- the section table is exactly six sections in order - `.strtab`, `.text`,
  `.rela.text`, `.comment`, `.note.GNU-stack`, `.symtab` - each with its type and
  every flag pinned; an extra section of any kind fails, allocated or not. The
  `.comment` section is where the assembler writes its identity string and
  `.note.GNU-stack` is the empty marker `rustc` emits; neither is allocated, so
  neither can carry bytes into an image, and the gate pins that they are there
  rather than their contents;
- allocated sections are exactly `['.text']`; `.text` is 33 instructions (132
  bytes), `.rela.text` is three entries (72 bytes) and `.note.GNU-stack` is
  empty;
- the exported entry is a global function defined in `.text` at offset 0 of the
  documented size, the park is a local function defined in `.text` at the park
  word and one instruction long, the defined global symbols are exactly the
  entry, and no other function symbol is defined. Every defined symbol name is
  unique, so a later table entry cannot shadow the one the audit read;
- symbols: exactly one undefined symbol, the continuation;
- relocations: all three are in `.rela.text`, and each is bound to its offset,
  its type, the symbol table entry its index resolves to and the instruction
  that must be at that offset - the
  `adrp` half at `0x70` and the `add` half at `0x74` (both against `.text` with
  the park's value), and the `JUMP26` at `0x7c` against the continuation with
  addend `0`; a relocation anywhere else, or of another type, fails;
- instructions: the exact sequence of §2, instruction by instruction, with the
  documented operands. The two relocated words are the ones whose pre-link
  rendering is a placeholder, so their registers are pinned instead: `adrp`
  must name exactly `x1` and `add` exactly `x1` as both destination and base,
  which a relocation alone would not establish;
- no forbidden instruction (§1) and no SIMD/FP register anywhere;
- one `SP` write, and it is instruction 0;
- frame coverage: every one of the 36 slots written exactly once, each holding
  the register the layout gives it, and no store outside the layout;
- capture before clobber: no register is written before its own slot is
  stored;
- the live LR is reassigned before the branch, and the branch is followed
  immediately by the one-instruction park, with nothing after it.

`check.sh` also asserts the compiler it resolved really is the pinned one, and
it does so whatever selected it: a `RUSTC` or `CARGO_BUILD_RUSTC` naming another
release that still satisfies `rust-version` is refused with exit 3, and naming
the pinned binary itself passes. The bytes under audit are therefore the pin's
output and not some other compiler's. One limit carries over from the x86 gate:
a `build.rustc` in a Cargo config is invisible to that resolution, and the
repository has none.

The gate then rebuilds eighteen deliberately broken sources and requires the
audit to reject each for its own stated reason: a changed frame size, a moved
`x30` slot, a dropped save, swapped slots, a register clobbered before capture,
a call before capture, the live LR left in place, a `ret` added after the park,
a second external edge, a late stack adjustment, an uncaptured `FAR_EL1`, the
park address built in another register, the park `add` taking another base, the
two park halves swapped between their words, a fourth relocation planted on the
frame setup, an exported alias of the entry, the entry exported from another
section, and an extra section. Those mutations live in the repository
(`capture_check.py`), so a check that silently stops noticing one of these
failures turns the gate red rather than leaving a claim in prose.

Four further properties cannot be broken from the source at all, so the gate
builds its own broken objects from the one it just assembled, audits each, and
requires the documented sentence. Every patched copy is checked before use: the
patcher asserts its own bytes landed, that they differ from the original, and
that no byte outside the fields it meant to edit moved.

- The empty `.note.GNU-stack` size. Writing to that section in the source also
  creates it earlier in the section table, so the table check would fire first
  and the size pin would never be exercised. A copy with `sh_size` set from 0 to
  4 is rejected with `.note.GNU-stack is 4 bytes, not 0`.
- The continuation defined inside `.text`. Setting the undefined symbol's
  section to `.text` at `0x40` is rejected with `... in .text, not the undefined
  KerubaEl0SyncContinuation`.
- The continuation made local. Flipping its binding byte is rejected with
  `resolves to a Local symbol`; an undefined symbol only another object can
  satisfy has to be global.
- The branch retargeted at a defined duplicate name. `llvm-objcopy` adds a local
  `KerubaEl0SyncContinuation` at `.text+0x40` and the `JUMP26`'s `r_info` is
  pointed at it, so every name in the object still reads correctly and only the
  symbol index tells the two apart; it is rejected with `resolves to a Local
  symbol`.

Each of these was shown to be load-bearing by removing the check it names: the
probe is then accepted, or rejected for a different reason, and the gate goes
red. The assembler emits none of these objects and `check.sh` always builds from
source, so this is the `--object` surface held to the same standard as the
build - a check nobody exercises is a claim, not a gate.

One branch stays defensive. The two park halves must resolve to a `Section`
symbol of `.text`, and no object reachable from the assembler or from
`llvm-objcopy` exercises that branch: retyping the section symbol makes its
printed name `<null>`, which the relocation-triple check rejects first, and
adding a second defined `.text` symbol trips the unique-name check. It is kept
because a hand-built object is the surface it guards, but it is a guard, not a
demonstrated check, and removing it would not turn any probe red.

## 5. Trust, and the limits of this evidence

Trusted: the assembler, the disassembler and `llvm-objcopy` (`rustc`'s LLVM
tools at the pinned version, with the version asserted rather than printed), and
the assumption that the pinned `llvm-objdump` renders every
instruction in this object as text. The frame probe's scan used to share exactly
that limit for its literal-pool words; it no longer does - it now decodes every
`.word` unit of its pinned executable section, and an undecodable one must be
named by an instruction of that section (`docs/m2b-frame-pool.md` section 6).
This object audit still matches rendered instructions only, and it can afford to:
the object has no data word today, and the audit pins the whole 32-bit encoding
sequence through the disassembly, so an instruction rendered as data would break
the sequence check rather than slip past it.

The object probes trust the ELF parser in `capture_check.py` (a mis-parse would
have to satisfy the patcher's own landing and no-stray-byte assertions as well
as the audit) and they trust `llvm-objcopy`'s `--add-symbol` to place a local
symbol exactly where it is asked; both are pinned to the toolchain above, and
the probe asserts the symbol and its section before it patches anything.

The build itself is only partly hermetic: the base artifact is assembled by
`cargo` in the crate directory with nothing but `CARGO_TARGET_DIR` redirected
(the committed `Cargo.lock` is current, and the tree stays clean), while every
mutant is built from scratch copies outside the repository. Importing
`scripts/rust_tools.py` leaves the root-ignored `scripts/__pycache__/`, as every
other smoke here does.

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
