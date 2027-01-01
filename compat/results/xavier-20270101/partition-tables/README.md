# Xavier reads both partition tables

The standalone Keruba Image read both GPTs on 1 January 2027.
The clock, resets and lane programming for PCIe C0 were done by
Keruba. The eMMC driver retained CBoot's timing. The same board
under Ubuntu supplied the independent sector and filesystem checks.

| Physical device | 512-byte sectors | GPT partitions | Partition 1 start | ext4 block size | ext4 inodes |
| --- | ---: | ---: | ---: | ---: | ---: |
| eMMC user area | 61,079,552 | 42 | 40 | 4,096 | 1,835,008 |
| NVMe namespace 1 | 1,000,215,216 | 1 | 2,048 | 4,096 | 31,260,672 |

The first three sectors, the last sector and the first partition's
first sector matched Linux on each device. The full table checksum
was verified independently of these samples. The ext4 superblocks
were checked by magic, block size and inode count. A mounted
filesystem can update its superblock between boots.

Both eMMC headers report the backup array's start as usable.
Keruba reserves the array through the final header. The last of
the 42 partitions ends one sector before the array, at 61,079,518.
The regression test also tries a partition that includes that
first metadata sector and requires rejection on both copies.

Run `python3 -B compat/results/xavier-20270101/check.py --storage partition-tables`.
This capture covers sector reads. It does not establish mounting
or writing either filesystem.

[Serial transcript](first-attempt.txt) · [Original bytes](first-serial.bin) · [Hashes and byte offsets](record.json)

The selection time is UTC. The binary contains the entire Keruba console,
including its leading CRLF. The text copy uses LF. The private capture
also includes the preceding Ubuntu shutdown and both CBoot menus.
