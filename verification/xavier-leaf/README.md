# Xavier private user descriptors

The [Xavier codec](../../kernel/linux/src/xavier/user_leaf.rs) shifts the
virt codec's 16,384 private frames by the [layout's 1 GiB bias](../../kernel/linux/src/xavier/bias.rs).
The resulting physical pool spans `0x8400_0000` through `0x87ff_ffff` with
a 4096-byte stride. The platform checks the base, capacity and stride
against its pool at compile time.

| Software permission | First descriptor |
| --- | --- |
| None | `0x0000_0000_8400_0000` |
| Read | `0x0060_0000_8400_0fc3` |
| Write | `0x0060_0000_8400_0f43` |
| Execute | `0x0020_0000_8400_0fc3` |

Zero alone represents vacancy. An address-only descriptor retains the
frame for an inaccessible mapping such as `PROT_NONE`. The nonzero bias
word itself is malformed because it would translate to a vacant virt
entry.

[Verus](proof.rs) checks the kernel's actual address, encode and decode
bodies using the [shared virt leaf contract](../retirement/leaf.rs).
Four literal frame-zero descriptors define the independent Xavier
reference. Their strided sets classify every 64-bit word, including
malformed descriptors. The proof covers physical addresses, bounded
frame admission, uniqueness and both round trips. Every decoded mapping
re-encodes to the exact supplied word and has the expected physical
address field. These are codec arithmetic checks. Page-table slot
selection, ownership, stores, TLB maintenance and CPU behavior require
separate evidence.

Run with the [pinned Verus and Rust tools](../../docs/verification.md).

```sh
VERUS=/absolute/path/to/verus python3 -B verification/xavier-leaf/verify.py
```

The runner checks the linked source with `--no-cheating` and requires eight
intentionally faulty source variants to produce verification failures.
The native Xavier tests enumerate all 65,536 frame and permission
combinations and check literal descriptors, vacancy, invalid addresses
and changes to bits outside the frame index.
