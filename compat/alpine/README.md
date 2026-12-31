# Alpine on Keruba · AArch64

[Boot a new disk](../../README.md#boot-alpine-linux-on-aarch64) with the
pinned AArch64 Rust target, QEMU 11.1.4 and the
[offline formatter](../ext4/README.md). The formatter and package
installer run in the pinned arm64 Debian container without networking
or host mounts. The guest itself boots under QEMU. It uses the
`virt-10.0` board, 512 MiB, one to four CPUs, PL011 serial and a
single raw VirtIO disk.

## What boots

The [official minirootfs](https://dl-cdn.alpinelinux.org/alpine/v3.25/releases/aarch64/alpine-minirootfs-3.25.1-aarch64.tar.gz)
contains musl, BusyBox, the apk package manager and its database.
Its default inittab refers to OpenRC, which is distributed separately.
[base.py](base.py) uses Alpine's own package manager in a private
directory to install `alpine-base`, including OpenRC 0.64.3, from
[13 pinned packages](packages.sha256). It enables the stock `hostname`
and `local` services with `rc-update`. Four more official packages
are available in `/opt/apks` for the running guest. No guest binary
is rebuilt. Only `fetch` goes online. It checks the archive and all
17 packages, reuses exact matches and refuses to replace a changed file.

The [serial inittab](inittab) runs `sysinit`, `boot` and `default`,
waits for a login shell and invokes `openrc shutdown` when the shell
exits. The last steps sync, remount the disk read-only and power off.
A direct root shell assumes a trusted local operator. No password
prompt or network interface is configured. Run only one writer at a time.

The [screenshot](../../docs/images/alpine-aarch64.png) captures a live
four-CPU boot in an xterm.js serial terminal. Its title bar is part of
the host terminal. Keruba, OpenRC and the guest shell produced the output.
The development image used the same Alpine versions and services as
the published recipe. The recipe omits the timestamped package staging log.

## Use the disk

In the guest try `rc-service hostname status`, `rc-service local status`,
`cat /proc/mounts`, `df -h / /run`, `apk --version` and `nproc`. A file
under `/root` survives the next boot. A file under `/run` lives only
until unmount or shutdown. New shell sessions use `/root` as home.

The root starts with 26 installed packages. To install the four
supplied extras locally, run the following from the serial prompt.

```sh
apk --no-network --repositories-file /dev/null add /opt/apks/*.apk
jq -n '6 * 7'
ldd /usr/bin/jq
tree -L 1 /opt
apk --no-network --repositories-file /dev/null info -e jq tree
```

`--repositories-file /dev/null` skips the usual online indexes. Alpine
retains its package keys and verifies local packages. The command
installs `ed`, `oniguruma`, `jq` and `tree`. Use the same flags with
`del ed jq oniguruma tree` to remove them. The profile has no remote
repository access.

Once the guest has shut down, check the image on a private copy or
boot the [Linux 6.12.121 reference](../configure-linux-reference.sh).
The latter uses the same drive, console, CPU count and `/sbin/init`.

```sh
disk=~/keruba-oracle/alpine/aarch64/root.img
python3 -B compat/ext4/fixture.py check "$disk"
python3 -B scripts/linux_disk.py --root --cpus 4 --linux-image ~/keruba-oracle/6.12.121/out/Image "$disk"
```

## Smaller serial image

To isolate dynamic startup from OpenRC, start with the same release
and replace only the serial inittab. This image contains the original
16 packages and runs the ordinary Alpine shell and apk. If the
minirootfs is already cached, skip `fetch`.

```sh
python3 -B compat/alpine/fixture.py fetch
python3 -B compat/alpine/fixture.py create ~/keruba-oracle/alpine/aarch64/mini.img
python3 -B scripts/linux_disk.py --root --cpus 4 --read-only ~/keruba-oracle/alpine/aarch64/mini.img
```

## Boundaries

- AArch64 ELF64 with 4 KiB pages, fixed placements and private mappings.
  Alpine's musl loads and relocates shared objects. Each process has
  its own address space. Threads sharing memory remain unsupported.
- Single-user root, one supported ext4 volume and a single volatile tmpfs
  on an ext4 directory. The filesystem arena is 16 MiB shared with the
  cache. There are 1,024 active inode slots and 1,536 ordinary directory
  entries. The raw disk is 64 MiB. Its free space can exceed those
  in-memory limits.
- This is a minimal OpenRC configuration for the virtual machine. It
  does not configure a hardware discovery stack, full sysfs, cgroups,
  a package mirror, or a general multi-user installation.
