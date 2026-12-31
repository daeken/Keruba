# Alpine on Keruba · AArch64

For the q35 guest, see [Alpine on x86-64](../x86_64/alpine/README.md).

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
A direct root shell assumes a trusted local operator. The default serial image
has no password prompt or network interface. Run only one writer at a time.

The [screenshot](../../docs/images/alpine-aarch64.png) captures a live
four-CPU boot in an xterm.js serial terminal. Its title bar is part of
the host terminal. Keruba, OpenRC and the guest shell produced the output.
The guest booted a private copy of the pinned disk from this recipe.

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

## Local SSH console

The [optional launcher](console.py) uses the same Alpine base in a private,
temporary directory. It requires the cached Alpine inputs, the two pinned
server tools from the [Dropbear build](../dropbear/README.md) in
`~/keruba-oracle/dropbear/build-c`, OpenSSH and `ssh-keygen`. The terminal
uses a separate kernel built with `--network --disk`. Your persistent
serial image stays untouched. Changes in the SSH guest disappear on exit.

On a new checkout, cache the dependencies for the network build once.
The launcher builds the kernel offline.

```sh
cargo fetch --locked --manifest-path kernel/linux-net/Cargo.toml
python3 -B compat/alpine/console.py --cpus 4
```

[![Installing packages over local SSH on Alpine](../../docs/images/alpine-aarch64-ssh.png)](../../docs/images/alpine-aarch64-ssh.png)

The first three lines and window title in the capture come from the
launcher and terminal. The remaining text is the live SSH session.
The new `jq` executable runs immediately after `apk` installs it.

OpenRC's `local` service runs the [startup script](console.start). It
mounts devpts, sets up the guest's network interface and uses the guest
RNG to generate a fresh Dropbear host key under `/run`. The launcher
pins the public key from the guest serial port for this one connection.
Only the temporary client's public key goes onto the disk. The private
client key stays in the host's temporary directory. The client uses no
existing SSH identities or agent. Access is limited to a single trusted
root account. QEMU restricts the guest network and forwards one ephemeral
port on `127.0.0.1`. It offers no package mirror or Internet access.

Run `uname -srm`, `uname -v`, `tty` and `rc-status` in the resulting login
shell. Keruba reports `Linux 6.12.121-keruba aarch64` and the version string
`Keruba Linux personality`. The pinned Linux reference reports
`Linux 6.12.121 aarch64` from `uname -srm`.
On exit the launcher requests normal shutdown through the serial console.
OpenRC [stops the server](console.stop), the guest syncs and powers off,
and the launcher checks the volume and removes the private directory.
Use the [serial disk](#use-the-disk) for work that should persist.

To check this setup without an interactive login, run the commands
below. The second requires the pinned Linux reference. Each test runs
a command that exits with status 37, then reads its file back through
a second connection with a PTY. Both connections check `uname -srm`.
The first compares the system name, release and version with the
matching files in `/proc/sys/kernel`. The second checks for `/dev/pts/0`.

```sh
python3 -B compat/alpine/console.py --check --cpus 4
python3 -B compat/alpine/console.py --check --cpus 4 --linux
```

## Repeat the disk exchange

With Alpine cached and the [pinned Linux Image](../../docs/linux-compatibility.md#reproduce-the-kernel-configuration)
in `~/keruba-oracle/6.12.121/out/Image`, use a new output directory.
Allow about 1 GiB for both CPU counts.

```sh
export PATH="$HOME/.cargo/bin:$PATH"
out=target/integration/alpine-check
python3 -B compat/alpine/check.py "$out"
python3 -B compat/alpine/check.py --review "$out"
python3 -B -m unittest compat.alpine.test_check compat.alpine.probe.test_probe
```

The [runner](check.py) builds Keruba, creates a new root offline, and
checks the Linux, QEMU and filesystem pins. To reuse a pristine copy, pass
`--disk ~/keruba-oracle/alpine/aarch64/root.img`. The runner copies it
and verifies the pinned digest before the first boot. A disk already used
for a writable boot will have a different digest. To run a shorter sequence,
choose `--cpus 1` or `--cpus 4`.

Each CPU count starts with the same clean base. Every subsequent step
boots a copy of the previous disk. A fresh QEMU process runs each kernel.

| Boot | Kernel | What runs after OpenRC starts |
| --- | --- | --- |
| 1 | Keruba | Install and execute the four local packages |
| 2 | Keruba | Execute them again with no installation step |
| 3 | Linux | Check the Keruba installation, run the programs and remove the packages |
| 4 | Linux | Reinstall and run the same programs |
| 5 | Keruba | Check the Linux installation, run the programs and remove the packages |
| 6 | Linux | Confirm the original package list and the BusyBox `tree` link |

The [shell session](session.sh) compares the installed package names,
binary hashes, dynamic library paths, `jq` output and tool versions. It
also checks the kernel and CPU count, Alpine release, PID 1, filesystem
types, service status, contention on a duplicated file lock, the full
boot history under `/root` and the absence of the previous marker under
`/run`. The serial reader separates command echo from observed output.
It allows variable library addresses, trailing spaces and two complete
timestamped Linux notices about entropy readiness and timer latency.
Both notices stay in the captured serial log. It requires a successful shell
status, service shutdown and poweroff. A four-CPU Keruba boot also has
to return every user context and park the three workers.

The independent review rereads the raw serial bytes, QEMU commands, host
statuses and serial inputs. It recalculates hashes and runs `e2fsck -fn`
on private copies of all retained filesystems. Keep the directory in
place for review. The invocation records use absolute paths.

The [original disk exchange report](../results/arm64-alpine-2026-12-31.json)
records the earlier `Keruba 0.1.0` identity under `keruba-alpine/1`.
`--review` uses the recorded schema to check the original captures. New
runs use `keruba-alpine/2` and require `Linux 6.12.121-keruba` on Keruba.

## Isolate program loading

Run both programs on the pinned AArch64 Linux and Keruba images at
one and four CPUs. This builds fresh inputs and keeps all eight captures.

```sh
export PATH="$HOME/.cargo/bin:$PATH"
out=target/integration/alpine-programs
python3 -B compat/alpine/programs.py "$out"
python3 -B compat/alpine/programs.py --review "$out"
python3 -B -m unittest compat.alpine.test_programs compat.alpine.probe.test_probe
```

The [dynamic probe](probe/README.md) builds a PIE and two shared objects
against Alpine's own musl, runs them on both kernels and checks exit 73.
The [mapping probe](mapper/mapper.c) uses a separate initramfs to exercise
private fixed mappings, partial-page zero fill, executable file mappings
and the signal code and address for a whole page beyond EOF. It restores
the unchanged terminal settings with `TCSETSW` to drain the last write
before PID 1 exits. In this freestanding test only, Linux reports the
status in its termination diagnostic for PID 1. Normal Alpine disk boots
shut down through OpenRC and power off.

To exercise only the mapping probe, run

```sh
python3 -B compat/alpine/mapper/run.py target/integration/alpine-mapper \
  --kernel "$(scripts/linux_build.sh)" \
  --linux-image ~/keruba-oracle/6.12.121/out/Image --cpus 4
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
