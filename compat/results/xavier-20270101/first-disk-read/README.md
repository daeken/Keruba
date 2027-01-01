# First Xavier disk commands on 1 January 2027

This was the first storage boot that issued commands to disks. Keruba
powered up the C0 link at PCIe Gen 3 ×4, found the NVMe controller
on bus 1 and read its first namespace. All five sampled sectors
matched the same board running Linux. The primary GPT was valid.
Partition 1 contained an ext4 superblock describing 31,260,672
inodes and 4 KiB blocks. Keruba shut down the NVMe controller.

The eMMC attempt on this boot stopped during CMD1 with interrupt
status 0x18001. It is part of the original recording. The controller
registers were readable but there were no successful eMMC sectors
on this boot. Neither driver wrote user data.

| Linux and Keruba NVMe LBA | CRC32 |
| ---: | --- |
| 0 | `2e9eb2be` |
| 1 | `519e9eb9` |
| 2 | `aaaf3006` |
| 2,048 | `b2aa7578` |
| 1,000,215,215 | `49da26ca` |

Run `python3 -B compat/results/xavier-20270101/check.py --storage first-disk-read`
to verify the recording. The original Ubuntu installation is on eMMC.
CBoot loaded the Image from there. The first NVMe access from
Keruba was after the firmware handed control to the kernel.

[Serial transcript](first-attempt.txt) · [Original bytes](first-serial.bin) · [Hashes and byte offsets](record.json)

The selection time is UTC. The binary contains the entire Keruba console,
including its leading CRLF. The text copy uses LF. The private capture
also includes the preceding Ubuntu shutdown and both CBoot menus.
