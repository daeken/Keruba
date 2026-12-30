# Large sparse-file interoperability

Keruba can read portions of a regular file directly from the volume when
it cannot fit in the [cache](CACHE.md). It handles positioned and
sequential I/O, append, seeks, private mappings and `sendfile`. Range
edits can grow a file to 512 MiB. The physical disk still limits the
number of initialized blocks. Explicit zero writes materialize blocks.
A hole consumes no data blocks. Rebuilding the extent map preserves untouched
[unwritten reservations](FALLOCATE.md) during ordinary writes.

The kernel publishes pending namespace and cached data changes first.
Each range edit then stages its changed blocks, new extent map and inode
using the same writeback and journal protocol as cached writes. A failed
staging attempt leaves the old bytes and allocation state available for
retry. A device failure during publication marks the mount failed.
An open regular file keeps its data after its last name disappears.
Keruba keeps both resident and uncached files on the
[legacy orphan list](HELD.md) at sync until final close. An open
descriptor can still reserve blocks or grow beyond the cache after unlink.
The list holds up to 32 entries. If it is full, attempting to remove
another such file returns `ENOSPC` and leaves the name in place.

## Reproduce the workload

`test_range.py` uses a disposable 16 MiB ext4 image and an initrd-based raw
AArch64 syscall probe. It boots Linux, Keruba, Linux, then Keruba with a
read-only drive. `--linux-only` runs the same phases on Linux for reference.
The probe transfers small windows around selected offsets in sparse files.

Linux creates a file a little larger than 64 MiB, with distinctive data near
its start and across a distant 4 KiB boundary. Keruba checks that data and
nonzero-offset `SEEK_DATA`/`SEEK_HOLE` results, overwrites across the boundary,
checks neighboring bytes, shrinks through the overwrite and regrows into a
hole, checks the zero-filled region, and appends data. It creates a hardlink
and a second file with data just beyond 32 MiB. Linux checks the resulting
bytes, sparse allocation and link identity, edits both files and syncs.
The read-only Keruba phase checks those edits. The guests map three pages
across the 64 MiB boundary and check that edits to a private mapping stay
private. Keruba also copies six bytes across that boundary with `sendfile`
and checks the source descriptor offset. A third file is opened, extended
beyond 32 MiB and unlinked. The guest rewrites it, closes one reference,
and checks the data through a duplicate before the final close. The probe checks exact logical
lengths, a sensible nonzero bounded `st_blocks` sector count, EOF and several
hole windows. It deliberately does not assert an exact physical block count.

Each phase retains a CPIO archive, QEMU command, serial and stderr logs, strict
offline e2fsck report and SHA-256. The `range-ok` marker must appear exactly
once in every guest, and the final read-only phase must preserve the disk hash.
Use a new output directory. Failed runs retain their artifacts.

```sh
python3 -B compat/ext4/test_range.py --linux-only --journal --inodes 4096 \
  --cpus 1 --out /tmp/range-linux-new
python3 -B compat/ext4/test_range.py --kernel target/linux/image,disk/Image \
  --journal --inodes 4096 --cpus 4 --out /tmp/range-paired-new
```

The default classic profile and `--modern` are also supported. `--linux-image`,
`--qemu`, `--clang` and `--timeout` select local tools and the per-boot time
limit. The harness builds the guest probe in the output directory and uses
the pinned formatter and BusyBox inputs. No host mount or physical disk is
used.
