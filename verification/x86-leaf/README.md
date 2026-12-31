# x86-64 user page-table entries

The [linked codec](../../kernel/linux/src/x86/user_leaf.rs) describes the
64 MiB frame pool at physical addresses `0x04000000` through `0x07ffffff`.
It uses 16,384 frames with a 4096-byte stride. The
[platform](../../kernel/linux/src/x86/platform.rs) checks the base, stride
and capacity at compile time.

| Software permission | Frame-zero word | Present | User | Writable | NX |
| --- | --- | --- | --- | --- | --- |
| None | `0x0000000004000000` | 0 | 0 | 0 | 0 |
| Read | `0x8000000004000065` | 1 | 1 | 0 | 1 |
| Write | `0x8000000004000067` | 1 | 1 | 1 | 1 |
| Execute | `0x0000000004000065` | 1 | 1 | 0 | 0 |

Only zero represents a vacant slot. An address-only word records the
frame held by an inaccessible mapping such as `PROT_NONE`. Present leaves
preset the Accessed and Dirty bits. Adding 4096 selects the next frame
within a permission's set without changing any permission bits.

The [reference specification](proof.rs) uses four literal starting words
and classifies each input by its distance from those words. Verus checks
the actual Rust bodies for exact admission, the physical address and
permission fields, both codec round trips and uniqueness. The decoder
contract covers every `u64`, including unused and reserved bit patterns.
The proof uses the same permission enum, constants and function bodies as
the kernel. The suite covers software words and arithmetic. The choice of
table slot, memory ownership, page-table stores, CPU interpretation,
Accessed and Dirty updates, TLB invalidation and isolation require separate
platform evidence.

Run with the [pinned Verus and Rust versions](../../docs/verification.md)
and Rust on `PATH`.

```sh
VERUS=/absolute/path/to/verus python3 -B verification/x86-leaf/verify.py
```

The runner uses `--no-cheating` and requires eight private source changes
to fail verification. Native tests enumerate all 65,536 frame and
permission combinations and check vacancy, invalid addresses and flips
outside the frame-index field.
