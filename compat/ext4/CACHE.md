# Disk cache interoperability

Keruba loads metadata for the whole namespace at mount time. A regular
file's size, mode, links and extent layout are available while its data
is absent from RAM. Opening a file for I/O normally loads its contents.
An `O_PATH` open and truncation to zero skip the read. A cold file can
also be truncated directly on disk.

The guest shares a 16 MiB arena between RAM files and resident disk files.
Logical size includes holes. Open files stay pinned. When a request needs
space, Keruba discards clean data for closed files and compacts the
surviving allocations. If reclaiming clean data would be insufficient,
it first writes back pending changes to make closed dirty files eligible.
The disk still has separate limits on free blocks, inode slots and extent
layout. Files that cannot fit beside the pinned data use [range
I/O](RANGE.md). Executables still require a resident copy.

## Reproduce the workload

`test_cache.py` creates a disposable 64 MiB journaled direct-root fixture and
runs four boots. Linux seeds the disk, Keruba exercises it, Linux verifies and
appends data, and Keruba verifies the result with a read-only drive. Each
of four files contains four copies of the AArch64 BusyBox or five copies
of the smaller x86-64 BusyBox. Together they exceed 20 MiB. Each file
stays within 6 MiB including subsequent appends.
The workload checks these bounds before making the fixture.

On its first boot, Keruba changes the mode and creates a hardlink to one cold
file and renames another before reading its contents. It executes an on-disk
shebang script and compares all four large files in forward and reverse
order against copies of the pinned `/bin/busybox`, byte for byte.
It then appends to one file, truncates another and creates four additional
large files with no explicit sync between them. This requires the kernel to
write back closed dirty files as the cache fills. Linux checks all
contents, names, mode, inode identity and link count, appends another byte,
and checks the new suffix. The read-only Keruba boot repeats the checks. The
whole-disk hash must be unchanged. The working set is deliberately larger
than 20 MiB to exercise loading and eviction.

Each boot records a QEMU command, serial and stderr logs, a strict offline
`e2fsck` report, and an image SHA-256. Linux remounts read-only before forced
poweroff. `--linux-only` uses Linux for all four boots as a reference.
`--out` must identify a new local directory. Only disposable guest images
are used. The host never mounts the disk.

```sh
python3 -B compat/ext4/test_cache.py --linux-only --inodes 4096 \
  --cpus 1 --out /tmp/cache-linux-new
python3 -B compat/ext4/test_cache.py --kernel target/linux/image,disk/Image \
  --inodes 4096 --cpus 4 --timeout 600 --out /tmp/cache-paired-new
```

The pinned formatter and BusyBox used by `fixture.py` are required. Override
`--linux-image`, `--qemu`, or `--timeout` as needed. Failed output directories
are retained for inspection.
