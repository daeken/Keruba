# Host ext4 interoperability

Run the four opt-in host tests from the repository root with the pinned Rust toolchain, Docker and the pinned BusyBox binary used by [the fixture builder](fixture.py). The pinned Debian e2fsprogs image must already be cached. Cargo runs offline and e2fsprogs runs in containers with networking disabled.

```sh
python3 compat/ext4/test_host.py
```

Each run gets a fresh directory under `target/integration` and prints its path. Use `--out target/integration/ext4-host-my-run` to select a new directory, and `--busybox /path/to/busybox` to supply the same pinned binary from another location.

- The block and inode test exercises allocation, sparse files, symlinks, and link counts on a classic fixture.
- The VFS test writes and remounts modern fixtures with UUID-derived and explicit checksum seeds, including a three-group disk with a partial last group. It verifies a two-block directory and a sparse file with six nonadjacent initialized blocks and an external extent leaf. Inline user attributes survive rename, hard links, failed staging and remount. The test also checks that reusing a deleted inode starts with no attributes.
- The checksum test verifies and reseals actual on-disk records from the modern source and VFS-written images. The explicit-seed fixture has a different UUID so it exercises both seed derivations.
- The resize test checks the reserved descriptor blocks on modern images, including a filesystem with 4,096 inodes and a VFS-written image.

The runner saves each Rust test log and requires exactly one passing test per invocation. It preserves each writeback source image and saves every written image separately. Each written image must have a clean superblock and pass `e2fsck -fn` with all five passes and no extra diagnostics. The `.e2fsck.log` files record the results.
