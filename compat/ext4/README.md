# Offline ext4 fixture

`fixture.py` creates disposable, unpartitioned ext4 images for Keruba's QEMU
experiments. For x86-64 guests, `create --x86_64` selects the native
BusyBox and `ttyS0` console. Use `check --x86_64` on the resulting
image. Both commands use local e2fsprogs on Linux with this flag.

The ARM profile and both profiles on macOS use the cached Debian image
`debian@sha256:2c7d65beae867ab7d97e2dac88cd42dc17224fe1bc8e763c350bc2ce34962a1f`
with `--network none --pull never` and no mounts or privileges.
[Cache it first](../x86_64/README.md#use-apple-silicon). Input and output
travel through standard streams. Filesystem tools use private copies.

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

To build a root inside Keruba on an empty journaled disk, use the
[BusyBox installer](INSTALL.md). It boots the resulting disk without
an initramfs and can run the same check with Linux.

For a directly bootable root filesystem, pass `--boot` (or `boot=True` to
`create`). This retains the default contents and adds the exact `inittab` and
`profile` from `compat/shell`, root entries in `/etc/passwd` and `/etc/group`,
BusyBox applet symlinks matching `scripts/linux_shell.py` plus mount, umount,
and df, and an empty `/dev/pts` directory. `/dev` otherwise has no device
nodes: the guest kernel supplies its device view. `--boot` and `--empty` are
mutually exclusive and `--boot` requires the pinned BusyBox. Two builds of the
boot profile produced SHA-256
`a3cc5a23bac7d4d950bd8090a83eb6c8b79039b5df709121ce098032a1fc3d6c`.

The fixed disk build holds 1,024 live inodes and 1,536 directory entries
across RAM and disk. On a journaled boot fixture with at least 512 inodes
you can [install all 402 BusyBox applets](APPLETS.md) in one directory.

For example, after creating a new boot fixture, Linux can boot it directly via
`scripts/linux_disk.py --root --linux-image ~/keruba-oracle/6.12.121/out/Image IMAGE`.
This attaches the image read-write; use only a disposable image.


`--modern` selects the pinned mke2fs ext4 default feature set with only the
journal disabled (`-O ^has_journal`). The 16 MiB, 256-inode version uses
compat `0x38`, incompat `0x2c2`, and ro-compat `0x46b`, including
`metadata_csum`, `64bit`, `flex_bg`, `dir_index`, and `resize_inode`. Its
directories start as linear directories with checksum tails. A directory
index is optional. The [indexed test](INDEXED.md) grows one
on Linux and checks how Keruba reads and changes it. The resize inode uses
indirect blocks and a reserved group-descriptor block. This default-size image uses one group of 4 KiB blocks and the same
fixed UUID, clock, root ownership, zero reserved data blocks and
deterministic population. Both modern formats also accept
[multi-group disks](GROUPS.md) up to 512 MiB and support
[inline user attributes](XATTR.md).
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

`--journal` selects the modern profile **with** the internal ext4 journal
(`-O has_journal`); it implies the modern inode choices, so `--inodes 4096`
does not require a separate `--modern`. The API accepts
`create(path, journal=True, inodes=4096)`. The 16 MiB profile has compat
`0x3c`, incompat `0x2c2`, ro-compat `0x46b`, and a 1024-block journal in
inode 8. The deterministic 256-inode boot fixture hashes to
`56a10a7e7ba7d3cfd423be87960d3d6dcb9a907cbfe0e5e4496cc91ae7afa598`;
the 4096-inode version hashes to
`62d48ec55d5de2ddee52297ba5f547bc29847b5db1077e447a4f6c25eabd82c1`.
Journal blocks are extent-mapped and need not be physically contiguous.

`check` rejects the ext4 `needs_recovery` incompatibility bit even when the
filesystem state says clean and `e2fsck -fn` exits zero. The direct-root test
remounts Linux's writable root read-only before poweroff; the initramfs tests
unmount their test filesystem. Those clean runs are distinct from the replay
specimen below, which intentionally preserves an unclean journal image.

Clean guest runs require a successful shutdown as well as a clean offline
check. A `Keruba disk shutdown errno` diagnostic fails the run even if
the guest later prints `Keruba power down` and QEMU exits successfully.
The raw serial capture is retained. A planned interruption requires its
own readiness and journal recovery evidence. Published source-pinned captures
can be reproduced from the revision recorded with the run.

```sh
python3 -B compat/ext4/fixture.py create --journal --boot --inodes 4096 target/integration/journal-root.img
python3 -B compat/ext4/test_root.py --linux-only --journal --inodes 4096 --cpus 4 --out target/integration/journal-root-test
python3 -B compat/ext4/test_interop.py --linux-only --journal --inodes 4096 --cpus 4 --out target/integration/journal-interop-test
python3 -B compat/ext4/test_mount.py --guest linux --journal --inodes 4096 --cpus 4 --out target/integration/journal-mount-test
python3 -B compat/ext4/journal_specimen.py --inodes 4096 --cpus 4 --out target/integration/journal-replay-test
python3 -B scripts/linux_disk.py --create --journal --inodes 4096 --root --linux-image ~/keruba-oracle/6.12.121/out/Image target/integration/journal-shell.img
```

The optional specimen script creates a clean journal fixture, then boots Linux,
performs synced writes and forces poweroff without a read-only remount. It
requires the resulting image to have the recovery bit and a logged descriptor
and commit, preserves that `forced.img`, and verifies Linux recovery on a
separate `recovered.img` followed by read-only remount and strict checking.
The initial fixture is byte-reproducible. The Linux-written recovery image is
**not** guaranteed byte-reproducible: commit timestamps and scheduling can
change journal bytes and transaction placement. The script records hashes and
logs and fails rather than claiming a replay specimen if it does not observe a
committed transaction.

When exiting an interactive writable Linux root shell launched by
`scripts/linux_disk.py`, run `sync` and then
`mount -n -t ext4 -o remount,ro /dev/vda /` before `exit`; forced BusyBox
poweroff by itself does not cleanly unmount the root filesystem.

## Direct root with dynamic memory

To boot BusyBox from ext4 without an initrd, build `dynamic-disk,paired`
as in the [memory comparison](../alpine/ram/README.md#ordinary-arm-guests).
Supply the raw Arm Image or the x86-64 PVH ELF. Both kernels require
`root=/dev/vda rootfstype=ext4 init=/sbin/init` and exactly one of
`ro` or `rw`. The runner sets these arguments.

```sh
python3 -B compat/ext4/test_root.py --kernel "$IMAGE" --journal --inodes 4096 \
  --cpus 4 --native-tools --out target/integration/dynamic-root
```

For x86-64 add `--x86_64` and select `--accel tcg` if KVM is unavailable.
The runner uses local e2fsprogs with `--native-tools`. It boots Keruba,
Linux and Keruba on one writable image, then boots Keruba read-only.
Each boot must leave a clean filesystem. The final boot must preserve
the exact image digest.

## High inode numbers on real ext4 media

The [wide test](wide.py) uses the opt-in `dynamic-disk,paired` kernel.
It builds a journaled image with 135,000 regular files and 147,456
inode slots. Linux 6.12.121 writes a file whose inode is above 131,072.
Keruba verifies the data, changes it, renames the file, adds and removes
a hard link, then unmounts and remounts the disk. The file still has
the same inode number. Linux verifies the new name, data, inode number
and link count. The host runs `e2fsck -fn` and `debugfs` before the first
boot and after each shutdown.

Install native `mke2fs`, `debugfs` and `e2fsck` and the normal
[BusyBox reference artifacts](../shell/README.md). The output
directory must be new. Set `--kernel` to the matching Arm raw Image or
x86-64 ELF. Use `--accel tcg` on a host without KVM.

```sh
python3 -B compat/ext4/wide.py --out target/wide-arm --kernel path/to/Image
python3 -B compat/ext4/wide.py --out target/wide-x86 --kernel path/to/keruba-linux.elf --x86_64
```

The default disk is 192 MiB with six groups. On a host filesystem
that supports sparse files, `--large` creates a sparse 64 GiB disk with
512 groups and eight descriptor blocks. Use `--size-gib 128` for
1,024 groups and sixteen descriptor blocks. All three sizes passed on
Arm and x86-64. A separate in-memory test persists and reopens inode
23,953,408 of a 731-group volume. Creating each guest fixture briefly
uses 135,000 empty files on the host. The test never mounts the guest
disk on the host and never modifies an image supplied with `--fixture`.
Use a pristine copy if reusing a fixture, since each test expects the
starting file to be empty. The guest needs enough RAM to import every
directory entry and the live inode metadata.
