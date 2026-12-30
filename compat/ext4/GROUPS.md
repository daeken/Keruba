# Multi-group ext4

Both modern profiles support up to four groups, 512 MiB total. Each
volume uses 4 KiB blocks and 256-byte inodes. A single 4 KiB descriptor
table describes all groups. With [flexible groups](https://docs.kernel.org/filesystems/ext4/blockgroup.html)
a group's bitmaps and inode table can live in another group. Keruba
accounts for their physical locations, including the backup superblocks,
descriptor copies and resize reservations in groups 1 and 3 when present.
It constructs lazy allocation maps from the metadata placements and
initializes their checksums and flags in the same writeback batch.

The VFS spreads new directories across groups and prefers each file's
parent group. Block allocation starts in the inode's group, skips occupied
regions and wraps around the disk. Inode allocation uses a copy of the
on-disk bitmap with pending deletions cleared and live numbers marked
occupied. This lets a replacement keep a number freed in the same batch.

RAM and disk together have 1,024 live inode slots and 1,536 names.
The kernel reserves less than 1 MiB of BSS for these tables, including
detached directory names and small inline attributes. The [16 MiB data
arena](CACHE.md) holds RAM files and currently resident disk data. The
[applet test](APPLETS.md) uses 402 symlinks in one directory.

## Create a fixture

The classic profile retains one group and the original 8–128 MiB range.
Both modern profiles accept whole MiB from 8 through 512. The formatter
takes 256, 512 or 4096 requested inodes. It may round the count for
per-group alignment. Check the superblock for the actual total.

```sh
python3 -B compat/ext4/fixture.py create --journal --boot --inodes 4096 \
  --size-mib 16 --blocks-per-group 1024 /tmp/four-groups.img
python3 -B compat/ext4/fixture.py check /tmp/four-groups.img
python3 -B scripts/linux_disk.py --root /tmp/four-groups.img
```

By default `fixture.create` lets mke2fs choose 32,768 blocks per group.
Use `blocks_per_group` or `--blocks-per-group` to request a multiple of
eight from 1,024 to 32,768. On a 16 MiB volume, group sizes of 2,048,
1,536 and 1,024 give two, three and four groups. The last group can be
short. The generator checks the resulting size and group geometry and
rejects adjusted block counts. It writes zero-filled regions as holes
where the host filesystem permits. The SHA-256 covers all logical bytes.

## Check allocation and reclamation

```sh
python3 -B compat/ext4/test_root.py --kernel target/linux/image,disk/Image \
  --journal --inodes 4096 --cpus 4 --cross-groups --out /tmp/keruba-four-groups
```

The four boots use the same raw root. Keruba creates three directories
and a hard-linked file containing five consecutive copies of BusyBox.
Linux compares every byte, moves one link between directories and writes
a second file. Keruba verifies both files and removes the tree. The
runner checks that the per-group free block, free inode and directory
counts all return to their initial values. A final read-only boot checks
space reporting and preserves the disk digest. Every boot must leave the
image clean under `e2fsck -fn`.

The default 16 MiB test uses 1,024 blocks per group. On the journaled
fixture the third group is fully occupied by the journal, and the
6,562,680-byte file spans the remaining groups. For the wide case use
`--size-mib 512` and a fresh output path. The runner requires the file
to be allocated in the fourth group, above block 98,303. Both modes
retain the group counters and flags for each boot as JSON.
