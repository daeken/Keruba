# Keruba

Keruba is a from-scratch Rust **framekernel** designed for compositional
verification with Verus. Components share one privileged address space and
call each other directly, with explicit capabilities and contracts at their
boundaries. The core is independent of the Linux ABI. The long-term goal is
**full Linux userspace ABI compatibility**, so unmodified Linux programs can
run on Keruba. Linux kernel modules and internal kernel APIs are not targets.

## Boot Alpine Linux on AArch64

Keruba boots [Alpine 3.25.1](https://dl-cdn.alpinelinux.org/alpine/v3.25/releases/aarch64/)
from a writable, journaled ext4 root with **no initramfs**. Alpine's own
BusyBox runs `/sbin/init` as PID 1. OpenRC mounts `/proc` and a volatile
`/run`, sets the hostname, reaches the default runlevel and starts
`local`. The shell runs on `ttyAMA0`. The kernel identifies itself
as Keruba through `uname`.

[![Keruba serial console showing Alpine startup, uname and OpenRC status](docs/images/alpine-aarch64.png)](docs/images/alpine-aarch64.png)

On an Apple Silicon Mac with the [Rust toolchain and QEMU](#independent-boot-and-architecture-probes)
and Docker Desktop, build a fresh disk from the checkout.

```sh
docker pull --platform linux/arm64 debian@sha256:2c7d65beae867ab7d97e2dac88cd42dc17224fe1bc8e763c350bc2ce34962a1f
python3 -B compat/alpine/base.py fetch
python3 -B compat/alpine/base.py create ~/keruba-oracle/alpine/aarch64/root.img
python3 -B scripts/linux_disk.py --root --cpus 4 ~/keruba-oracle/alpine/aarch64/root.img
```

If the disk already exists, run only the last command. Try `uname -a`,
`cat /etc/alpine-release`, `rc-status` and `ldd /sbin/apk`. You can
install the four packages on the image directly from the guest.

```sh
apk --no-network --repositories-file /dev/null add /opt/apks/*.apk
echo '[2,3,5]' | jq add
exit
```

After shutdown, boot the same disk again. The installed packages persist.
The [Alpine guide](compat/alpine/README.md) covers the reference kernel,
the smaller minirootfs and the limits of this single-user console.
The [AArch64 results](compat/results/README.md#alpine-on-aarch64) cover
12 OpenRC boots and eight program tests across Keruba and Linux at one
and four CPUs. Alpine on x86-64 remains untested.

For a **local SSH login to Alpine** on a fresh temporary disk, build
[Dropbear](compat/dropbear/README.md) once and run

```sh
python3 -B compat/alpine/console.py --cpus 4
```

OpenRC starts Dropbear. The launcher connects over IPv4 loopback
and discards that disk on exit. See the [SSH screenshot](docs/images/alpine-aarch64-ssh.png),
[console setup](compat/alpine/README.md#local-ssh-console) and
[repeatable disk exchange](compat/alpine/README.md#repeat-the-disk-exchange).

## Run BusyBox on x86-64

The x86-64 Linux personality boots on QEMU's `pc-q35-9.2` board with
512 MiB and one to four CPUs. It loads a PVH ELF, enters ring 3 and runs
native static x86-64 Linux programs. The serial image runs BusyBox 1.37.0
as PID 1 and starts an ash shell on `/dev/ttyS0`.

[Build the pinned reference inputs](compat/x86_64/README.md#build-the-reference-inputs)
to put BusyBox at `~/keruba-oracle/x86_64/guestbin/busybox`. On an
x86-64 Linux machine with KVM access, run

```sh
rustup target add x86_64-unknown-none
python3 -B scripts/linux_shell.py --x86_64 --cpus 4
```

Try `uname -m`, `readlink /proc/1/exe`, and `seq 1 50000 | wc -l`.
Type `exit` to shut down. Use `--accel tcg` for software emulation.
Supply `--linux-image /path/to/bzImage` to boot Linux with the same archive.
`scripts/linux_build.sh --x86_64` builds just the kernel and prints its path.

The same flag selects x86-64 in the disk and SSH launchers. For example,
create a new journaled disk and boot directly from it with no initrd.

```sh
python3 -B scripts/linux_disk.py --x86_64 --cpus 4 --create --journal --root x64.img
python3 -B scripts/linux_disk.py --x86_64 --cpus 4 --root x64.img
python3 -B scripts/linux_ssh.py --x86_64 --cpus 4 --disk x64.img
```

Use a fresh path with `--create`. Each session owns the disk until it
shuts down. The SSH command boots from RAM, mounts the image at `/mnt`
and uses disposable keys with a loopback-only port. Linux hosts use
local e2fsprogs on private copies and the pinned native `dropbearkey`.
Keep `dropbear` and `dropbearkey` alongside the x86-64 BusyBox. On
Apple Silicon, [cache the two Docker images](compat/x86_64/README.md#use-apple-silicon)
before creating a disk or starting SSH.

For a quick persistence check, type `echo from-serial >/root/hello`,
`sync` and `exit` in the first session. Run `cat /root/hello` in the
second and `cat /mnt/root/hello` over SSH. After shutdown,
`python3 -B compat/ext4/fixture.py check --x86_64 x64.img` checks a
private copy.

You can also [install BusyBox from inside Keruba](compat/ext4/INSTALL.md#install-on-x86-64).
That path boots an initramfs once to populate an empty filesystem,
then boots the installed disk directly. With the Linux reference image,
the installer can check the same disk from Linux and exchange a compressed
application tree between the two kernels.

On a Ryzen 7 3700X with KVM, Keruba and Linux 6.12.121 matched all
**21 batch cases and the interactive shell transcript** on both the
serial and network images at each CPU count. The x86-64 tests also cover
process migration, signals, concurrent SSH, ext4 root installation and
journal recovery. One [seven-boot exchange](compat/x86_64/README.md#exchange-a-filesystem-across-architectures)
moved a writable volume from AArch64 to x86-64 and back. Both kernels
checked the same files on each architecture.

The [x86-64 results](compat/results/README.md#x86-64-on-q35) include
34 userspace checks, a [32-boot signal comparison](compat/x86_64/README.md#compare-signal-delivery-and-preemption)
and 776 ext4 boots, with 16 deliberately interrupted for recovery.
A separate stress run caught a reordered Ctrl-C echo on Linux.
The [platform contract](docs/x86-linux.md) and
[comparison commands](compat/x86_64/README.md#run-and-review-both-complete-suites)
describe these tests. The machine and devices are virtual. Physical
board boot is untested.

## Run BusyBox on AArch64

The AArch64 image boots an **external initramfs** or a
[read-write ext4 root](#save-files-on-an-ext4-disk) in QEMU. Unmodified
BusyBox 1.37.0 with static musl is the only executable in the serial
archive. Its `init` applet runs as PID 1 at EL0, reads
[`/etc/inittab`](compat/shell/inittab), mounts `/proc` and starts an
interactive ash login shell on `/dev/ttyAMA0`. On the development Mac, run

```sh
python3 -B scripts/linux_shell.py
```

Try `ps`, `tty`, `echo hello >/tmp/message` or `seq 1 50000 | wc -l`.
`readlink /proc/1/exe` shows `/bin/busybox`. Ctrl-C
interrupts the foreground command. Type `exit` or Ctrl-D to shut down. Files
live in guest RAM. The launcher builds the kernel, checks the BusyBox
digest and passes the archive to QEMU with `-initrd`.

To make just the bootable `newc` archive, choose a new filename and run

```sh
python3 -B scripts/linux_shell.py --pack-only --archive-out /tmp/keruba-initramfs.cpio
```

For a **local SSH shell**, use the optional network image and Dropbear
2026.95. The launcher creates temporary keys, pins the guest host key and
connects through a restricted QEMU network forwarded to IPv4 loopback.

```sh
python3 -B scripts/linux_ssh.py
```

Dropbear runs as PID 1 and starts another Dropbear process for the
connection. The [recorded SSH session](compat/results/arm64-2026-12-30.json)
shows the terminal and both process names.

```text
keruba-ssh$ /bin/busybox tty
/dev/pts/0
keruba-ssh$ /bin/busybox cat /proc/1/comm /proc/$PPID/comm
dropbear
dropbear
```

Run `readlink /proc/1/exe` and `readlink /proc/$PPID/exe` to see the
executable for both processes. Each prints `/sbin/dropbear`. To see the
shell itself, run `readlink /proc/$$/exe`. It prints `/bin/busybox`.
In the interactive launcher, `exit` closes the shell and requests guest
poweroff.

A new checkout needs Rust 1.100.1, Python 3.10+, QEMU 11.1.4 and the
[pinned BusyBox artifact](compat/m4/README.md). Packaging alone needs
only Python and the BusyBox binary. SSH also needs OpenSSH,
local Docker for offline key generation,
[Dropbear and dropbearkey](compat/dropbear/README.md) and the separate
network dependency cache. Populate that cache once with
`cargo fetch --locked --manifest-path kernel/linux-net/Cargo.toml`.
Both launchers build offline and expect local inputs under
`~/keruba-oracle/`. The guest runs trusted root programs. Use this private
test environment only with trusted inputs.

To keep files across local SSH boots, attach a [disposable ext4 disk](#save-files-on-an-ext4-disk).
The launcher mounts it at `/mnt`. Dropbear and temporary login files stay
on the RAM root.

```sh
python3 -B compat/ext4/fixture.py create --empty --journal ~/keruba-oracle/work.img
python3 -B scripts/linux_ssh.py --cpus 4 --disk ~/keruba-oracle/work.img
```

Try `echo saved >/mnt/message`, `sync` and `exit`. Reopen with
`python3 -B scripts/linux_ssh.py --disk ~/keruba-oracle/work.img --read-only`
and run `cat /mnt/message`. The [SSH disk check](compat/dropbear/README.md#shared-ext4-data-disk)
exchanges one journaled image between Keruba and Linux over four boots.

## Save files on an ext4 disk

Keruba can **boot directly from read-write ext4** over VirtIO. BusyBox
`/sbin/init`, its shell, applets and configuration all come from the disk.
QEMU writes the image in place. Use only disposable, trusted test disks
and the [offline fixture tools](compat/ext4/README.md). The
[storage guide](docs/linux-storage.md) compares boot paths, size limits
and recovery behavior.

To [install from a running Keruba guest](compat/ext4/INSTALL.md), give
the installer a new directory. It copies BusyBox to a blank journaled
disk, installs all 402 applet links and boots the result without an
initrd. The second command opens an interactive shell on that disk.

```sh
python3 -B scripts/linux_install.py --cpus 4 --out ~/keruba-oracle/installed
python3 -B scripts/linux_disk.py --root --cpus 4 ~/keruba-oracle/installed/root.img
```

The optional [archive check](compat/ext4/INSTALL.md#install-a-compressed-tree-across-two-kernels)
uses a copy of the installation. Keruba and Linux exchange a compressed
application tree and execute the extracted program on each kernel.

For a smaller prepopulated test image, use a new filename.

```sh
python3 -B scripts/linux_disk.py --root --create --cpus 4 ~/keruba-oracle/root.img
```

In ash, try `echo hello >/root/message` and `exit`. Boot again with
`python3 -B scripts/linux_disk.py --root ~/keruba-oracle/root.img` and
run `cat /root/message`. Add `--read-only` to inspect the same disk
without changing any bytes. Use `df -k /`, `df -ki /` and `cat /proc/mounts`
to inspect the current filesystem. The [direct-root test](compat/ext4/ROOT.md)
boots Keruba and Linux from one image without an initramfs.

To keep the RAM root and mount a separate data disk, run

```sh
python3 -B scripts/linux_disk.py --create ~/keruba-oracle/data.img
```

In the BusyBox shell, mount the disk, write a file and unmount it.

```sh
mount -n -t ext4 /dev/vda /mnt
echo hello >/mnt/message
sync
umount /mnt
exit
```

Run the launcher again without `--create`. Mount the same disk and
run `cat /mnt/message` to read the saved file. After shutdown, use
`python3 -B compat/ext4/fixture.py check ~/keruba-oracle/data.img` for
an offline `e2fsck -fn` on a copy. The [interoperability test](compat/ext4/INTEROP.md)
passed with one and four CPUs. Linux and Keruba alternated four times on
one disk per run, with a clean check after every boot. The
[file I/O test](compat/ext4/FILEIO.md) checks partial writes, truncate and
regrowth, shared offsets and open files after unlink or rename. The [capacity test](compat/ext4/CAPACITY.md)
fills a disk, checks short writes and reuses space freed by truncation. The separate
[mount tests](compat/ext4/MOUNT.md) cover open descriptors, working
directories, replacement and read-only behavior. To [remount](compat/ext4/REMOUNT.md)
a live disk, use `mount -n -o remount,ro /mnt` or
`mount -n -o remount,rw /mnt`. Substitute `/` for a disk root. Close
writers first. Readers keep their open files across the transition.

For a root with an **internal ext4 journal**, metadata checksums and
4,096 on-disk inode slots, use

```sh
python3 -B scripts/linux_disk.py --root --create --journal --inodes 4096 --cpus 4 ~/keruba-oracle/journal.img
```

Try installing all 402 applets on this fresh journaled root.

```sh
mkdir /root/applets
/bin/busybox --install -s /root/applets
/root/applets/echo saved >/root/message
sync
exit
```

On subsequent boots, omit the creation options. Run
`/root/applets/cat /root/message` to use the installed link. The
[applet test](compat/ext4/APPLETS.md) verifies every link from Linux.

A writable mount
[replays supported transactions](compat/ext4/RECOVERY.md) before exposing
the filesystem. Keruba has recovered files from a forced Linux poweroff.
Linux has also recovered Keruba writes interrupted after commit and during
checkpoint. A [recovery test](compat/ext4/RECOVERY.md) publishes a new
inode and exchanges a directory with a file in one sync. Both kernels
recovered the whole old or new namespace at the tested cut points.
Keruba can [reclaim up to 32 open, unlinked regular files](compat/ext4/ORPHAN.md)
left on a legacy orphan list. After a simulated power loss on Keruba,
both kernels [reclaimed space from files held open at shutdown](compat/ext4/HELD.md). A read-only mount refuses a disk needing recovery.

All three [formats](compat/ext4/README.md) use 4 KiB blocks and
extent-based allocation. The default format supports one group up to
128 MiB. Both modern formats allow [up to four groups](compat/ext4/GROUPS.md)
and 512 MiB. Use `--size-mib` when creating a larger disk. The default
and `--modern` variants have
no journal and require clean shutdown. The [host tests](compat/ext4/HOST.md)
exercise checksum updates, resize reservations and sparse extent trees.
Keruba reads [Linux directory indexes](compat/ext4/INDEXED.md) with
one root pointing directly at leaf blocks. Metadata changes keep the
index. Adding, removing or renaming entries writes a linear directory.
Both modern formats also store small [`user.*` attributes](compat/ext4/XATTR.md)
inside file and directory inodes. Deeper indexes, ACLs and external
attribute blocks remain unsupported.
The format allows up to 32,768 on-disk inode slots per group. The RAM
root and the mounted namespace share 1,024 live inode slots and 1,536
directory entries in a disk build. Regular file contents [load on demand](compat/ext4/CACHE.md).
The 16 MiB arena holds RAM files and cached data. Larger regular files
support [range reads and writes](compat/ext4/RANGE.md), including sparse
writes up to a logical size of 512 MiB. Programs can [reserve space,
zero a range or punch a hole](compat/ext4/FALLOCATE.md) with `fallocate`.
Executables still need to fit in the arena.

Programs can [publish an unnamed file](compat/ext4/PUBLISH.md) with
`O_TMPFILE` and `linkat` or swap two names with
`renameat2(RENAME_EXCHANGE)`. This works across directories on the same
filesystem. Open descriptors retain their original files. Use `sync` to
flush changes and `exit` to power down cleanly.

Run the [disk checks](compat/ext4/CHECK.md) with the pinned inputs
and a new output directory.

```sh
python3 -B scripts/linux_disk_check.py --all --cpus 4 --out target/integration/disks
```

The [reviewed one- and four-CPU runs](compat/results/README.md#persistent-ext4-storage)
used the same kernel binary. Each covered 100 Keruba boots and 94 Linux
boots. In each run, 190 boots left clean filesystems and four intentional
interruptions required recovery. Both kernels recovered the expected
files and directory names.

## Run on multiple CPUs

The launchers default to one CPU. Add `--cpus 2`, `--cpus 3` or
`--cpus 4` for [parallel process execution](docs/smp.md) under QEMU
multithreaded TCG. Try this on the development Mac.

```sh
python3 -B scripts/linux_shell.py --cpus 4
```

Inside ash, `nproc` prints `4`. Run `taskset 8 nproc` to restrict that
command to CPU 3 and see `1`. Use `taskset -p $$` to check that the
shell still has mask `f`. Use `cat /proc/stat` to see CPU times and
`cat /proc/uptime` to see elapsed time and total idle time across CPUs.
The SSH launcher takes the same option.

Each CPU can run a different process in user mode. CPU 0 also handles
syscalls, scheduling, memory changes and devices. Processes have private
address spaces. Shared-address-space threads and CPU hotplug are outside
this profile.

## Check the userspace image

For x86-64 use the [comparison and storage runners](compat/x86_64/README.md#run-and-review-both-complete-suites).
For AArch64 choose a profile below.

```sh
python3 -B scripts/linux_check.py
python3 -B scripts/linux_check.py --paired
python3 -B scripts/linux_check.py --network
python3 -B scripts/linux_check.py --network --smp
```

The first command runs host checks and standalone QEMU probes built with
Clang. The second adds the pinned Linux 6.12.121 reference and boots each
shared archive twice per kernel. It checks the [collector](compat/m4/README.md)
(LLVM 21.1.6 on this Mac), the direct BusyBox login, a shell-script initrd
packed by system `cpio` and process names across fork and descriptor-based
exec. The third includes both sets and a four-boot SSH comparison.
The fourth replays the same BusyBox corpus twice on each kernel at every
supported CPU count. It runs the [26 standalone guest probes](compat/smoke/README.md)
on both images at one and four CPUs. Twelve more boots use a dedicated SMP archive to
test process migration, register preservation, per-CPU accounting and
shutdown with children still running. Two overlapping Dropbear sessions
also run on each kernel at one and four CPUs.

Four more boots run the [filesystem checks](compat/shell/README.md) in a BusyBox
shell that opens a hard link, moves it between directories and deletes
it. `readlink /proc/self/fd/3` follows that alias. Reopening the descriptor
still reads the original file after a replacement takes its name. The
executable tests also reopen and execute a deleted binary through
`/proc/self/exe` and a retained descriptor.

The [recorded SMP probes](compat/results/arm64-smp-2026-12-31.json) passed
all **12 boots** on Linux and Keruba. The four-CPU serial and VirtIO builds
recorded 134 and 135 process migrations respectively. Both collected three
outstanding contexts, parked all workers and checked zeroed frame reuse
after 8,487 retirements.

The [one-CPU network run](compat/results/arm64-2026-12-31.json) passed
all 29 checks, including **21 matching batch cases and an exact interactive
transcript**. The [expanded SMP run](docs/progress.md#multi-cpu-execution)
passed 38 of 42 checks. Linux reordered the Ctrl-C echo on two and four
CPUs. Both references failed and the runner skipped their Keruba pairs.
Separate Keruba boots matched previously accepted Linux transcripts
byte for byte at both CPU counts.

Add `--stress` for 500 immediate interrupts per kernel and, with networking,
25 consecutive logins. With `--smp` these run on four CPUs. In a
[separate stress run](docs/progress.md#multi-cpu-execution) both kernels
matched all 500 interrupts and Keruba passed all 25 logins. The combined
run failed because a one-CPU Linux boot omitted the `^C` echo in the
standard interactive case. Even with its 100 ms pause, Linux sometimes
reorders or omits the echo. The comparison requires exact bytes. See the
[measured scope](docs/linux-compatibility.md) and
[image contract](docs/linux-initramfs.md).

Verus checks the [user-buffer permission loop](verification/space/README.md)
for every page of a request given a stable view of the mappings. Other
checks cover the shared scratch window, boot geometry, address-space
authority, per-frame retirement, [user page descriptors](verification/retirement/README.md#user-page-descriptors),
frame index accounting and the VirtIO ring cursor. The
[SMP handoff proof](verification/handoff/README.md) checks the free CPU
mask and rejection of duplicate assignments and stale returns. A matching
receipt recovers the exact saved context. The [shutdown model](verification/handoff/README.md#shutdown)
checks which receipts are needed to clear the table. The
[mailbox proof](verification/exchange/README.md) checks exclusive ownership
and the value carried by each transfer given the atomic and cell contracts. The
[scheduler proof](verification/selection/README.md) checks CPU placement
and selection of each continuously eligible slot within 16 decisions.
Run `python3 -B verification/verify.py --status` to see the recorded
claims and remaining obligations. This only needs Python. With the
[pinned verifier](docs/verification.md), run
`python3 -B verification/verify.py --linked` for the 23 kernel suites, including the
[x86-64 page-table entry codec](verification/x86-leaf/README.md).
The [ELF proof](verification/elf-load/README.md) checks placement and
geometry for a supplied load segment and its predecessors. The
[file mapping proof](verification/file-tail/README.md) covers the page
reservations used to classify accesses beyond a file's end. Mapping
those results into a process and delivering signals remain open.
The [block proof](verification/block-range/README.md) covers disk capacity,
sector ranges and the progress of each transfer chunk.
The ext4 proofs cover [directory record bounds and placement](verification/ext4-record/README.md)
and [block group geometry](verification/ext4-groups/README.md), including
inode lookup and disjoint bitmap slices. The [free-block search](verification/ext4-search/README.md)
checks which bit the allocator selects and changes and when it reports
exhaustion. The [journal proof](verification/journal-plan/README.md)
checks the transaction footprint and the exact position of each record.
The [publication proof](verification/journal-order/README.md) checks
the order of the write and flush requests through checkpoint, assuming
the header and storage operations meet their contracts.
A [replay proof](verification/journal-replay/README.md) checks which
update a commit selects for one home block, including revokes.
The [extent proof](verification/ext4-length/README.md) distinguishes
initialized runs of 32,768 blocks from shorter unwritten reservations.
The [range proof](verification/ext4-window/README.md) checks which bytes
to copy on a page and which bytes to keep before EOF. The [cache
proof](verification/ext4-packing/README.md) checks the positions of live
extents during rotation. Whole-file placement, persistence and end-to-end
replay have runtime tests and remain unproved.
Omit `--linked` to include the standalone proofs and tool checks.
Hardware behavior, the full memory service and the Linux personality
remain outside these proofs. The earlier [activation image](kernel/m2b-activation/README.md)
still has static evidence only. The x86-64 Linux image has runtime coverage.
Its assembly, CPU setup and PCI device access are outside the proofs.
AArch64 now runs Alpine's dynamic musl programs. The x86-64 profile
still uses static executables. Shared-memory threads remain future work.

## Independent boot and architecture probes

Install [rustup](https://rustup.rs/), Python 3, and QEMU with
`qemu-system-aarch64` (`brew install qemu` on macOS). From the repo root:

```sh
./scripts/build.sh
./scripts/boot.sh
python3 scripts/smoke.py
```

The boot image prints `Hello from Keruba`. The smoke test also boots a separate
panic-probe image to check `¡AY KERUBA!`. See the [boot contract](docs/boot-contract.md)
for the supported platform and assumptions. This is a single-core serial boot,
not a milestone for memory isolation, Linux compatibility, or verified boot.

Run `python3 scripts/x86_smoke.py` for the parallel x86-64 slice: `qemu-system-x86_64`
boots a PVH-loaded image on `pc-q35-10.0`, prints the same hello line on COM1 and
stops through the `isa-debug-exit` test device, plus a separate panic probe. The
x86-64 target is an opt-in, not part of the default toolchain pin, so add it once:

```sh
rustup target add x86_64-unknown-none
```

The [x86-64 boot contract](docs/x86-boot-contract.md) covers this separate
serial probe. The Linux personality uses its own loader, paging and traps.

Run `python3 scripts/entry_smoke.py` for the separate M2 entry probe: a planned
EL1 exception returns, a GICv3 timer IRQ is acknowledged and torn down, and two
unexpected privileged traps stop the guest. See the [entry contract](docs/m2-entry-contract.md).
These are QEMU tests, not a proof of the exception or IRQ code.

Run `python3 scripts/m3_el0_smoke.py` for the first EL0 slice: an opt-in image
with fixed 4 KiB EL1 tables runs one pinned user program that reads a read-only
page and traps on `svc #0`, a build whose store to the read-only page is
reported as a permission fault, a build whose `svc #1` the trap handler
refuses, and a build whose `svc #0` sits one word before the compiled site so
the syndrome matches but the return address does not; the last two end at the
panic banner instead of resuming. See the
[EL0 probe contract](docs/m3-el0-probe.md). It is one program and one
address-space layout, not a userspace or Linux ABI.

Run `python3 scripts/m3_fixture_smoke.py` for the M3 fixture probe: an opt-in
image places the frozen 400-byte M3 decision-case fixture at its planned EL0
addresses, enters it once with a zeroed register file, and stops at its own
first `svc #0`. One stop build must be admitted; six discriminator builds must
each be refused with the captured vector the runner derives for them (the `svc`
immediate, an `svc` one word early, two individual registers, and the two
installed entry literals). Five of the six change one field each; the
`wrong-site` build changes both the return address and `x8`, and the contract
names which comparisons rest on the positive run instead. Six further builds
serve that first `svc` as a bounded `write` from a fourteen-word service vector
in the gate page, copy its bytes into a private sink and return to EL0 once, so
the fixture's second `svc` is the stop; four of them refuse an unknown vector
number, a pointer outside the EL0 leaves, an oversized count or a zero count.
See the [fixture probe contract](docs/m3-fixture-probe.md) and the
[syscall service contract](docs/m3-syscall-service.md). This historical
probe uses static pages from an offline generator and remains unproved.
The [initramfs image](docs/linux-initramfs.md) uses a separate ELF loader
and Linux syscall dispatcher.

Run `bash crates/frame-pool/check.sh` for the M2b scratch provider slice: a
host-tested two-frame lifecycle core (initial scrub, reserve/publish/report, the
withdrawal sequence, receipt acknowledgement, the private scrub and the single
reallocation) and a separate opt-in image that performs the real page-table
stores for those decisions and runs the A/B discriminator on one managed VA -
B's seed, A's fill, A's revocation and withdrawal, a fresh read-only mapping of
B that must load B's marker, then B unmapped with its lease live, A scrubbed
over all 4096 bytes and reallocated with a fresh identity. It also boots a
terminal-slot panic image and fourteen builds of a vector-gate image that
executes ten slots: four current-EL IRQ/FIQ ones against one armed GICv3
group, and the six lower-EL ones - three AArch64 and three AArch32 - entered by
an `eret` whose `SPSR_EL1` and `ELR_EL1` the row writes itself. See the
[frame-pool contract](docs/m2b-frame-pool.md). The
[window proof](verification/frame-window/README.md) covers admission,
withdrawal and exact receipt matching in software. The image and the
hardware effects still require a refinement proof.

## Design and evidence

- [Architecture and component dependencies](docs/architecture.md)
- [x86-64 boot, CPU and device profile](docs/x86-linux.md)
- [Foundational contracts](docs/contracts.md)
- [Decision records](docs/adr/0001-core-authority-boundaries.md)
- [Verification workflow and trust inventory](docs/verification.md)
- [Linux behavioral reference and compatibility tracking](docs/linux-compatibility.md)
- [Development log](docs/progress.md)

We defer proofs, not provability. The trust inventory distinguishes what Verus
proves from what is tested or only specified. Neither a standalone proof nor a
QEMU smoke test establishes end-to-end kernel verification.

Licensed under [MIT](LICENSE). Use public specifications, public reference
implementations, and appropriately licensed dependencies.
