# Journal recovery interoperability

This runner uses local disposable files and boots real guests against raw ext4
images. It never mounts the image on the host. It first invokes
`journal_specimen.py` to create a clean journal fixture, a Linux forced-poweroff
image containing committed redo, and a Linux-recovered reference. It copies
the forced image, boots that copy as a writable root under Keruba, checks the
Linux-created file, mode and hardlink identity, writes and syncs a new file,
and checks the shut-down image with the strict offline checker. Linux then
boots the same recovered image and verifies both the old and new content.

The runner also invokes the ignored host-side
`ext4::journal::tests::checkpoint_images` test with a clean source and a new,
empty output directory. It expects `before-commit.img`, `after-commit.img`,
and `mid-checkpoint.img`. Linux and Keruba each boot separate copies. The
before-commit image must not expose `/root/logged`. The other two must expose
exact bytes `c0 3b 39 98` followed by `keruba-commit\n`, including JBD2's
escaped-magic case. The originals are hashed before and after use, and every
resulting image must pass the strict read-only offline checker. Linux root
filesystems are synced and remounted read-only before guest poweroff.

A second set of three images comes from the
[publication test](../../kernel/linux/src/ext4/journal/tests/publication.rs).
The first sync persists an open unnamed file and a named file with its
old contents. The next sync publishes the new inode over the old one
and exchanges a directory with a file in another parent. The open old
inode takes the unnamed file's place on the orphan list.

The host reopens the initial state and every prefix of the second sync's
complete block writes. The two kernels each recover copies saved before
commit, after commit and after the first home write. The probes require
the prior contents and original names before the commit marker, or the
new contents and exchanged names after it. Both cases require the right
parent, link counts, no staging name, a cleared orphan list and exactly
one reclaimed inode and block. The reviewer checks which of the two
inode numbers survived using the original records, guest observations
and resulting bitmaps. This tests one journaled sync. Arbitrary sequences
of separate syscalls can span more than one transaction.

```sh
python3 -B compat/ext4/test_recovery.py --linux-only --inodes 4096 --cpus 4 \
  --out target/integration/recovery-linux
python3 -B compat/ext4/test_recovery.py --kernel target/linux/image,disk/Image \
  --inodes 4096 --cpus 4 --out target/integration/recovery-paired
```

`--linux-only` substitutes Linux for Keruba in the Linux-origin test and runs
the Linux side of both three-image sets. `--skip-host` runs only the
Linux-origin portion and reports that the host matrix was skipped. The output
must be a new local directory. It retains specimen images, independent recovered
copies, commands, serial and checker logs, and hashes. The runner requires the
pinned Docker image and BusyBox used by `fixture.py`, QEMU, an offline Rust
host toolchain with the repository's locked dependencies, and the pinned Linux
Image at `~/keruba-oracle/6.12.121/out/Image` (override with `--linux-image`).
`--timeout` bounds each guest boot and `--host-timeout` bounds host generation.
Use `--blocks-per-group 1024` for four block groups on the same 16 MiB
disk. Recovery sums all checksummed descriptors from the replay view
before checking the resulting allocation maps and writing the checkpoint.
The initial fixture is deterministic. Linux-written journal bytes can vary
with commit timestamps and scheduling.

The host tests also build logs with more than one outstanding transaction.
One crosses the physical end of the ring and the sequence counter rollover.
Another uses a revoke record to suppress an old update while preserving a
later committed write. An uncommitted revoke must have no effect.

## What the kernel implements

The [writer](../../kernel/linux/src/ext4/journal/commit.rs) uses a
synchronous internal [JBD2 log](https://docs.kernel.org/filesystems/ext4/journal.html).
Keruba maps the journal from the ext4 superblock backup of inode 8 and
checks it against the inode itself. It accepts the empty journal produced
by the pinned formatter and Linux's 64-bit, checksum-v3 journal records.
The internal journal must fit in the inode's four inline extents.

1. On writable mount, persist the ext4 `needs_recovery` flag. An idle
   journal may be empty even while the filesystem is mounted.
2. Stage a complete change set in RAM. Ordinarily every changed block
   goes into one transaction. If that would exceed the log, write blocks
   that were free at the start and retained regular-file data first.
   If the remaining records still exceed the log, return `ENOSPC`
   before submitting any writes. A smaller change set can be retried.
3. Flush the descriptors, escaped payloads and an empty commit slot.
   Publish the log start and flush. Write and flush the commit record.
4. Copy committed blocks to their home locations and flush. Only then
   advance the journal sequence and flush the empty journal header.
   A read-only remount or clean shutdown clears `needs_recovery` last.

The [reader](../../kernel/linux/src/ext4/journal/recovery.rs) scans at
most one circuit of the log, checks CRCs, honors revocations and ignores
an uncommitted suffix. It validates allocation and imports the resulting
namespace through a temporary overlay before writing any replayed block.
The final group descriptor supplies free counts because the Linux
superblock can lag the committed bitmaps. Recovery also handles a
[legacy orphan list](ORPHAN.md) of up to 32 unlinked regular files.
Linked inodes left by incomplete truncation, the orphan-file feature,
unsupported log formats and failed integrity checks can still require
offline recovery.

## Limits of the evidence

The host tests capture the actual sequence of 4 KiB block writes. They
check every prefix of a file creation and of a second interruption during
recovery. Separate cases exercise multiple descriptors, a write larger
than the log, and rejection before checkpoint on checksum or import
failure. The guest tests above exercise selected prefixes in both kernels.
These tests assume complete block writes and a device honoring flushes.
They do not establish behavior with torn sectors, failed hardware or
write caches that ignore barriers. Large in-place writes in ordered mode
can leave some file data updated before commit. Use disposable disks.
