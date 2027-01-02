# HDMI timing follow-up on Xavier

The physical Xavier repeated the [live read test](../live/README.md)
and the [loopback chart](../loopback/README.md) on January 2, 2027 UTC.
Run 80 used commit `e485e87`. The [record](record.json) pins the exact
source tree, kernel, probes and capture inputs.

## Process and read timing

Runs 79 and 80 used the same timing binaries. The process probe paused
the guest resolver while it ran, resumed it afterward, and reported
means of six trials per case. Values below are milliseconds.

| Process measurement | Run 79 | Run 80 |
| --- | ---: | ---: |
| Fork and immediate child exit, parent return | 35.222 | 3.432 |
| Fork and immediate child exit, first child timestamp | 35.201 | 3.406 |
| Fork and immediate child exit, completion | 37.473 | 5.903 |
| Re-exec of the probe, child-side exec interval | 27.036 | 7.232 |
| Fork, re-exec of the probe and wait | 64.271 | 12.610 |
| Fork, BusyBox `true` and wait | 104.733 | 14.187 |
| Fork, BusyBox `readlink` and wait | 104.901 | 15.200 |

The separate latency probe ran five sequential seven-second trials with
the resolver active. The sleep mode requested 2 ms sleeps. Video and
full made blocking reads of 8 KiB and a whole I420 frame respectively.
Armed used repeated nonblocking 8 KiB reads. Busy repeatedly sampled
the monotonic clock. Each cell shows the maximum interval between loop
iterations and the count above 30 ms.

| Mode | Run 79 max / count | Run 80 max / count |
| --- | ---: | ---: |
| Sleep | 98.697 ms / 15 | 9.112 ms / 0 |
| Busy | 98.175 ms / 15 | 8.941 ms / 0 |
| Video | 417.974 ms / 11 | 35.120 ms / 9 |
| Full | 218.517 ms / 10 | 34.793 ms / 4 |
| Armed | 85.813 ms / 15 | 15.878 ms / 0 |

The blocking trials include waiting for a frame and scheduling the
client. Run 79 also ran six-second sleep controls. Its maximum was
2.884 ms with the resolver paused and 83.820 ms after it resumed.
These are measurements on one board. The process rows are means and the latency rows are observed maxima for these
workloads. A worst-case bound or a subsystem-level attribution would
require separate measurements.

## Picture, motion and retained output

Each clip sampled 64 frames with the same 8 Hz client and 4 Hz motion
chart as run 79. Replay checks the eight color and sixteen gray centers
and decodes the marker positions from the original Y4M. Every clip
covered all sixteen positions.

| Run and clip | Read interval min / median / max (ms) | Marker jumps |
| --- | ---: | ---: |
| 79 first | 15.774 / 117.899 / 451.849 | 2 |
| 79 second | 11.562 / 119.838 / 457.559 | 1 |
| 80 first | 113.090 / 123.413 / 135.885 | 1 |
| 80 second | 111.793 / 124.457 / 136.544 | 0 |
| 80 third | 111.029 / 121.606 / 139.811 | 0 |

The first clip on run 80 jumped from marker 12 to 14 in 113.090 ms,
within that clip's regular read cadence. The next two clips advanced
through all positions without jumps. The timestamps mark client read
completion. The sequence gives only the chart positions visible to the
client at its sampling cadence.

After the original still image returned, the same client read 3,600 full
frames in 60.855 s on run 80. Run 77 took 71.929 s, about 50.05 accepted
frames per second compared with 59.16 in run 80. The saved frame matched
the boot and restored frame SHA-256. This tests sustained delivery of a
still scene through the read interface. Shutdown recorded 5,042 published
frames across the run and zero candidates rejected as late. The driver's
poll and copy maxima were 8.635 and 7.472 ms, compared with 97.522 and
7.431 ms on run 79. Ubuntu's post-check verified
the unchanged eMMC guards and five clean ext4 check passes.

## Replay

Run `python3 -B compat/results/xavier-20270101/hdmi/timing/check_timing.py`
from the repository root to verify the [public transcript](transcript.txt)
and links to the previous records. Use `--before-archive` for the unpacked
run 79 directory and `--archive` for run 80. Replay recomputes both sets of
intervals and independently decodes the run 80 markers. The original
media and full captures remain private.
