# SDMMC4 first writes on Jetson AGX Xavier

Boots 158–162 used a 500 ms polling cutoff for CMD24 while DAT0 sampled high. Boots 158, 159 and 162 stopped on their first 512-byte write after 2,154 successful filesystem reads. The controller still reported an active write, one block remaining, and no interrupt. Boot 159 tried an idle CMD+DAT reset before the write. Boot 160 introduced first-write pad calibration. The same image completed boots 160 and 161 and timed out in 162.

Starting on boot 163, [kernel `97b79a0f`](../../../../kernel/xavier/emmc.rs) used a two-second software limit after filling the FIFO when the controller still reported an exclusive write or DAT0 busy. The first write was still pending at 500 ms in boots 163 and 164. Both eventually reported Transfer Complete and zero blocks remaining, and the writable Alpine root mounted. Boots 165–168 completed before the old polling cutoff. The matching state at 500 ms shows that this state can precede a valid completion. The earlier timed-out writes had already been stopped at the cutoff.

| Boot | Post-FIFO poll delay | Whole first write call |
| --- | ---: | ---: |
| 163 | 659.000 ms | 684.959 ms |
| 164 | 605.000 ms | 630.856 ms |
| 165 | 484.320 ms | 509.177 ms |
| 166 | 373.980 ms | 393.215 ms |
| 167 | 309.500 ms | 325.458 ms |
| 168 | 290.720 ms | 306.813 ms |

Poll delay is the sum of requested delays in the post-FIFO loop. The whole call uses elapsed time and also includes setup, command and status checks. The two-second polling budget applies to each CMD24. Success still requires Transfer Complete, idle data lines, and ready card status. An uncertain write revokes write access without replaying the command. These boots measure the first write and mount outcome on one board.

Ubuntu checked the test file's mapping and both guards and completed a filesystem check after each recorded attempt. All six warm boots used the same image. Their 64 MiB test filesystems matched the one saved after boot 160 byte for byte. These were short mount and readback runs with two filesystem writes each.

On boot 161's first return, Ubuntu's Linux 4.9 kernel reported an error in SquashFS and a watchdog panic. It restarted automatically. Ubuntu replayed its journal and the subsequent checks passed. All nine mounted Snap packages matched their local revision records. The cause of the panic is unknown.

## Replay

[The receipt](receipt.txt) records the observations for sealed archives, with `-` for an unrecorded sample. The 500 ms state field gives the controller state, interrupt status and remaining block count. The counters are Keruba's filesystem read, write and flush counts.

```sh
python3 -B check.py
python3 -B check.py --raw "158=$BOOT158_ZIP" "163=$BOOT163_ZIP"
python3 -B check.py --derive "167=$BOOT167_ZIP" "168=$BOOT168_ZIP"
```

The optional archive check verifies the source members against their internal checksum manifest and compares the derived row with the public receipt. The last command prints rows derived from two archives without changing the public receipt.
