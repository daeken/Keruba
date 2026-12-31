# Ext4 block-group geometry

This suite verifies the common geometry used by the ext4 block-group reader. It admits one through sixteen groups with up to 32,768 blocks per group and at most 131,072 inodes across the volume. The reader enforces the group limit for its kernel profile separately. The geometry checks per-group alignment and requires the total inode count to match the group count times the inodes per group.

The group count satisfies `((count - 1) * per_group) < blocks <= count * per_group`. Each group covers a positive, contiguous interval of physical blocks. The final group's interval stops at the volume end, and the quotient-based coverage proof gives every valid block a group. The inode lookup checks its one-based input and returns a group and a zero-based slot that recover the original inode number.

Block and inode bitmap slots use each group's nominal width, including the padding for a short final block group. The proofs bound block bitmap slots to 65,536 bytes and inode bitmap slots to 16,384 bytes. Distinct slots in each map cannot share a byte.

Run from an internal checkout with the pinned Verus binary. The suite checks the linked Rust with `--no-cheating`, checks that faulty arithmetic triggers proof errors, and runs the targeted disk-feature host tests.

```sh
CARGO_INCREMENTAL=0 CARGO_PROFILE_TEST_DEBUG=0 VERUS=/path/to/pinned/verus \
  python3 verification/ext4-groups/verify.py
```
