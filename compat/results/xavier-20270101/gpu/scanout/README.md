# Preparing a 1080p frame on Xavier

On the same Jetson AGX Xavier, Debian’s `kmscube` went from **33.09 to
37.26 fps** when Keruba started converting pixels as it copied them from
the application. Median CPU preparation fell by **18.2%**. Median GPU copy
time changed by only 2 microseconds.

## Combining the snapshot and color conversion

| Boot and kernel | Prepare (ms) | GPU copy (ms) | Five runs without capture (fps) | Median fps | With HDMI sampling |
| --- | ---: | ---: | --- | ---: | ---: |
| [169](board-169.txt) · `97b79a0f` two passes | 4.989 | 2.595 | 33.09, 32.66, 32.96, 33.44, 34.98 | 33.09 | 29.76 |
| [170](board-170.txt) · `4af617eb` one pass | 4.082 | 2.597 | 38.17, 37.26, 33.63, 38.12, 36.83 | 37.26 | 35.37 |

Both kernels use the same 128-page mapping window and NEON color table.
Boot 169 copied the pinned PRIME pages into an upload buffer, then
converted the pixels in place. Boot 170 combined the read and conversion
in a single pass after checking the first frame. The source stayed
read-only. Timing the whole preparation step makes the two paths comparable.
The narrower `snapshot_us` measurement on 169 excludes conversion, while
`snapshot_and_color_us` on 170 includes it.

Each timing column is the median of 33 samples from the five runs.
The kernel compared the first eligible conversion against the scalar
implementation and checked the first GPU copy. All 8,294,400 bytes
matched at each step. The HDMI checks below also passed on both boots.
On boot 169 a launcher error stopped the separate Weston check before
startup. We reran it with the correct executable after the timing runs.

The **12.6%** increase in median frame rate comes from two successive
boots on one board. We did not control temperature or clocks. Some
individual runs overlap. These measurements cover a direct KMS client
at 1920 × 1080. Sway and Weston have their own rendering costs.

## Earlier three-run comparison

The first series on January 2 used a separate baseline. Keep its frame
rates separate from the five-run comparison above.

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

All five successful boots ran the same Mesa 26.1.6, Zink, NVK GV11B,
GBM and client files, with 419 reported frames per run at 1920 × 1080.
Each stream closed with 421 copy operations and matching data and guards.
Each boot reproduced [the seven reference HDMI images](../kms/README.md),
returned 240 ordered flips in two paced trials, and recorded 64 distinct
HDMI frames of the cube. The [Weston desktop check](../../../../xavier/weston/DESKTOP.md)
passed separately and the final HDMI image exactly matched the boot screen.

The first series ran in order from boot 149 through boot 152. On 149 an older fixture demanding
exactly 60 Hz declined the 148,351 kHz mode. The current paced fixture
ran on all five kernels. Boot 151 timed out waiting for a CMD24 transfer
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
