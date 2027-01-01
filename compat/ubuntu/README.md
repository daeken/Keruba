# Ubuntu on AArch64

For the complete Ubuntu Server cloud filesystem, use the
[Server console guide](cloud.md). It starts Ubuntu's systemd and opens
Bash with journald and Python available. This page covers the smaller
Ubuntu Base images and the tests that led to the Server boot.

Keruba boots a 256 MiB journaled ext4 disk containing the complete
[Ubuntu Base 26.04.1 arm64 archive](https://cdimage.ubuntu.com/ubuntu-base/releases/26.04/release/).
Ubuntu's unmodified Bash runs as a login shell. A session on Keruba printed

```text
ubuntu# uname -a
Linux keruba 6.12.121-keruba Keruba Linux personality aarch64 GNU/Linux
ubuntu# grep PRETTY /etc/os-release
PRETTY_NAME="Ubuntu 26.04.1 LTS"
ubuntu# dpkg-query -W bash dash libc6
bash    5.3-2ubuntu1
dash    0.5.12-12ubuntu3
libc6:arm64    2.43-2ubuntu2.3
```

Ubuntu Base ships without a bootable init. [The builder](base.py) adds a
static BusyBox in `/opt/keruba`, an init symlink, [inittab](inittab) and
a [console script](console.sh). BusyBox mounts proc and tmpfs, then runs
Ubuntu's `/bin/bash`. The normal command search path contains Ubuntu's
programs. When Bash exits, init unmounts `/run`, syncs the disk, remounts
the root read-only and powers down.

For the full Server package set, [boot the Ubuntu cloud root](cloud.md).
For Ubuntu's own init on a smaller disk, use the [systemd console](#start-a-systemd-console)
or the [automated Server service test](server.md).
Use the [package check](#install-a-local-package) to exercise `dpkg`
on a persistent disk without a network connection.

## Start a systemd console

This [launcher](systemd_console.py) boots Ubuntu's `/sbin/init` on Arm.
The disk contains Ubuntu Base and a selection of additional files from
[Ubuntu Server](server.md). It keeps the original Base files, including
Bash, glibc and the package database. It adds systemd's binaries,
libraries and selected units directly. `dpkg` has no separate package
records for those additions. No BusyBox build is required.

With the [Arm tools and pinned formatter](../../README.md#boot-alpine-linux-on-aarch64)
available, run these commands from the repository root.

```sh
python3 -B compat/ubuntu/base.py fetch
python3 -B compat/ubuntu/server.py fetch
python3 -B compat/ubuntu/systemd_console.py run
```

[The default target](keruba-console.target) starts a [Bash service](keruba-console.service)
on `/dev/console` after the basic system and journald are up. Expect
a direct root shell with job control and no login prompt. This is a
local VM for trusted programs. The network has no forwarded ports.
Use `exit 0` to end the service successfully and power off. If you type
`exit` after a failed command, Bash can return its last status. Systemd
will still shut down and will log the unsuccessful exit.

The [screenshot](../../docs/images/ubuntu-aarch64.png) captures the live
four-CPU session in an xterm.js serial terminal. The header belongs to
the host terminal. `uname -sr` reports `Linux 6.12.121-keruba`. The
release matches `/proc/sys/kernel/osrelease`. Ubuntu reported
`systemd` for PID 1, `active` for journald and `4` for `nproc`.

To keep files after shutdown, choose a new image path once and reuse the
second command. Keep one writer per image.

```sh
python3 -B compat/ubuntu/systemd_console.py create target/ubuntu-console.img
python3 -B compat/ubuntu/systemd_console.py run --writable target/ubuntu-console.img
```

Use `--disk PATH` for a disposable copy of a pristine image, `--cpus 1`
for a single CPU, or `--linux` for the pinned Linux reference. Two
[offline builds](test_systemd_console.py) produced the same 256 MiB disk
with SHA-256 `f36c4f0f49fd1049ccd06b70b4a5eceba4f417cd21be417f30eb84105c72e1e7`.

## Start a shell

Use the [Arm prerequisites](../../README.md#boot-alpine-linux-on-aarch64)
including the pinned formatter container, and build the
[pinned BusyBox](../m4/README.md#reproduce) through the BusyBox build step.
The Linux reference kernel is only needed for comparisons. Run these
commands from the repository root.

```sh
python3 -B compat/ubuntu/base.py fetch
python3 -B compat/ubuntu/console.py
```

The first command downloads the archive into `~/keruba-oracle/ubuntu/aarch64`
or verifies the existing copy. The second creates a disposable disk offline,
builds Keruba and opens a serial console on four virtual CPUs. Use
`--cpus 1` for a single CPU. Use `exit` to shut down cleanly.

**To keep changes**, create your own disk once. The builder refuses to
overwrite it.

```sh
python3 -B compat/ubuntu/base.py create ~/keruba-oracle/ubuntu/aarch64/root.img
```

Reuse this command on each boot. Only one guest should open the disk at
a time.

```sh
python3 -B compat/ubuntu/console.py --writable ~/keruba-oracle/ubuntu/aarch64/root.img
```

For example, run `echo hello > /root/message` and `exit`. Boot again and
run `cat /root/message`. Files in `/run` live in memory until shutdown.
For disposable boots from a **pristine** disk use `--disk PATH`. The
launcher checks its digest before booting a private copy.

The launcher uses `bash scripts/linux_build.sh --network --large-root`.
The network build includes VirtIO entropy for glibc's `AT_RANDOM`. QEMU
uses a restricted user network with no forwarded ports. The larger disk
profile has 8,192 inode slots and 8,192 directory entry slots. The 16 MiB
file data arena is shared between cached ext4 files and RAM filesystems.
It loads file contents on demand. Of the VM's 512 MiB of RAM, this
Arm build reserves 128 MiB for private user pages in [two banks](../../docs/linux-initramfs.md)
and another 16 MiB for [shared tmpfs and ext4 mappings](../../docs/linux-storage.md#shared-file-mappings).
Multiple systemd helpers can be loading their libraries at once.
The process limit is 16 and each process has at most 64 descriptors.

## Compare with Linux

With the [Linux 6.12.121 reference](../m4/README.md#reproduce) cached,
choose a new output directory on a volume with about 3 GiB free.

```sh
python3 -B compat/ubuntu/check.py target/ubuntu-base
python3 -B compat/ubuntu/check.py --review target/ubuntu-base
```

The default run covers Keruba and Linux at one and four CPUs. Each pair
starts with a fresh copy of the same disk. The guest checks Bash login
and job control, Dash arithmetic, `uname`, Ubuntu's release, `dpkg-query`,
`grep`, `apt --version` and a pipeline through `tr`. It mounts cgroup v2,
moves the shell into a nested group, checks that a child inherits it, then
moves back and removes the empty groups. It writes markers under `/root`
and `/run`.
A second boot uses the first boot's disk and checks that only the root
marker survived. `e2fsck -fn` must accept the disk after every shutdown.
The review repeats the checks on saved commands, input, serial output,
exit status and disk images without booting a guest.

All eight boots and the subsequent review passed on 31 December 2026 UTC.
The [fixture tests](test_base.py) also rebuilt the disk twice and compared
Bash, Dash, glibc and the package database byte for byte with the archive.

| Input | SHA-256 |
| --- | --- |
| Ubuntu Base tarball | `5a1906794ced63a71a8119c3f211ef5f0bbe0a243001b4bbd41fdf80c5b219fd` |
| Pristine ext4 disk | `4b7db6b05adea69142bedb7bccf464b170cabfcc2c5352b5abb037d50a30fa50` |

## Install a local package

The [package check](packages.py) uses the same inputs as the shell
comparison. Allow about 4 GiB for the disk snapshots.

```sh
python3 -B compat/ubuntu/packages.py target/ubuntu-packages
python3 -B compat/ubuntu/packages.py --review target/ubuntu-packages
```

1. Boot Keruba. Ubuntu's `dpkg-deb` builds an uncompressed `.deb` in
   `/run`. Its only payload is a short text file. `dpkg` installs it on
   ext4, then `dpkg-query`, `cmp` and `dpkg --audit` check the result.
2. Boot Linux from that disk. The temporary archive is gone. Ubuntu
   checks the installed package again and purges it.
3. Boot Keruba once more and check that the file and package record are
   gone and the database passes another audit.

The check also runs with Linux installing and Keruba purging. Both
directions passed on one and four CPUs on 31 December 2026 UTC. The
review repeated the serial checks and `e2fsck -fn` on all 12 saved disks.
This exercises the package database and local file installation. It
doesn't cover downloads, dependency resolution, maintainer scripts or
a distribution upgrade.

## Check the shared pages used by journald

The [small Arm test](shared_probe.c) boots as `/init` on both kernels.
It creates files in tmpfs, including a 24-byte file like journald's
sequence counter. It checks that a second mapping, a child process and
ordinary file reads see the same writes. It also tests private copies,
protection changes and access after the file is unlinked and closed.
The test needs the reference kernel, QEMU and the Arm build tools.
It runs on one and four CPUs without an Ubuntu download.

```sh
python3 -B compat/ubuntu/shared_probe.py target/ubuntu-shared
```

All four boots passed on 31 December 2026 UTC. See the
[Arm memory layout](../../docs/linux-initramfs.md) for the mapping limits.

## Hand off a file with shared ext4 mappings

The [ext4 probe](shared_disk.c) runs directly from an initramfs. It checks
that independent shared mappings, a forked child, and ordinary file I/O
see the same bytes. It also checks private copies, file growth with live
mappings, `sendfile`, and mapping lifetime after close and unlink. The
writer syncs and unmounts the filesystem. The other kernel boots with a
copy of that disk and checks all 12,325 bytes and the exact file length.
The writer also creates 513 hard links with 255-byte names in one
directory. The reader opens each one and checks its inode, length and
link count against the original file.
There are eight boots per architecture, covering both handoff directions
at one and four CPUs. Every disk must pass `e2fsck -fn`.
The [saved comparison](../results/ext4-shared-2ed9379/README.md)
includes the first failed boots and the successful repeats.

```sh
python3 -B compat/ubuntu/shared_disk.py target/shared-ext4-arm
python3 -B compat/ubuntu/shared_disk.py --x86_64 --accel kvm target/shared-ext4-x86
python3 -B compat/ubuntu/shared_disk.py --review target/shared-ext4-x86
```

Use the pinned [AArch64 reference](../m4/README.md#reproduce) or the
[x86-64 disk-test reference](../x86_64/README.md), and an architecture-matched
QEMU. On macOS select `--accel tcg` for x86-64. The default Keruba build
uses `--network --large-root`. Use `--kernel`, `--linux-image` and `--qemu`
to supply existing artifacts. The x86-64 profile uses host e2fsprogs by
default on Linux. Use `--native-tools` on either architecture to select
local e2fsprogs from `PATH`. The other default is the pinned offline
ext4 container. The probe requires a journaled ext4 data disk and can
copy one supplied with `--disk`.

For the [dynamic disk build](../alpine/ram/README.md#ordinary-arm-guests)
add `--dynamic-disk --kernel PATH`. Pass a raw Image for Arm and the
PVH ELF for x86-64. This gives each guest 2 GiB of memory and attaches
only the block device. The retained `machine.json` records this choice.
Both four-CPU handoffs passed in this configuration on both architectures.

To compile the archive on one host and boot on another, run
`python3 -B compat/ubuntu/shared_disk.py --build-initramfs target/shared-probe`
with Clang and Rust's linker installed. Add `--x86_64` when building
for x86-64. Copy `target/shared-probe/probe.cpio` and supply its path
with `--initramfs` on the test host. Use `--review` with the captured
directory to recheck the launch commands, disk handoffs, serial output
and exit statuses and rerun e2fsck. Review also accepts `--native-tools`.
