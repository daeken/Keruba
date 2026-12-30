# Ext4 block-group geometry

This suite verifies the geometry code shared with the ext4 block-group reader. Admission checks the supported block and inode counts, per-group alignment, and exact total inode count. The group count satisfies `((count - 1) * per_group) < blocks <= count * per_group`, the ceiling characterization for a positive group width.

Each group covers a positive, contiguous interval of physical blocks. The final group's interval stops at the volume end, and the coverage proof gives every valid block a group. The inode lookup checks its one-based input and returns a group and a zero-based slot that recover the original inode number.

Block and inode bitmap slots use each group's nominal width, including the padding for a short final block group. The proofs bound both kinds of slot to the 16,384-byte flat maps and establish that distinct slots in each map are byte-disjoint.

Run from an internal checkout with the pinned Verus binary. The suite checks the linked Rust with `--no-cheating`, checks that faulty arithmetic triggers proof errors, and runs the targeted disk-feature host tests.

```sh
CARGO_INCREMENTAL=0 CARGO_PROFILE_TEST_DEBUG=0 VERUS=/path/to/pinned/verus \
  python3 verification/ext4-groups/verify.py
```
