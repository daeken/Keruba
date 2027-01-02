# Debian graphics programs on Keruba

On January 2, 2027, [`f16be78`](https://github.com/daeken/Keruba/commit/f16be78)
booted Alpine 3.25.1 on a Jetson AGX Xavier with eight CPUs. Both programs
below are unmodified Debian Bookworm arm64 executables. Both pictures
came back through the HDMI cable and the onboard PCIe capture card.

![First captured OpenGL ES cube](first-cube.png)

[Watch 11 sampled frames](cube-samples.mp4) · [Original first capture](first-cube.y4m.gz)
· [First log](first.txt) · [Longer run](cube.txt) · [Raw capture hashes](frames.sha256)

## What drew the cube

`kmscube` used GBM, EGL 1.4 and OpenGL ES 3.1. **Mesa 22.3.6
softpipe ran the shaders on the CPU.** Keruba used a CPU color
conversion and the GV11B copy engine for the final display transfer.
The logs include a failed search for the optional Zink driver before
Mesa selected softpipe.

The first command requested 12 frames and reported 11 timed frames at
1.77 fps. The next requested 88 and reported 87 at 2.44 fps. A second
process captured 32 full frames in the longer run. The first 11 were
all different. The last 21 matched the original firmware picture after
the program closed the card. The video plays the first 11 samples in
order at two per second. The intervals between reads were uneven, so
the clip does not measure frame pacing.

A separate attempt with [llvmpipe](llvmpipe.txt) reached OpenGL ES 3.2
initialization and the process received SIGSEGV. It reported no rendered
frames. The same display query and HDMI capture still matched the
originals afterwards. This result does not establish the cause.

## What changed since the first run

The same `modetest` that [exited with status 139](../kms/README.md)
now reported an [HDMI-A connector and XR24 primary plane](modetest.txt),
set the fixed 1920×1080 mode and displayed these bars. The command
with `-v` reported [four batches of 60 flips](flips.txt) between
14.95 and 18.32 Hz. These events signal completed copies. The hardware
continues to scan out at the firmware's 60 Hz setting. One concurrent
V4L2 read took 4.61 seconds during that load.

![Debian modetest SMPTE bars](modetest-screen.png)

[Original SMPTE capture](modetest.y4m.gz) · [Driver and build instructions](../../../../../kernel/xavier/README.md#linux-display-interface)

## Reproduce on the same kit

The test used `--gpu --kms --capture --cpus 8`, source tree
`6a630a270d05ffbea991befc477819c2c95f1581` and kernel Image SHA-256
`f95c16ec75130920a1d49fa49f26072c2f3023b33429b2777436d9ec81265db8`.
On a matching userspace with Debian's `libdrm-tests` 2.4.114-1+b1,
`kmscube` 0.0.0~git20210103-1 and Mesa 22.3.6-1+deb12u2 installed,
run the following from a terminal. Press Enter to close each pattern.

```sh
modetest -M keruba -c -e -p -f
modetest -M keruba -s 3@1:1920x1080-60@XR24
modetest -M keruba -s 3@1:1920x1080-60@XR24 -v
GBM_ALWAYS_SOFTWARE=1 LIBGL_ALWAYS_SOFTWARE=1 GALLIUM_DRIVER=softpipe \
  MESA_SHADER_CACHE_DISABLE=true \
  kmscube -D /dev/dri/card0 -v 1920x1080-60 -f XR24 -c 88
```

On Alpine the Debian loader and dependencies lived in tmpfs. We
selected the packaged Mesa DRI directory with `LIBGL_DRIVERS_PATH`
and its EGL manifest with `__EGL_VENDOR_LIBRARY_FILENAMES`. The
`modetest` and `kmscube` executable SHA-256 hashes were respectively
`c6c56e6902d43d92c1c4f9451745307915788cb2df56e369c7c9e34f6840011c`
and `d97b9f43fc6e5d2a0060e19908de9d1dea3c1016a2133d22f3da2e9908b95131`.
The programs, firmware, and Mesa libraries are not bundled with Keruba.
