# Persistent storage on AArch64 and x86-64

Keruba can boot an unmodified static BusyBox from a writable ext4 root.
The AArch64 build also boots [Alpine with OpenRC](../compat/alpine/README.md).
The fixed disk build can mount one tmpfs over a directory on the disk.
The `dynamic-disk` build grows the table as mounts arrive. Each has its
own optional inode and byte quotas. Unmount returns the device minor and
slot for reuse. The next mount gets a new identity. A hosted test keeps
260 mounts live at once and checks that their limits remain independent.
The device format reserves 20 bits for the minor number.
The fixed Arm Ubuntu builds support up to 16 mounts backed by the tmpfs tables,
including the small sysfs and cgroup views used at boot.
It can also boot from RAM and mount ext4 as a separate data disk. Files
on that disk survive shutdown. Use one trusted, disposable raw image
with no partition table. The host never needs to mount it.

Both architectures share the VFS, ext4, journal and VirtIO block queue.
The AArch64 examples use MMIO. Add `--x86_64` to the shell, disk, SSH
and installer launchers for the [q35 PCI profile](x86-linux.md). For
durable storage, boot through the disk launcher or the SSH disk option.

The `--large-root` and `--server-root` profiles support shared and
private mounts in one namespace. A shared mount has its own peer group,
which appears as `shared:N` in `/proc/self/mountinfo`. Both `mount` and
`mount_setattr` can change propagation recursively. There are no bind
replicas or separate mount namespaces to propagate changes between.
With `--dynamic-disk`, the peer group table grows before a recursive
change is applied. Proc can cover a subdirectory of an ordinary tmpfs.
Handles opened before mounting still refer to the underlying directory.
An active nested mount keeps its parent filesystem busy.

On both Server builds, VirtIO can read or write up to 64 KiB per request.
Sequential reads skip holes and split around cache hits. Shared-file sync
and [staged regular file replacement](../kernel/linux/src/ext4/install_data.rs)
compare up to 16 consecutive disk pages per read. A group stops at a
logical or physical gap. Earlier staged changes remain visible, and the
comparison still decides separately which blocks need a write. Direct
updates and metadata comparisons keep the single-block path.
[Tests](../kernel/linux/src/ext4/install_data/tests.rs) compare write
order, data, partially filled last blocks and read failures at both ends
of a group with the single-block implementation.

[Journal publication](../kernel/linux/src/ext4/journal/commit.rs)
groups writes only when both the source blocks and the destination
blocks are consecutive. It ends a run at an escaped record, a descriptor
or a change of publication phase. A failed transfer invalidates the
read cache. The order of data, markers and flushes stays the same.

## Choose a boot path

