# OpenGL ES and Vulkan under Sway on the Xavier

On January 2, 2027, boot 155 ran the same `da744b3f` image that
[stopped at the eMMC mount](../../../../kernel/xavier/README.md#alpine-on-a-guarded-emmc-extent)
on boot 154. This time Alpine started on all eight CPUs. Sway 1.10.1
used Mesa 26.1.6, Zink and NVK on the Xavier's integrated GV11B GPU.

![HDMI capture of the shell, glmark2 jellyfish and Vulkan cube](sway-duo-155.png)

## Two graphics applications finished

The [first attempt](../sway-first/README.md) had failed while closing
an imported buffer. In this run PRIME import and GEM close both worked.
The terminal accepted `uname -a` from a virtual keyboard. Sway's version,
outputs, inputs and tree queries all succeeded before and during the run.

* glmark2-es2-wayland 2023.01 reported 14 fps for the 70-second jellyfish
  scene with a requested surface of 928 × 504. It ran alone for part
  of the interval. The number describes the client, not the HDMI rate.
* vkcube selected the integrated NVK device, attached 190 buffers and
  exited partway through the capture. Both clients returned zero.
  The capture had 63 distinct images in 64 samples. The applications
  did not overlap for the whole recording.

## The next test stalled

We kept that Sway process running, then started CUDA Tide, glmark2
and vkcube together. Tide kept two 960 × 540 linear ABGR8888 DMA-BUF
planes registered with CUDA. Its viewport changed from 944 × 531 to
880 × 495 when Sway split the tile. The first 150 frames passed
the pixel checks.

Five requests to create DRM synchronization objects on Sway's render
file failed with `ENOSPC`. This kernel allowed 64 live objects per
open file. Two subsequent IPC requests timed out. Tide reported
173 commits, 172 callbacks and 171 buffer releases before stopping.
**All 64 HDMI samples of the four tiles were identical.** That is a
failed run even though the screen showed all three applications.

The timeouts stopped the demo wrappers. Sway required SIGKILL.
After cleanup the HDMI frame matched the boot image exactly.
Both input devices were destroyed. All seven secondary CPUs parked,
and the eMMC driver stopped cleanly. Ubuntu checked the guards,
all 16,386 mapped pages and the ext4 filesystem.

## Replay

The [public receipt](board-155.txt) includes the captured frame and
recording hashes. The first command checks the receipt, still and
source tree. The optional second command replays the private logs and
counts distinct HDMI samples in both original recordings.

```sh
p=compat/results/xavier-20270101/gpu/sway-duo
python3 -B "$p/check.py" --git .
python3 -B "$p/check.py" --git . --raw "$BOOT_155_ARCHIVE"
```

The original ZIP has SHA-256
`cc68e61ae208dc7cbe6881f0fc1539db1f6df1304413d797cbd0a3c8e5f18adf`.
The replay also accepts the unpacked directory.
