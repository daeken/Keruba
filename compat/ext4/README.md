# Offline ext4 fixture

`fixture.py` creates disposable, unpartitioned ext4 images for Keruba's QEMU
experiments. It invokes the locally cached Debian arm64 image
`debian@sha256:2c7d65beae867ab7d97e2dac88cd42dc17224fe1bc8e763c350bc2ce34962a1f`
with `--network none --pull never`, without mounts or privileges. Docker must
already have that image; the script never downloads it. Input and output travel
through standard streams, and all filesystem tools run on container-side copies.

```sh
python3 compat/ext4/fixture.py create target/integration/root.img
python3 compat/ext4/fixture.py check target/integration/root.img
python3 -m unittest discover -s compat/ext4 -v
```

Creation refuses to overwrite an existing output. `check` invokes `e2fsck -fn`
on a copy. It requires a clean superblock, status zero and exactly the five
passes with a summary and no extra diagnostics. It never writes to the source,
even if it is corrupt. The `create` and `check` functions are also available
as a Python API. `create` returns the image SHA-256, and `check` returns the
checker output or raises `RuntimeError`. Tests use temporary files under
`target/integration`.

Defaults are a 16 MiB raw filesystem, 4096-byte blocks, 256-byte inodes,
256 inodes, and one block group. `--size-mib N` accepts whole MiB from 8 to
128 inclusive; `--inodes` accepts 256 or 512. No blocks are reserved for root.
The default profile's feature words are compat `0x0`, incompat `0x42` (filetype, extent),
and ro-compat `0x63` (sparse_super, large_file, dir_nlink, extra_isize).
In the default profile there is no journal, metadata checksum, htree, 64-bit, flex_bg, uninit_bg,
resize_inode, inline_data, or orphan_file. The filesystem starts clean and
contains the standard `lost+found` created by mke2fs.

The populated default includes `/hello` containing `KERUBA-EXT4-RW\n`,
`/hello-hardlink` as a hard link to it, `/hello-link -> hello`,
`/etc/fixture.conf` containing `keruba=ext4\n`, and `/bin/busybox`,
`/bin/sh -> busybox`, `/sbin/init -> /bin/busybox`. It also includes `/tmp`
(mode 1777), `/dev`, `/proc`, `/run`, `/var`, `/sys`, and `/root`. This is
a minimal root tree, not a complete userspace configuration. BusyBox defaults
to `~/keruba-oracle/m4-busybox/build/busybox`, a static arm64 binary with
SHA-256 `825568c0ad3370d917553f5979e24086cefaf1db43fa8af362433cd10188bbf5`;
`--busybox PATH` selects another copy of the same pinned bytes. `--empty` skips
all population and needs no BusyBox; mke2fs still creates `lost+found`.

The recipe fixes the filesystem UUID, directory hash seed, clock, inode
allocation order and input bytes, and uses explicit `debugfs` commands rather
than host directory traversal. Reproducibility is defined for the pinned
container and BusyBox bytes. Two default builds were checked byte-for-byte;
their SHA-256 is `a5bd9044879a9d59808d0b088cdff9e145f6fcd2270bf6a7135c970c2f0b55ca`.

For a directly bootable root filesystem, pass `--boot` (or `boot=True` to
`create`). This retains the default contents and adds the exact `inittab` and
`profile` from `compat/shell`, root entries in `/etc/passwd` and `/etc/group`,
BusyBox applet symlinks matching `scripts/linux_shell.py` plus mount, umount,
and df, and an empty `/dev/pts` directory. `/dev` otherwise has no device
nodes: the guest kernel supplies its device view. `--boot` and `--empty` are
mutually exclusive and `--boot` requires the pinned BusyBox. Two builds of the
boot profile produced SHA-256
`a3cc5a23bac7d4d950bd8090a83eb6c8b79039b5df709121ce098032a1fc3d6c`.

For example, after creating a new boot fixture, Linux can boot it directly via
`scripts/linux_disk.py --root --linux-image ~/keruba-oracle/6.12.121/out/Image IMAGE`.
This attaches the image read-write; use only a disposable image.


`--modern` selects the pinned mke2fs ext4 default feature set with only the
journal disabled (`-O ^has_journal`). The 16 MiB, 256-inode version uses
compat `0x38`, incompat `0x2c2`, and ro-compat `0x46b`, including
`metadata_csum`, `64bit`, `flex_bg`, `dir_index`, and `resize_inode`. Its
directories start as linear directories with checksum tails; enabling
`dir_index` does not mean every directory is an htree. The resize inode uses
indirect blocks and a reserved group-descriptor block. The image is still
unpartitioned, single-group, 4 KiB-block, no-journal, and uses the same fixed
UUID/time, root ownership, no reserved blocks, and deterministic population.
The modern boot fixture's SHA-256 is
`f27d8c7c7ad9ebb4539e5037b23e9c9372da31f8144736dc9182f3bc93f746a0`.

`--modern --inodes 4096` selects the normal inode count produced by the pinned
mke2fs for this 16 MiB geometry; 4096 is only accepted for modern images. The
modern profile also accepts 256 or 512 inodes and defaults to 256. The API
accepts `create(path, modern=True, inodes=4096)`. Both profiles are checked
with the strict offline checker before the output is created. The direct-root,
initramfs interoperability and mount-lifecycle runners each accept the same
`--modern` and `--inodes` switches.

```sh
python3 -B compat/ext4/fixture.py create --modern --boot target/integration/modern-root.img
python3 -B compat/ext4/test_root.py --linux-only --modern --inodes 4096 --out target/integration/modern-root-test
python3 -B compat/ext4/test_interop.py --linux-only --modern --out target/integration/modern-interop-test
python3 -B compat/ext4/test_mount.py --guest linux --modern --out target/integration/modern-mount-test
```
