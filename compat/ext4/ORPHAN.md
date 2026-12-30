# Legacy orphan recovery

The kernel can reclaim up to 32 unlinked regular files on the traditional
[ext4 orphan list](https://docs.kernel.org/filesystems/ext4/orphan.html).
It follows the superblock head through the deletion-time fields in the
committed view. It checks the allocation maps before removal and imports
the resulting namespace in memory before checkpointing. Reclamation and
clearing the orphan head share a single new metadata transaction. A
second interruption can repeat the cleanup or replay that transaction.

Read-only mounts leave recovery to a writer. Linked files in the middle
of truncation, orphaned directories, longer lists and the separate
orphan-file format are outside this implementation.

`test_orphan.py` creates a bootable journaled image and boots Linux with two
unlinked regular files kept open by a background BusyBox process. It checks
both inherited descriptors in procfs, syncs before and after unlink, then
forces poweroff. The resulting `forced.img` is preserved as a reusable input
for offline recovery tests. It is a crash image, so strict e2fsck is expected
to reject it before recovery.

The runner reads the primary superblock, group descriptors, inode bitmaps and
inode records directly. It requires `needs_recovery` and a real on-disk legacy
`s_last_orphan` chain containing both allocated, zero-link inodes whose inode
numbers Linux printed before unlink. It records the chain in
`forced.state.json`; `forced.chk`, `forced.e2fsck.txt` and
`forced.logdump.txt` preserve the offline diagnostics. If journal checkpoint
timing leaves the chain only in the journal, this strict raw-chain requirement
fails and retains the specimen and diagnostics for investigation.

Two independent copies are recovered by Linux and Keruba. Each must retain the
permanent file with exact contents, lack both deleted names, clear the orphan
head and recovery flag, free both inode bitmap bits, and pass strict offline
`fixture.check`. Free inode and block counters must agree between the two
recoveries. A final read-only Linux boot verifies the Keruba copy and must
leave its bytes unchanged. `--linux-only` runs both recovery copies with Linux
as a reference. The paired run additionally stops the real host recovery
code at each complete block-write boundary, remounts and compares the
recovered space counters against Linux. It checks that a read-only request
or a failed namespace import leaves the source unchanged. Each boot saves its QEMU command, serial output, stderr,
e2fsck output and SHA-256 under the phase names `forced`, `recovered-linux`,
`recovered-keruba`, and `readback`. Recovery states are saved as JSON.

```sh
python3 -B compat/ext4/test_orphan.py --linux-only --inodes 4096 \
  --out /tmp/orphan-linux-new
python3 -B compat/ext4/test_orphan.py --kernel target/linux/image,disk/Image \
  --inodes 4096 --cpus 4 --out /tmp/orphan-paired-new
```

`--out` must name a new directory. `--linux-image`, `--qemu`, `--cpus`,
`--inodes`, `--blocks-per-group` and `--timeout` select the same local tools
and fixture geometry as the other ext4 recovery runners. The fixture uses the
pinned formatter and BusyBox inputs. All guest disks are disposable local files, with no host mount or physical disk. Failed attempts retain their
output directory. Linux journal scheduling can make the forced image vary.
