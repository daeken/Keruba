# Xavier storage handoff on 1 January 2027

The first storage Image ran at EL2 on the same board as the
[Alpine tests](../memory/README.md). Keruba contacted the BPMP
firmware. SDMMC4 was enabled at 102 MHz. PCIe C0 had power, but
its 500 MHz clock was gated, so Keruba skipped its registers.
No card or NVMe commands were issued. Keruba reset the board and
Ubuntu booted from the original eMMC installation.

[Serial transcript](first-attempt.txt) · [Original bytes](first-serial.bin) · [Hashes and byte offsets](record.json)

The selection time is UTC. The binary contains the entire Keruba console,
including its leading CRLF. The text copy uses LF. The private capture
also includes the preceding Ubuntu shutdown and both CBoot menus.

Run `python3 -B compat/results/xavier-20270101/check.py --storage`
to check the published record. The optional `--raw`, `--image` and
`--elf` flags check the original files too.
