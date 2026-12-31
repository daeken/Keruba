# x86-64 page tables for larger roots

This suite checks the [private page codec](../../kernel/linux/src/x86/banks.rs)
and [text snapshot encoder](../../kernel/linux/src/x86/text_leaf.rs) used by
the q35 kernel. The [Verus input](proof.rs) compiles their production
functions and the underlying [single-bank codec](../x86-leaf/README.md)
through source macros. It checks the two-bank and four-bank configurations
independently.

## Claims

- `X86-PRIVATE-BANKS` covers the 64 MiB banks starting at physical 64,
  160, 348 and 412 MiB. Only the first two are active on a non-Server
  large root. Each accepted descriptor has a unique frame and permission.
  Encoding then decoding recovers both, and re-encoding a decoded mapping
  recovers every bit of the original word. Only zero denotes an empty slot.
- `X86-TEXT-LEAF` covers the 4,095 immutable text pages. Pages 0–3583
  use physical 496–510 MiB. Pages 3584–4094 start at 128 MiB, below
  the extra file cache. The encoder rejects writable tags and out-of-range
  indices. Accepted encodings uniquely identify the index and permission,
  outside the private banks.

These are properties of the page words. The hardware page-table updates,
RAM reported by firmware, supervisor mappings, cache coherence, alias
lifetime and TLB invalidation remain separate obligations.

## Run

Set up [the pinned verifier](../../docs/verification.md) and run
`python3 -B verification/x86-banks/verify.py` from the repository root.
Each configuration reported 60 verified items. The script checks nine
deliberately changed implementations and compares every accepted page
and permission with the kernel layout in native Rust tests.
