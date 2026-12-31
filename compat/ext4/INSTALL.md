# Install BusyBox from a running Keruba guest

Start with the pinned [AArch64](../../docs/running.md#run-busybox-on-aarch64)
or [x86-64](../../docs/running.md#run-busybox-on-x86-64) inputs and the
[offline formatter](README.md). The default commands use AArch64. See
[the x86-64 example](#install-on-x86-64) for the other platform.
Use a **new directory**. The installer writes a disposable raw disk under
it. No host mount or physical drive is involved.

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

## Install on x86-64

With the [x86-64 guest inputs](../x86_64/README.md#build-the-reference-inputs)
in place, this example creates a 64 MiB journaled root. Choose a fresh
output directory. On Apple Silicon, [cache both Docker images](../x86_64/README.md#use-apple-silicon)
first. The Linux reference boot uses the x86-64 `bzImage`.

```sh
python3 -B scripts/linux_install.py --x86_64 --cpus 4 --size-mib 64 \
  --linux-image ~/keruba-oracle/x86_64/guestbin/bzImage --check-archive \
  --out ~/keruba-oracle/x86_64/installed
python3 -B scripts/linux_disk.py --x86_64 --cpus 4 \
  --root ~/keruba-oracle/x86_64/installed/root.img
```

After `exit` shuts down the serial guest, start a separate Dropbear
guest to inspect the same disk at `/mnt`. Try `/mnt/bin/busybox --list | wc -l`.
The pinned BusyBox has 402 applets.

```sh
python3 -B scripts/linux_ssh.py --x86_64 --cpus 4 --read-only \
  --disk ~/keruba-oracle/x86_64/installed/root.img
```

To check files from either Keruba session under Linux, shut down the
guest and boot the same disk read-only with the reference kernel.

```sh
python3 -B scripts/linux_disk.py --x86_64 --cpus 4 --read-only \
  --linux-image ~/keruba-oracle/x86_64/guestbin/bzImage \
  --root ~/keruba-oracle/x86_64/installed/root.img
```

## What the installer does

1. Format a journaled ext4 image with 4,096 inode slots. The default
   size is 16 MiB. The disk starts with just `lost+found`. Boot Keruba
   from its RAM archive and mount the disk at `/mnt`. Inside the guest,
   create the directory tree, copy BusyBox and four files from `/etc`,
   compare the copies, install all 402 applet links in `/bin`, link
   `/sbin/init`, sync and unmount.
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
