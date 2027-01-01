# Ext4 block-group geometry

This suite verifies geometry for ext4 volumes with low 32-bit block and inode counts, up to 32,768 blocks and 32,768 inodes per group. The group count is derived from the volume size. The total inode count must equal the group count times the inodes per group and fit its on-disk field. The reader applies the fixed profiles' group and 131,072-inode limits separately.

The group count satisfies `((count - 1) * per_group) < blocks <= count * per_group`. Each group covers a positive, contiguous interval of physical blocks. The final group's interval stops at the volume end. Geometry widens products before clipping, including when the nominal group endpoint exceeds the low block count. Inode lookup checks its one-based input and returns a group and a zero-based slot that recover the original inode number.

Block and inode bitmap slots use each group's nominal width, including padding for a short final group. The last padded bitmap is bounded by the rounded-up low block count plus at most one group of padding. Distinct slots cannot share bytes. The descriptor proof maps each group to a block and a unique 64-byte slot, including the last partly filled descriptor block.

The dynamic reader supports the contiguous primary descriptor table and its copies in `sparse_super` groups. The superblock, descriptor table and any reserved growth blocks must fit in every group that carries a copy. Larger ext4 block numbers and the separate `meta_bg` descriptor layout are outside this format subset.

Run from an internal checkout with the pinned Verus binary. The suite checks the linked Rust with `--no-cheating`, checks that faulty arithmetic triggers proof errors, and runs the targeted disk-feature host tests.

```sh
CARGO_INCREMENTAL=0 CARGO_PROFILE_TEST_DEBUG=0 VERUS=/path/to/pinned/verus \
  python3 verification/ext4-groups/verify.py
```
