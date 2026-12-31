# Install BusyBox from a running Keruba guest

Start with the pinned [AArch64](../../README.md#run-busybox-on-aarch64)
or [x86-64](../../README.md#run-busybox-on-x86-64) inputs and the
[offline formatter](README.md). For x86-64 add `--x86_64` to both
commands and use the matching Linux `bzImage` for reference boots.
Use a **new directory**. The installer
writes a disposable raw disk under it. No host mount or physical drive
is involved.

```sh
python3 -B scripts/linux_install.py --cpus 4 --out ~/keruba-oracle/installed
python3 -B scripts/linux_disk.py --root --cpus 4 ~/keruba-oracle/installed/root.img
```

The first command builds a disk kernel, installs BusyBox, boots the
result and exits. The second starts an interactive login shell on the
installed system. Try `echo saved >/root/note`, `sync` and `exit`. Run the
second command again and use `cat /root/note`. File changes persist in
`root.img`. To check the disk with all guests stopped, run

```sh
python3 -B compat/ext4/fixture.py check ~/keruba-oracle/installed/root.img
```

## What the installer does

1. Format a 16 MiB journaled ext4 image with 4,096 inode slots. The
   disk starts with just `lost+found`. Boot Keruba from its RAM archive
   and mount the disk at `/mnt`. Inside the guest, create the directory
   tree, copy BusyBox and four files from `/etc`, compare the copies,
   install all 402 applet links in `/bin`, link `/sbin/init`, sync and
   unmount.
2. Boot Keruba again on the same disk, this time with
   `root=/dev/vda rootfstype=ext4 rw init=/sbin/init` and no initrd.
   Verify PID 1, the ext4 filesystem type, the BusyBox digest, modes,
   applet names, every link target and the CPU count. Write, sync, rename,
   read and remove a file in `/tmp`.
3. With `--linux-image`, boot the pinned Linux Image from the same root
   with the drive read-only. Repeat the installation checks, confirm the
   temporary files are gone, require a failed write and verify that the
   image hash stays identical.

Every stage requires a clean shutdown and a strict offline `e2fsck -fn`
on a copy. The runner saves `install.cpio`, QEMU commands, guest input,
serial and stderr logs, checker reports and `manifest.json` alongside
the disk. The manifest records each transition between disk hashes.
Check for `"result": "pass"` before using a disk. Failure preserves
the directory for diagnosis. Use a fresh path for another attempt.

For a larger volume and the extra Linux check, run

```sh
python3 -B scripts/linux_install.py --cpus 1 --size-mib 32 \
  --linux-image ~/keruba-oracle/6.12.121/out/Image \
  --out ~/keruba-oracle/checked-install
```

`--size-mib` accepts 16 through 512. `--kernel` selects a prebuilt
Keruba disk Image. `--timeout` sets a per-boot limit in seconds
(default 600). As in the [disk checks](CHECK.md), test guests use a
fixed starting clock. Subsequent interactive boots use the host clock.
Use only trusted local images. This is a serial BusyBox environment.
It does not configure networking or install a distribution.

## Install a compressed tree across two kernels

Add `--check-archive` with `--linux-image` to run four more boots.
The installer makes a separate `archive/root.img` and checks that the
original installed image stays unchanged.

```sh
python3 -B scripts/linux_install.py --cpus 4 --check-archive \
  --linux-image ~/keruba-oracle/6.12.121/out/Image \
  --out ~/keruba-oracle/archive-check
```

1. Keruba packs BusyBox, an executable symlink and two hard links to
   one settings file with `tar -czf`. It removes the source tree.
2. Linux unpacks the archive, executes the extracted program, changes
   the settings through the second name and creates a replacement
   archive. Linux remounts the root read-only before forced poweroff.
3. Keruba unpacks the update, runs the program and renames the tree
   to `/root/installed`.
4. Linux mounts the disk read-only and checks the installation. The
   executable must still match the original. Both names for the settings
   must share an inode, have mode `0640` and contain the updated value.

The logs and offline checks are in `archive/`. The `archive_boots` field
of the main manifest records the four disk transitions. No archive
leaves the guest disk.

Run `python3 -B scripts/linux_install_test.py` for the host checks.
See the separate [applet test](APPLETS.md) for a directory rename
across writable Keruba and Linux boots.
