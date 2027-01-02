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

## Larger file on boots 171 and 172

The next four warm boots all reached Alpine. [Boots 169 and 170](../gpu/scanout/README.md)
ran the display comparison. Boot 170 also needed longer than the old
cutoff. The last two boots used kernel `e32acf1c` with counters for
all completed writes, including command setup and card status checks.

| Boot | Poll after filling FIFO | Whole first write | Completed 512-byte sectors | Longest write after the first |
| --- | ---: | ---: | ---: | ---: |
| 169 | 302.620 ms | 318.219 ms | — | — |
| 170 | 666.000 ms | 693.228 ms | — | — |
| 171 | 36.940 ms | 39.012 ms | 16,656 | 68.859 ms |
| 172 | 72.140 ms | 75.989 ms | 176 | 0.661 ms |

On boot 171, [the guest script](../../../xavier/emmc-roundtrip.sh)
concatenated four copies of the original 2,097,289-byte
[transfer](../emmc-root/README.md). All three joins and the end of
the resulting file fall inside 4 KiB blocks. Alpine synced the file
and checked its length and SHA-256. [Sway and three GPU clients](../gpu/sway-showcase/README.md)
then ran on that boot. Ubuntu read the file from its independent copy
of the extent. The Mac extracted it from the checked ext4 image and
compared every byte with four copies of the source. The file contained
8,389,156 bytes with SHA-256
`43850995d0c607238842bb3542fe2245f2f0a1e22c32904b69546006afdcad28`.

Boot 172 checked it in Alpine, then checked again before deleting
the test file and removing its empty directory. Ubuntu verified
that the directory was gone. Both boots passed the mapping, guard
and filesystem checks. The sector counts include filesystem metadata.
Each was eight times the number of completed 4 KiB writes. Neither
boot recorded a sector call over 500 ms. These two runs give a
short sample of successful writes. They do not cover power loss or
establish an upper bound on device latency.

Run the script from tmpfs on a prepared, guarded Alpine root with
the original `/var/lib/emmc-test.bin` and marker present. Run
`sh emmc-roundtrip.sh write` once. After independent readback and a
reboot, run `sh emmc-roundtrip.sh read`, then `sh emmc-roundtrip.sh clean`.
The write step requires a new directory. The cleanup step checks both
digests and leaves the original transfer in place.

## Replay

[The receipt](receipt.txt) records the observations for sealed archives, with `-` for an unrecorded sample. The 500 ms state field gives the controller state, interrupt status and remaining block count. The counters are Keruba's filesystem read, write and flush counts.

```sh
python3 -B check.py
python3 -B check.py --raw "158=$BOOT158_ZIP" "163=$BOOT163_ZIP"
python3 -B check.py --raw "171=$BOOT171_ZIP" "172=$BOOT172_ZIP"
python3 -B check.py --derive "167=$BOOT167_ZIP" "168=$BOOT168_ZIP"
```

The optional archive check verifies the source members against their internal checksum manifest and compares the derived row with the public receipt. The last command prints rows derived from two archives without changing the public receipt.
