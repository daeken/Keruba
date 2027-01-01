# Alpine reads the Xavier's physical disks

On 1 January 2027 at 23:12:06 UTC we selected the [four-CPU build
at 35e88d9](https://github.com/daeken/Keruba/tree/35e88d9621dd37ca0b17b980b324ad8351c48f2d).
Alpine 3.25.1 started from RAM and read both drives through Keruba's
block device interface. All six musl thread tests passed before the
first shell prompt.

| Drive | Bytes on disk | GPT partitions | Bytes in partition 1 | Inodes in its ext4 filesystem |
| --- | ---: | ---: | ---: | ---: |
| eMMC user area | 31,272,730,624 | 42 | 30,064,771,072 | 1,835,008 |
| NVMe SSD | 512,110,190,592 | 1 | 512,108,789,760 | 31,260,672 |

The [same AArch64 binary](../../../xavier/storage-read.c) ran first
under Ubuntu on the board and then under Keruba. It checked both GPT
headers and arrays, read the first ext4 superblock through two paths,
compared sequential and positional reads across a sector boundary,
and verified the final short read and EOF on every device it opened.
The ext4 superblock CRCs changed across boots. The two views agreed
byte for byte within each boot. The geometry, GPT checksums, unaligned
reads and ends of the devices matched across boots.

BusyBox also hashed five regions. Ubuntu repeated those reads after
Keruba shut down. **All five SHA-256 digests matched.**

| Device | Starting offset | Length |
| --- | ---: | ---: |
| eMMC and NVMe, whole devices | 512 bytes | 33 sectors each |
| First partition of each | 80 MiB | 4 MiB each |
| NVMe partition 1 | 384 GiB | 4 MiB |

Keruba reported both disks and their partitions read-only with
`BLKROGET`. The shell's separate `test -w` sees root's file permissions
on a mode 0600 node and did not print the marker. The program opened
the devices for reading only. We did not mount either filesystem or
try writing to either disk in this boot.

[Console](first-attempt.txt) · [Original serial bytes](first-serial.bin)
· [Linux control](linux-control.txt) · [Linux hashes](linux-dd55.txt)
· [Image, initrd and recording hashes](record.json)

The readable copy removes terminal cursor requests and rejoins long
commands where the terminal wrapped them. The binary includes every
console byte from the opening CRLF through shutdown. The surrounding
firmware log remains private. To check the published files, run

```sh
python3 -B compat/results/xavier-20270101/check.py --storage alpine-drives
```

The [board build instructions](../../../../kernel/xavier/README.md#block-devices-in-alpine)
cover the image and the QEMU rehearsal.
