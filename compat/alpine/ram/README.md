# Alpine in an initramfs

The [Xavier rehearsal](../../../scripts/xavier_alpine.py) boots the
same uncompressed archive on the pinned Linux kernel and Keruba.
It uses the AArch64 Alpine 3.25.1 minirootfs, including the original
musl loader, BusyBox and package manager. It requires no disk or network.
The archive preserves the original file contents, modes and ownership
except for a new serial `/etc/inittab`. It normalizes timestamps and
adds the `/init` link, device nodes, shell profile snippet, test programs
and four packages. BusyBox init runs as PID 1. This is a minirootfs
with a login shell. The [OpenRC image](../README.md) uses an ext4 root.

## Run on QEMU

Use the [Xavier tools](../../../kernel/xavier/README.md#multicore-test),
the [pinned minirootfs and packages](../README.md) and the musl headers
from the [native thread build](../threads/README.md#build-from-the-offline-cache).
These commands assume those files are in the usual offline cache.

```sh
python3 -B scripts/xavier_alpine.py --smoke --linux ~/keruba-oracle/6.12.121/out/Image
```

To exercise the dynamic memory image, add `--ram-mib 6144`. Its files
go in `target/xavier/ram/`. This selects the kernel's `dynamic-ram`
feature. The command without the flag continues to test the small
fixed-bank image. An optional Linux comparison uses the same archive.

The build reads the archive and APKs from the host and checks their
digests. `--archive`, `--packages` and `--headers` accept alternate
paths. The files under `target/xavier/alpine/` include `Image`,
`keruba-linux.elf`, `alpine.cpio` and the serial recordings and
observations for each requested boot. With no test flags the script
only builds the three artifacts. It never writes to a board.

The four-CPU command line for the Keruba image includes the following.

```text
rdinit=/init keruba.audit=memory keruba.cpus=4 keruba.musl_threads=01,02,03,04,05,06
```

The first six checks exercise native [musl pthreads](../threads/README.md).
They include a broadcast to three waiters, a fork from a worker and 128
create and join cycles. After the login shell appears the runner checks
the release, CPU count, identity, [four parallel sums](parallel.sh)
and filesystem types. Each command waits for a new prompt.
The checker accepts the known cursor-position query from ash and the
Linux entropy initialization message. It checks the package diagnostics,
counts, command results and shutdown separately.

## Why one install must fail

An ordinary local install would disappear when this RAM root shuts down.
On Linux, `apk` reports that condition and returns 99. The first Keruba
comparison accepted the install because the initrd build had no
`statfs` syscall. Both kernels now report tmpfs for `/` and proc for
`/proc` and give the same refusal. The shell helper `local_apk` runs
`apk --no-network --repositories-file /dev/null` with the arguments
you supply.

```sh
stat -f -c "%t %T" / /proc
local_apk add /opt/apks/*.apk
local_apk add --force-non-repository /opt/apks/*.apk
jq -M -n "6*7"
tree -L 1 /opt
exit
```

The second command tests the warning. The third explicitly permits
the temporary installation of ed, oniguruma, jq and tree. Alpine still
checks the packages with its own keys. The expected jq answer is 42.
The test never requests a persistent change. The serial input and
device handoff differ between QEMU virt and the physical Xavier.

## Memory accounting

The dynamic image subtracts the linked kernel, firmware reservations,
input pages and allocator metadata from the firmware
RAM map. The boot log gives all four numbers in bytes. Total RAM equals
reserved plus metadata plus managed. The last number covers private pages, anonymous shared pages
and the kernel heap. Each shared frame is counted once regardless of the
number of mappings. The first frame in a 6 GiB rehearsal has a physical
address above 4 GiB. This exercises the 40-bit translation regime as soon
as the root filesystem is unpacked.

The runtime frame map indexes up to 64 physical banks below 1 TiB, within
the CPU's supported physical address width. Boot metadata uses a 32 GiB
virtual window and needs enough usable 2 MiB-aligned blocks. The separate
kernel heap window grows to 256 GiB of virtual address space. On larger
machines, the heap keeps enough single-page virtual slots for every
process-region table and allocates their physical backing only on demand.
Processes can still use managed physical RAM when general heap virtual
space is exhausted.

A tmpfs inode no longer needs an entry in a fixed-size table. The kernel
allocates storage on demand and reuses deleted slots after their last
reference closes. As with Linux tmpfs configured with `nr_inodes=0`,
`statfs` reports zero for both inode counters. The root is volatile.
Free physical memory still limits allocations. The Xavier archive must
fit in its 16 MiB loader window. Disk images have separate
filesystem accounting and their own profiles.

## Capacity test

Run a larger guest and compare the same Alpine executable files on Linux.

```sh
python3 -B scripts/xavier_alpine.py --ram-mib 4096 --capacity 768 2048 --smoke \
  --linux ~/keruba-oracle/6.12.121/out/Image
```

The numbers after `--capacity` are the anonymous mapping size in MiB
and the number of files in one directory. This also adds the two small
programs to the initrd for interactive use. [ram-check](ram-check.c)
verifies every byte starts at zero, writes a different pair of tags to
every 4 KiB page and checks all the tags while the whole allocation is
resident. It unmaps, then repeats. Keruba must recover the starting
free-memory count after each pass.

[inode-check](inode-check.c) creates a directory full of files, checks
each payload, compares directory inode numbers with `fstat` and sorts
them to detect duplicates. The probe allocates its bookkeeping at run
time and can generate up to 9,999,999 distinct numbered names. It unlinks every second file, holds
one open while replacing its path, and checks every file again. The
`--large` option adds a 17 MiB file and a sparse write at 8 GiB. Those
checks are mandatory for the automated comparison. A guest with enough
RAM can run `ram-check 4608` and `inode-check 150000 /tmp --large`.

## Shared anonymous memory comparison

```sh
python3 -B scripts/xavier_alpine.py --shared 32 --smoke \
  --linux ~/keruba-oracle/6.12.121/out/Image
```

On its own, `--shared` runs a separate test and writes its serial
records under `target/xavier/shared/`. It accepts at least 3 MiB and
must leave room for the kernel and other allocations. Combine it with
`--capacity` to exercise all three workloads in the same boot under
`target/xavier/ram/`.

```sh
python3 -B scripts/xavier_alpine.py --ram-mib 4096 --capacity 256 65536 --shared 256 --smoke \
  --linux ~/keruba-oracle/6.12.121/out/Image
```

The probe checks every page across `fork`, verifies that the child's `mprotect` does not affect
its parent's alias, and wakes a futex shared by the two processes. The
parent verifies the final data after the child unmaps its alias, then
unmaps and remaps to check zeroing. The Keruba run also checks that
`sysinfo` charges one backing per shared page and restores the free count.

## Ordinary Arm guests

QEMU virt also supports these opt-in builds. Use the standard AArch64
boot protocol with its PL011 console and GICv3. Both builds read the
device tree supplied by QEMU. They run with RAM above 4 GiB and keep
the entire supervisor region between the low and high user mappings
out of the user allocator. A large initrd gets a read-only, non-executable
kernel mapping covering only the pages it occupies.

```sh
cargo build --locked --release --target aarch64-unknown-none-softfloat \
  -p keruba-linux --features dynamic-ram,paired
cargo build --locked --release --target aarch64-unknown-none-softfloat \
  -p keruba-linux --features dynamic-disk,paired
```

The second build can boot raw ext4 through VirtIO. It grows the VFS
namespace and allows explicit tmpfs inode quotas. A hosted test mounts a
checksummed ext4 image with 66,000 files, modifies a high-numbered
inode, and verifies its data, name, number and xattr after remounting.
It also tests tmpfs alongside ext4. The volume's own inode supply,
the ext4 formats Keruba understands, the file cache and the journal
batch size all still matter. The fixed Server and bootstrap profiles
are separate builds.

## Distribution builds

Use the same launcher as the fixed images. The following commands print
the path to the built kernel. The third and fourth commands combine
the Server userspace support with the runtime allocator.

```sh
bash scripts/linux_build.sh --dynamic-ram
bash scripts/linux_build.sh --dynamic-disk
bash scripts/linux_build.sh --network --dynamic-disk --server-root
bash scripts/linux_build.sh --x86_64 --network --dynamic-disk --server-root
```

A disk build adds a 20 MiB staging buffer from the managed page pool.
Dynamic builds allocate filesystem tables and mapped file pages as needed.
The `--large-root` and `--server-root` options also enable the mount APIs
used by systemd. The `--bootstrap` profile keeps its separate memory banks.
The fixed build commands and their provenance records stay unchanged.

## x86-64 guests

The q35 guest uses the same dynamic builds with `--target x86_64-unknown-none`.
Use the ELF file directly with the [PVH command line](../../../scripts/linux_x86.py).
PVH supplies the actual E820 RAM map. The kernel keeps the boot information
and module pages reserved even when the initrd lands above the original
512 MiB window. Firmware holes and the PCI window are unavailable. The
first two memory reports distinguish that map from the smaller pool left
after the kernel allocates its metadata.

The initrd profile has booted with 512 MiB, 2 GiB and 6 GiB under TCG.
With 4 GiB, four CPUs and an x86-64 Alpine minirootfs it has exercised
both private and shared pages above 4 GiB of physical address space.
Each process has a 64 GiB high mapping area, separate from low program
addresses and the supervisor mappings. This is a finite virtual address
range, independent of the number of usable physical pages.

## Compare the ordinary guests with Linux

The [RAM runner](../../../scripts/linux_ram.py) builds a four-CPU
`dynamic-ram,paired` kernel and a matching Alpine initramfs. It runs
the private mapping, file, shared memory and pthread checks together.
The x86-64 guest also verifies low address placement with `MAP_32BIT`,
protection changes across a fork and zeroing after reuse.

```sh
python3 -B scripts/linux_ram.py --ram-mib 4096 --capacity 128 150000 --shared 128 \
  --linux ~/keruba-oracle/6.12.121/out/Image
python3 -B scripts/linux_ram.py --x86_64 --ram-mib 4096 --capacity 128 150000 --shared 128 \
  --musl-include /usr/include/x86_64-linux-musl \
  --linux ~/keruba-oracle/x86_64/guestbin/bzImage
```

Each command boots Keruba and the pinned Linux 6.12.121 kernel
using the same archive. Omit `--linux` for a Keruba-only run.
Install the matching [Alpine x86-64 inputs](../../x86_64/alpine/README.md)
in the offline cache. The x86-64 build needs the target's musl headers
for the syscall numbers and `struct stat` layout. The directory shown
is from Debian's x86-64 musl-dev package. It can be copied to a cross
build host. The Arm build uses the pinned development APK.
The inode and shared-memory programs check the target's directory
flag, stat layout and futex call number at compile time. A cross compiler
can otherwise produce a valid x86-64 executable that calls the wrong
system call with constants taken from Arm headers.

The default output under `target/linux/ram/<architecture>` includes
the initrd and separate `keruba` and `linux` directories. Each successful
boot writes `record.json` with hashes and the parsed results next to
the serial bytes. Use `--out` for a separate run. The checker verifies
the requested page count, two complete write and read passes, the
kernel's page and byte totals, inode identity and uniqueness, unlink
and replacement, supported sparse offsets, cross-process aliases and
clean shutdown.
