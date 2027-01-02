# First live HDMI reads on Xavier

Run 77 booted the physical AGX Xavier on January 2, 2027 UTC. Keruba
kept C5 capture active after Alpine started and exposed the read-only
V4L2 character device `/dev/video0`. The kernel at `fc29650` was built
from tree `f2bdf10a6d3322e2dadc3ce93a943bc61f1c23c3`. The exact source
tar, kernel, ELF and client digests are in the [record](record.json).

The [acceptance client](../../../../xavier/hdmi-read.c) checked capability
and format ioctls, the nominal 60 Hz frame interval and the expected
`ENOTTY` from `VIDIOC_STREAMON`. It exercised blocking reads, nonblocking
`EAGAIN`, poll and select readiness, `readv`, zero and short reads,
`ESPIPE` for positioned I/O, and closing and reopening the device.

| Test | Result |
| --- | --- |
| First live read test | 12 full 1920 × 1080 I420 frames in 227 ms |
| One-minute test, started at 04:07:55 UTC | 3,600 full frames in 71.929 s, about 50.05 accepted frames per second |
| Plain `dd` read | One 3,110,400-byte I420 payload, matching the pixels of the first live Y4M |
| Shutdown | DMA disabled and card stopped. Keruba published 3,616 frames using all four slots and discarded 142 late candidates. |

Both client runs saved their last frame as a single-frame Y4M. The
first live file, the last file from the longer test and
`/dev/hdmi-boot.y4m` were byte-identical to the
[run 76 capture](../README.md) of the static CBoot splash. The first
live file's 3,110,472-byte length and SHA-256 matched at the guest and
the Studio receiver. File equality verifies the saved output. The
readiness checks and kernel counters record the live deliveries.

CBoot selected Keruba at 04:06:57.295 UTC. The PMIC supplied 04:07:13,
the RAM file's modification time was 04:07:15, and Alpine's first
printed UTC was 04:07:23. This run applied the boot-time timestamp fix
for the RAM file. Nine serial samples after the longer test put the
guest clock between −818.458 and −485.199 ms relative to the Studio,
including whole-second sampling and command latency.

Ubuntu resumed through its primary entry. Its checks matched the
kernel and initrd, all 16,386 pages of the backing file and the same
guard digest as run 76. The ext4 image passed all five `e2fsck -fn`
passes and the earlier payload persisted. The same kernel passed two
local QEMU ext4 boots before the physical run.

Run `python3 -B compat/results/xavier-20270101/hdmi/live/check_live.py`
from the repository root to check the public record and
[serial excerpts](transcript.txt). Use `--archive` with the unpacked
run 77 directory, or `--frame` with the original live Y4M. Full
captures and frame files remain private.
