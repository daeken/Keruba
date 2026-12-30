# Linear ext4 directory record arithmetic

Run with the [pinned verifier](../../docs/verification.md) and Rust on `PATH`.

```sh
VERUS=/absolute/path/to/verus python3 -B verification/ext4-record/verify.py
```

The proof and the linked [Rust decisions](../../kernel/linux/src/vfs/disk/record.rs)
expand the same bodies. The [reader and writer](../../kernel/linux/src/vfs/disk/dir.rs)
use offsets relative to one 4096-byte directory block. Linear directory
contents end at byte 4096 for a plain block and byte 4084 for a block with
a 12-byte checksum trailer. The [space estimator](../../kernel/linux/src/vfs/disk/capacity.rs)
uses the same placement rule as the encoder.

- `advance` accepts exactly the specified aligned record lengths and
  cursors with a complete eight-byte header, room for the indicated name,
  and an end within the selected payload. Success strictly advances.
  Unused entries may have an empty name.
- `place` requires a valid cursor and a name of one through 255 bytes.
  It starts at that cursor if the four-byte-rounded record fits. Otherwise
  it starts at zero in the next block. Verus proves that both the minimal
  length and padding to the end satisfy the decoder's predicate.

The runner uses `--no-cheating`, checks seven private edits for contract
failures, then runs the disk VFS host tests. One test enumerates every
aligned cursor and legal name length for both payload sizes. Byte extraction,
name content, whole-directory coverage, advancing to another block, CRCs,
namespace topology and persistence remain outside this proof.
