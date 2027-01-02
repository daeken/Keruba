# First HDMI picture, motion and restore through C5

On January 2, 2027 UTC, the physical Jetson AGX Xavier displayed
Keruba's own test chart on its firmware-configured HDMI output and
captured it through the Elgato HD60 Pro in C5. CBoot selected run 78 at
04:19:09 UTC. Keruba refused the unexpected framebuffer handoff. Run 79
kept the same validation and kernel image.
Adding `${cbootargs}` to the seventh CBoot entry's `APPEND` preserved
the firmware's framebuffer argument, and the gate passed. Ubuntu
resumed through its primary entry after the refusal.

Both runs used the same Image and ELF, built from commit `96c5b98`
and tree `cd431a5f09ba3aa55e49fe2810eeb169b18109ae`. The run 79
kernel also passed two local QEMU boots with writable ext4.

## Round-trip picture and motion

At 04:21:53 UTC, Alpine reported the first 1920 × 1080 I420 still
from `/dev/video0`. The single-frame Y4M was 3,110,472 bytes.
Replay samples the centers of all eight color swatches and sixteen
grays in the still and in every clip frame. These are observed
Y′CbCr samples from the round trip through the firmware LUT and
capture card.

![First chart captured through the physical HDMI cable](first-pattern.png)

This PNG is a BT.709 limited-range decode of the first Y4M still.
The [clip client](../../../../xavier/hdmi-clip.c), built statically
with GCC 12.2.0, sampled two clips of 64 frames each at nominal 8 Hz.
The [chart](../../../../../kernel/linux/src/xavier/loopback/chart.rs)
advanced its highlight every 250 ms through sixteen positions.
Replay reads all sixteen cell centers per frame and checks for
one active cell. Both clips captured every position. The first had
two forward jumps over intermediate positions and the second had
one. The record lists the sample numbers and skipped steps.

## Automatic restoration

Keruba repainted the motion strip 479 times during the 120-second
test. At the deadline, it copied the original framebuffer back and
verified all restored words against the saved copy. The guest took
another frame from `/dev/video0` and at 04:24:07 UTC reported the
same SHA-256 as the original boot Y4M. The two files compared
byte for byte.

The [serial excerpts](transcript.txt) end at that first verified
restoration. The [record](record.json) pins the private serial slices,
kernel and client binaries, exact source tarballs and original Y4M
digests. Run
`python3 -B compat/results/xavier-20270101/hdmi/loopback/check_loopback.py`
from the repository root for the public check. Use `--archive` with
the run 79 directory to replay the still, both original clips and
restoration. Add `--refusal-archive` with the run 78 directory to
verify the first refusal and its Ubuntu checks.
