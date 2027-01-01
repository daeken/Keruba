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
input pages, shared alias store and allocator metadata from the firmware
RAM map. The boot log gives all four numbers in bytes. Total RAM equals
reserved plus metadata plus managed. The last number covers both processes
and the kernel heap. The first frame in a 6 GiB rehearsal has a physical
address above 4 GiB. This exercises the 40-bit translation regime as soon
as the root filesystem is unpacked.

A tmpfs inode no longer needs an entry in a fixed-size table. The kernel
allocates storage on demand and reuses deleted slots after their last
reference closes. As with Linux tmpfs configured with `nr_inodes=0`,
`statfs` reports zero for both inode counters. The root is volatile.
Free physical memory still limits allocations. The archive must still
fit in the initial 16 MiB loader window. Disk images have separate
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
them to detect duplicates. It then unlinks every second file, holds
one open while replacing its path, and checks every file again. The
`--large` option adds a 17 MiB file and a sparse write at 8 GiB. Those
checks are mandatory for the automated comparison. A guest with enough
RAM can run `ram-check 4608` and `inode-check 150000 /tmp --large`.

## Shared anonymous memory comparison

```sh
python3 -B scripts/xavier_alpine.py --shared 32 --smoke \
  --linux ~/keruba-oracle/6.12.121/out/Image
```

`--shared` runs a separate test and writes its serial records under
`target/xavier/shared/`. It accepts 3 through 128 MiB. The probe checks every
page across `fork`, verifies that the child's `mprotect` does not affect
its parent's alias, and wakes a futex shared by the two processes. The
parent verifies the final data after the child unmaps its alias, then
unmaps and remaps to check zeroing. The Keruba run also checks that
`sysinfo` charges one backing per shared page and restores the free count.