| Goal | Command or guide | What lives in RAM |
| --- | --- | --- |
| Try the filesystem | [Create and boot a disk](running.md#save-files-on-an-ext4-disk) with `scripts/linux_disk.py --root --create` | Volatile devices, proc and cached contents |
| Populate a blank disk from Keruba | [Run the installer](../compat/ext4/INSTALL.md), then boot `root.img` | The installer starts in RAM. The next boot has no initrd. |
| Keep a data volume separate | Omit `--root` and run `mount -n -t ext4 /dev/vda /mnt` | BusyBox, init and the rest of the RAM root |
| Share files with a local SSH session | [Use the SSH disk option](../compat/dropbear/README.md#shared-ext4-data-disk) | The network archive, Dropbear and temporary login material |

Use `sync` before leaving the serial shell. When the disk is a data
volume, close files, leave the mounted directory and run `umount /mnt`.
For a disk root, `exit` lets Keruba finish the filesystem and stop the
block device. Never attach the same image to two writers. Use a copy
when comparing independent boots. A read-only drive cannot replay a
dirty journal.

The AArch64 `--large-root` profile caches up to 512 recently read
4 KiB disk blocks (2 MiB) in kernel memory. The cache has one owner.
A hit still checks the device state. Writes go through to the disk,
including journal and checkpoint writes. A failed write drops the old
copy and a failed flush or device shutdown drops the entire cache.

## Formats and limits

The [fixture tool](../compat/ext4/README.md) formats 4 KiB blocks with
256-byte inodes. The [format decoder](../kernel/linux/src/ext4/format.rs)
checks feature combinations, descriptor size and checksum options. A
volume formatted by a different tool can carry unsupported features.

| Fixture option | Geometry | Metadata | Shutdown |
| --- | --- | --- | --- |
| Default | One group, 8–128 MiB | Extents and linear directories | Requires a clean disk |
| `--modern` | Up to four groups, 8–512 MiB | Metadata checksums, 64-byte descriptors, flexible groups | Requires a clean disk |
| `--journal` | Same limits as modern | Modern features and an internal JBD2 journal | A writable mount can replay supported transactions |

- The optional `dynamic-disk` build sizes its group tables from the
  superblock. The volume determines its inode supply. The reader
  supports 4 KiB blocks, up to 32,768 blocks and 32,768 inodes per
  group, and 32-bit block and inode counts. That format bounds the
  disk below 16 TiB. The contiguous descriptor table and its copies
  must fit in their groups. Mounting also needs RAM for the block and
  inode bitmaps, group records and directory traversal. Keruba needs
  enough free memory for all live names and inode records. It allocates
  reverse lookups in pages and reserves deletion records for persisted
  inodes. A disk with few files and many empty groups no longer needs a
  VFS slot for each unused disk inode. Only modified allocation maps
  need journal space on writeback. The [group geometry proof](../verification/ext4-groups/README.md)
  covers the slot calculations. The [guest test](../compat/ext4/README.md#high-inode-numbers-on-real-ext4-media)
  covers changes to a real disk.
- Each block group can contain up to 32,768 inode slots. The fixed disk build
  shares 1,024 active inodes and 1,536 directory entries between RAM and
  the imported tree. The Ubuntu `--large-root` profile provides 8,192
  slots in each table. The AArch64 `--server-root` build gives each
  table 60,000 slots and supports up to 16 groups (2 GiB with 32,768
  blocks per group). Both Ubuntu profiles cap the disk at 131,072
  inode numbers. Synthetic proc entries have their own slots. Disk
  capacity and the number of names Keruba can load are independent.
- On fixed builds the 16 MiB [file cache](../compat/ext4/CACHE.md) includes RAM files.
  Keruba loads regular data on demand. Sparse [range I/O](../compat/ext4/RANGE.md)
  supports edits through a logical file size of 512 MiB on the standard
  profile and 2 GiB on the Server profile. Executables
  must fit in the arena. The extent map supports four inline extents or
  one level of leaves.
- Both modern profiles read [indexed directories](../compat/ext4/INDEXED.md)
  with one root pointing to leaves. Editing names rewrites that directory
  in linear form. Small [`user.*` attributes](../compat/ext4/XATTR.md)
  fit in the inode. Server builds preserve inline access ACLs on files
  and directories, default ACLs on directories and file capabilities.
  They do not enforce ACLs or grant privileges. External attribute blocks,
  deeper indexes and orphan files remain unsupported.
- Directory entries on disk represent regular files, directories and
  symlinks. The root needs a `/dev` directory. Keruba adds
  [volatile endpoints](../kernel/linux/src/vfs/disk/devices.rs) such as
  `/dev/console` in RAM. The combined network and disk build adds
  `/dev/random` and `/dev/urandom` backed by VirtIO RNG, `/dev/ptmx` and
  a volatile `/dev/pts` directory if absent. The Alpine image starts with
  an empty `/dev` so opening and closing a PTY writes no special files
  to disk. The guest shell has no raw block access. The [XFS decoder](xfs-geometry.md) is a separate
  offline tool.

## From a syscall to the device

1. CPU 0 serializes [filesystem operations](../kernel/linux/src/sysfs.rs)
   across the [SMP profile](smp.md). Each open description holds a
   reference to the inode. Its selected name has a separate identity
   so renaming one hard link affects only users of that name.
2. The [VFS](../kernel/linux/src/vfs/disk.rs) imports the directory
   tree and tracks dirty data, attributes, pending deletions and
   reservations. A [placement preview](../kernel/linux/src/vfs/disk/capacity.rs)
   accounts for pending allocations. On a full disk a write can return
   a short count. See the [capacity](../compat/ext4/CAPACITY.md) and
   [preallocation](../compat/ext4/FALLOCATE.md) cases.
3. A [writeback](../kernel/linux/src/vfs/disk/writeback.rs) stages
   updates in a private batch of up to 5,120 blocks. The
   [directory encoder](../kernel/linux/src/vfs/disk/dir.rs) emits one
   4 KiB block at a time. It keeps the next name for the following block
   when the current one fills. The [writer](../kernel/linux/src/ext4/install_data.rs)
   checks the order and count against the measured directory size before
   the batch can be published. Preparation errors discard the batch.
   Syncing a disk file publishes pending changes
   for the volume. A media failure during publication leaves the mount
   failed and the disk dirty.
4. [VirtIO block](../kernel/linux/src/virtio_block.rs) uses a modern
   MMIO device on Arm and a PCI device on x86-64. Both use a split
   queue, one request in flight and a private bounce buffer. The driver
   checks 512-byte sector bounds and transfers at most 64 KiB per
   request on Server and 4 KiB elsewhere. User pages and writeback
   batches stay out of the DMA buffer.

   Reads and writes have a two-second deadline. Flushes can take up to
   30 seconds because the first barrier can include a newly copied
   multi-gigabyte disk on the host. A timeout still stops the device
   for the rest of the boot. After stopping submissions the kernel
   reports the first request that exceeded its deadline, even when the
   mount failed before PID 1 could run. The serial line gives the
   operation, starting 512-byte sector, byte count, observed wait and
   allowed wait in nanoseconds. It carries no file content or guest
   pointers. A flush has sector and byte count zero. The times cover
   the wait after notification, including time the guest spends off
   CPU if its clock keeps advancing. They cannot identify why the
   device missed its deadline. A timed-out disk cannot report a clean
   shutdown. See the [paired delay tests](../compat/diagnostics/block_wait.md)
   on both architectures.

## Visibility and recovery

[Unnamed files and exchange](../compat/ext4/PUBLISH.md) let a program
prepare data before giving it a name or switch two existing names with
one syscall. Open zero-link regular files keep their storage until the
last close. Up to 32 can be present on the legacy orphan list. This
includes unnamed files that have never had a directory entry.

A [journaled sync](../compat/ext4/RECOVERY.md) normally logs every
changed block. If the transaction is too large, Keruba writes newly
allocated blocks and retained file data before committing the remaining
metadata. An interrupted in-place overwrite can therefore leave some
new data visible before commit. Separate syscalls can span multiple
transactions. A tested atomic namespace change does not make a whole
application update crash-atomic.

The [journal code](../kernel/linux/src/ext4/journal/commit.rs) flushes
records before activating the log, then flushes the commit marker before
writing journaled home blocks. It flushes the home blocks before retiring
the log. Recovery can replay committed updates and reclaim supported
[legacy orphans](../compat/ext4/ORPHAN.md). It assumes complete 4 KiB
writes and successful flushes that persist earlier writes. Torn sectors,
device faults outside that contract and interrupted truncation of a still
linked orphan remain outside the recovery guarantee.

## Check a change

Run the [disk suite](../compat/ext4/CHECK.md) with a fresh output
directory. Review the result with `compat/review-disk-check.py` from
the tested checkout. The comparison includes both kernel orders,
read-only hash checks, strict offline filesystem checks and intentional
interruptions followed by recovery. Tests use local files and the pinned
offline tools.

The [proof guide](verification.md) lists source-linked claims including
sector bounds, record packing, block groups, free-block search, file
ranges, extent lengths and journal decisions. `PO-M4-EXT4` and
`PO-M4-DMA` in the [inventory](../verification/inventory.json) remain
open. The [publication proof](../verification/journal-order/README.md)
covers an abstract recovery decision for any journaled home block during
a single transaction. Connecting the disk parser and device to those
assumptions remains open.

## Shared file mappings

The `dynamic-disk` profile indexes shared file pages by inode and offset,
and separately by physical frame. Each distinct page comes from the same
allocator as process memory. This removes the fixed aggregate shared pool.
Mapping prepares the new pages and page tables before replacing old aliases.
The last alias is released after writeback. A writable mapping can
span more than 4,096 pages of one inode. When the mapping includes
holes, Keruba prepares the new allocation before replacing the old
mapping. It zeroes and flushes newly exposed data before publishing
its metadata. Sync splits a large mapping into batches so each leaves
room for metadata. This allows updates larger than a single staging
buffer. The batches do not form a single atomic data update. The
[handoff probe](../compat/ubuntu/README.md#hand-off-a-file-with-shared-ext4-mappings)
checks coherence across ordinary reads, writes, shared mappings, fork,
close and unlink, then runs the other kernel on the resulting disk.

On both architectures, the fixed Ubuntu builds support `MAP_SHARED` on
regular files on ext4 and tmpfs and on unnamed RAM files created with
`memfd_create`. Ubuntu's journal daemon maps a file
header and keeps using it while `fallocate` extends the file. The
[shared page pool](linux-initramfs.md) has 16 MiB. On Server it grows
to 46 MiB if the boot inputs leave the optional area free. This lets a
single process map a 31.6 MiB library while journald has its journal
mapped. Each file can reserve 16 MiB of distinct pages for writing.
This includes aliases through writable descriptors that could gain
write access later. Two aliases of the same page share a reservation.
The kernel writes one inode at a time, so a rotating journal can map
its next file before closing the old one. All file and anonymous
shared pages together have to fit in the shared pool. The [admission proof](../verification/shared-budget/README.md)
checks both limits given the counts from the page scan. The separate
file data arena has 16 MiB on `--large-root` and 44 MiB on `--server-root`.
Files can be larger than either pool.

When admitting a mapping, Keruba makes one pass over the page table
in the shared pool to find existing aliases. It reserves empty slots
for missing pages, then fills them from the resident file or in batches
through the disk staging buffer. If a later read fails, only the new
frames are scrubbed. The old mapping stays in place until all reads and
inode pins succeed, including for `MAP_FIXED`. Dirty aliases retain
their current bytes. Pages that have never been user-writable can
skip disk writeback. A page that has allowed stores keeps that status
until its final release, even if a later `mprotect` removes write access.

While a file is mapped, ext4 uses [range I/O](../kernel/linux/src/vfs/disk/range/shared.rs).
Reads, `sendfile` and private snapshots see the current mapped bytes.
A successful file write updates just the bytes written and any newly
exposed gap. A mapping through a writable descriptor can make holes
or unwritten blocks in the mapped range occupy initialized blocks at
map time. This reserves space before a process can store through the
mapping. It can affect `st_blocks` and `SEEK_DATA` even before a store.

Dirty bytes below EOF are [written back](../kernel/linux/src/ext4/range/shared.rs)
on `msync`, file and filesystem syncs and the final unmap. Both modes
of `msync` are synchronous. The kernel keeps unlinked files alive while
mappings remain. Shrink, hole punching, zero-range and a read-only
remount return `EBUSY` while the relevant files are mapped. Executing
a mapped ext4 file through the whole-file loader returns `ETXTBSY`.

### Shared memfd mappings

A shared [memfd](../kernel/linux/src/vfs/memfd.rs) uses the resident
file cache. Two mappings of the same byte see each other's stores and
share a futex key, even at different virtual addresses. File reads
observe mapped stores and file writes update the mapped bytes. The
cache retains the inode through close, fork and the last unmap.
The same limits on shrinking a mapped file and mapping past the final
page apply. These mappings cannot execute.

A [write seal](../kernel/linux/src/memfd.rs) requires all shared mappings
with write rights to be gone. This includes inherited mappings and
mappings whose current protection is read-only but can be raised.
`F_SEAL_FUTURE_WRITE` lets existing mappings keep their rights while
blocking file writes and new writable shared mappings. A shared reader
created after that seal cannot add write access with `mprotect`.
The memory service counts live write rights separately from the space
reserved for writeback.

### Anonymous shared mappings

With `--large-root` or `--server-root`, `MAP_SHARED | MAP_ANONYMOUS`
allocates zeroed pages in the same pool. Independent calls start with
distinct pages. A fork gives the child access to the same bytes. Each
process can change its own permissions or unmap its pages independently.
These mappings cannot execute code. They pin no inode and reserve no
disk writeback space. The last unmap scrubs and releases a page, even
if writeback of an unrelated file is waiting for a retry.

A fixed replacement needs enough free slots for the new mapping before
the old one is removed. When capacity runs out, the old mapping stays
intact. [Host tests](../kernel/linux/src/shared_tests.rs) exercise this
case, independent permissions, reuse and coexistence with file mappings.

### Disk handoff

[The handoff test](../compat/ubuntu/shared_disk.py) writes an ext4 file,
unmounts, powers off and boots the other kernel to check all 12,325
bytes. The writer also creates 513 names of 255 bytes each for that
file in a separate directory. After the handoff, opening every name must
return the original inode, 514 links and the original size.

[Both orders passed](../compat/results/ext4-shared-2ed9379/README.md)
on AArch64 TCG and x86-64 KVM with one and four CPUs. All 16 disk
copies in the expanded test passed `e2fsck -fn`. Earlier runs hit
the stack guard during directory writeback, before the hard links
were added to the test.

```sh
python3 -B compat/ubuntu/shared_disk.py target/ubuntu-shared-disk
```
