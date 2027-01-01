# First Xavier eMMC reads on 1 January 2027

Keruba read both drives on one physical boot. It took over the card
selected by CBoot, kept its 102 MHz clock and bus timing, and checked
EXT_CSD before reading the user area. Linux and Keruba agreed on
61,079,552 sectors. All four eMMC sector checksums matched Linux.
The GPT reader rejected the eMMC table on this first run.
The NVMe checks from [the preceding boot](../first-disk-read/README.md)
passed again. The board returned to CBoot after a PSCI reset.

| Linux and Keruba eMMC LBA | CRC32 |
| ---: | --- |
| 0 | `dfe7f585` |
| 1 | `81513737` |
| 2 | `82affcb8` |
| 61,079,551 | `0112072f` |

Run `python3 -B compat/results/xavier-20270101/check.py --storage emmc-handoff`
to check the public files. Add `--raw`, `--image` and `--elf` for a
comparison with the private archive.

[Serial transcript](first-attempt.txt) · [Original bytes](first-serial.bin) · [Hashes and byte offsets](record.json)

The selection time is UTC. The binary contains the entire Keruba console,
including its leading CRLF. The text copy uses LF. The private capture
also includes the preceding Ubuntu shutdown and both CBoot menus.
