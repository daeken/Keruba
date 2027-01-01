# Ext4 block-group geometry

This suite verifies the common geometry used by the ext4 block-group reader. It describes one through 512 groups with up to 32,768 blocks and 32,768 inodes per group. Geometry checks per-group alignment and requires the total inode count to equal the group count times the inodes per group. Dynamic-disk can admit all 16,777,216 inode coordinates. The ext4 reader applies the fixed profiles' group and 131,072-inode limits separately.

The group count satisfies `((count - 1) * per_group) < blocks <= count * per_group`. Each group covers a positive, contiguous interval of physical blocks. The final group's interval stops at the volume end, and the quotient-based coverage proof gives every valid block a group. The inode lookup checks its one-based input and returns a group and a zero-based slot that recover the original inode number.

Block and inode bitmap slots use each group's nominal width, including the padding for a short final block group. The proofs bound each flat bitmap address space to 2,097,152 bytes. Distinct slots in each map cannot share a byte.

The descriptor proof maps each group to a block and a unique 64-byte slot. It bounds the contiguous table to eight blocks and accounts for the last partly filled descriptor block.

Run from an internal checkout with the pinned Verus binary. The suite checks the linked Rust with `--no-cheating`, checks that faulty arithmetic triggers proof errors, and runs the targeted disk-feature host tests.

```sh
CARGO_INCREMENTAL=0 CARGO_PROFILE_TEST_DEBUG=0 VERUS=/path/to/pinned/verus \
  python3 verification/ext4-groups/verify.py
```
