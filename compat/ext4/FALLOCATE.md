# Fallocate interoperability

Keruba implements the [Linux fallocate interface](https://man7.org/linux/man-pages/man2/fallocate.2.html)
on ext4. Mode zero can extend the file. `KEEP_SIZE` reserves space
without extending it. `PUNCH_HOLE | KEEP_SIZE` releases full blocks and
clears the selected bytes on the edges. `ZERO_RANGE` supports either
size policy. Other flag combinations are outside the supported profile.
A file with [unwritten extents](https://docs.kernel.org/filesystems/ext4/ifork.html)
uses the range path so its reservations stay in the extent map, even
past EOF. Reads return zeros until a page is initialized.

When the disk is full, splitting an unwritten extent to initialize one
page can require another extent-tree block. Keruba retries the conversion
by zeroing up to eight adjacent unwritten pages on each side within the
resulting file size. If even that layout needs a new block, the operation
can still return `ENOSPC`. This includes some fragmented `KEEP_SIZE`
reservations extending beyond the new end of file.

## Reproduce the workload

`test_fallocate.py` runs a freestanding AArch64 syscall probe on a disposable
16 MiB ext4 image. The four phases are Linux, Keruba, Linux, and read-only
Keruba. `--linux-only` uses Linux for all phases as a reference. Each phase
must print exactly one `fallocate-ok` marker and pass the strict offline
filesystem check. The final read-only boot must leave the image hash unchanged.

Linux first reserves four blocks beyond EOF with `FALLOC_FL_KEEP_SIZE` and
writes a separate patterned file. Keruba checks that the reservation persisted,
writes into part of it, and verifies allocation remains after an unrelated
write. It reserves another range with mode 0, reserves beyond the new EOF with
`KEEP_SIZE`, and checks logical sizes and sector counts. On the patterned file
it punches a range with two full blocks and partial neighbors, then applies
`ZERO_RANGE` both with and without `KEEP_SIZE`. Every byte of that file is
checked, including unchanged neighbors, zeroed ranges, gaps, and its new EOF.
Keruba also creates and truncates a separate reserved file, checking that
allocated sectors decrease. Linux verifies the results, performs another edit,
truncates the retained reservation and verifies reclamation. It reuses
the extent leaf for five separated reservations past EOF and edits the
data file. Read-only Keruba verifies the final contents and sizes.

Sector checks use bounds and minimum changes. Each `fallocate-fail-NNN` number identifies a guest
assertion. Each phase retains its CPIO, QEMU command, serial and stderr logs,
strict e2fsck report and SHA-256. `--out` must be a new local directory.

```sh
python3 -B compat/ext4/test_fallocate.py --linux-only --journal --inodes 4096 \
  --cpus 1 --out /tmp/fallocate-linux-new
python3 -B compat/ext4/test_fallocate.py --kernel target/linux/image,disk/Image \
  --journal --inodes 4096 --cpus 4 --out /tmp/fallocate-paired-new
```

The classic profile is the default. Use `--modern` or `--journal` for the
other formats. `--linux-image`, `--qemu`, `--clang`, and `--timeout` select local
tools and the per-boot timeout. The fixture uses pinned formatter and BusyBox
inputs. All disks are disposable guest images. Failed runs retain artifacts.
