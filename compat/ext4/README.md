# Offline ext4 fixture

`fixture.py` creates disposable, unpartitioned ext4 images for Keruba's QEMU
experiments. It invokes the locally cached Debian arm64 image
`debian@sha256:2c7d65beae867ab7d97e2dac88cd42dc17224fe1bc8e763c350bc2ce34962a1f`
with `--network none --pull never`, without mounts or privileges. Docker must
already have that image; the script never downloads it. Input and output travel
through standard streams, and all filesystem tools run on container-side copies.

```sh
python3 compat/ext4/fixture.py create ~/keruba-oracle/root.img
python3 compat/ext4/fixture.py check ~/keruba-oracle/root.img
python3 -m unittest discover -s compat/ext4 -v
```

Creation refuses to overwrite an existing output. `check` invokes `e2fsck -fn`
on a copy. It requires a clean superblock, status zero and exactly the five
passes with a summary and no extra diagnostics. It never writes to the source,
even if it is corrupt. The `create` and `check` functions are also available
as a Python API. `create` returns the image SHA-256, and `check` returns the
checker output or raises `RuntimeError`. Tests use temporary files under
`~/keruba-oracle`.

Defaults are a 16 MiB raw filesystem, 4096-byte blocks, 256-byte inodes,
256 inodes, and one block group. `--size-mib N` accepts whole MiB from 8 to
128 inclusive; `--inodes` accepts 256 or 512. No blocks are reserved for root.
The fixed feature words are compat `0x0`, incompat `0x42` (filetype, extent),
and ro-compat `0x63` (sparse_super, large_file, dir_nlink, extra_isize).
There is no journal, metadata checksum, htree, 64-bit, flex_bg, uninit_bg,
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
