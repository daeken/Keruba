# Preparing a 1080p frame on Xavier

The median frame rate of Debian’s `kmscube` went from **28.38 to 30.82 fps**
on this board. The CPU spent about 60% less time preparing a typical
frame for the GPU to copy. This measures a direct KMS application on
January 2, 2027. There was no compositor in the timed runs.

| Kernel on the same Xavier | Snapshot (ms) | Prepare (ms) | GPU submission through completion (ms) | Cube fps, three runs | Median fps | With HDMI sampling |
| --- | ---: | ---: | ---: | --- | ---: | ---: |
| [152](board-152.txt) · `ec20b2fd` original | 6.69 | 12.56 | 2.59 | 28.12, 28.38, 29.00 | 28.38 | 27.04 |
| [149](board-149.txt) · `a9e1ef4a` batched mappings | 1.37 | 7.27 | 2.60 | 27.51, 28.32, 27.66 | 27.66 | 26.27 |
| [150](board-150.txt) · `e4a47a74` batches and NEON | 1.40 | 5.03 | 2.60 | 30.07, 30.82, 30.89 | 30.82 | 28.70 |

**Prepare includes the snapshot** and color conversion. Each time column
is the median of 20 samples across the three runs without capture. The
kernel samples every 64 jobs and every 64 flips. Modesets also issue jobs,
so the two counters can refer to different frames. We keep them separate
and include the outliers. The first run on each boot recorded 64 HDMI
samples at a nominal 8 Hz and is in the last column only.

The batched path reduced snapshot time but its three application rates
overlap the original. The combined change improved median throughput by
8.6% here. Rendering, scheduling and waiting for a refresh also affect the
frame rate. Three samples per build on a single board cannot establish a
general speedup. We did not randomize the order or fix the board’s clocks.

## What changed

The board uses a fixed 1920×1080 mode. Every update snapshots 2,025 4 KiB source pages. The imported PRIME buffer owns one pinned frame for each entry. Keruba temporarily maps them in groups of up to 128 read-only EL1 aliases on the boot CPU. The driver clears every descriptor and completes a local invalidation for each virtual address before the next group. Neither the storage register mappings nor the workers' page tables change. The CPU still converts colors and the copy engine still writes into the firmware framebuffer.

When the red, green and blue channels share a transfer curve, AArch64
NEON can look up all three in the same 256-byte table. The driver
converts the first eligible frame both ways and compares all 8,294,400
bytes. Boot 150 reported zero differing pages. A mismatch selects the
scalar path, which also handles independent channel curves.
[Color verification](../../../../../verification/xavier-color/README.md)
covers the arithmetic and table model. The native code has separate
execution tests. The GPU still copies into a single firmware framebuffer,
and a visible update can tear.

## What was held constant

All three successful boots ran the same Mesa 26.1.6, Zink, NVK GV11B,
GBM and client files, with 419 reported frames per run at 1920 × 1080.
Each stream closed with 421 copy operations and matching data and guards.
Each boot reproduced [the seven reference HDMI images](../kms/README.md),
returned 240 ordered flips in two paced trials, and recorded 64 distinct
HDMI frames of the cube. The [Weston desktop check](../../../../xavier/weston/DESKTOP.md)
passed separately and the final HDMI image exactly matched the boot screen.

The boot order was 149, 150, 151, 152. On 149 an older fixture demanding
exactly 60 Hz declined the 148,351 kHz mode. The current paced fixture
ran on all three kernels. Boot 151 timed out waiting for a CMD24 transfer
on the eMMC root before userspace. Ubuntu verified the file mapping,
both guards and the filesystem. Boot 152 used the same binary as 151,
taken from the [Boot 148](../desktop-threads/README.md) archive. No timing
was collected for 151. The [earlier cube demonstration](../kmscube/README.md)
predates the [flip timing correction](../wayland-refresh/README.md).

## Replay

Run from the repository root with a full history.

```sh
python3 -B compat/results/xavier-20270101/gpu/scanout/check.py --git .
```

Without Git, omit `--git .` to check the public records and recompute
the summaries. For a local hardware archive or its extracted directory,
add `--raw PATH` once per boot. This also checks the source tree,
guest program digests, serial samples, client logs, flip ordering,
raw video frames and stills. The private boot archives contain firmware
and machine-specific logs and stay off GitHub.
