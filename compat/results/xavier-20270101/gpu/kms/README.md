# First Linux DRM screen on the Xavier

On January 2, 2027, [`5e8aeae`](https://github.com/daeken/Keruba/commit/5e8aeae)
booted Alpine 3.25.1 on all eight cores and exposed `/dev/dri/card0`.
An AArch64 [application](../../../../xavier/kms-demo.c) linked to Debian's
unmodified libdrm 2.4.114 drew the following chart into shared XRGB8888
memory. Keruba applied the measured color conversion and used the
GV11B CE2 engine to copy the result to the inherited CBoot display.
The board captured its own HDMI output through the Elgato and V4L2.

![First HDMI capture from a Linux DRM application](first-kms.png)

The [serial excerpts](serial.txt) preserve the kernel checks, raw frame
digests and application results. Source tree
`3b66f8c4013e9d754dbe0a2acad20f581feb6d0b` produced Image SHA-256
`cb493031055e15da7d7e7e57938725985f0b4f78355d74ae6909f3e50d3a0a9b`.

## What ran

* The first and last of 2,025 source pages lay above 4 GiB. After CE2 signaled
  `0x32a624d3` and released its power vote, all 8,294,400 destination
  bytes matched the prepared upload.
* The [first application run](demo.txt) opened the card twice. Each
  time it mapped two buffers, set the CRTC, waited for six
  `drmHandleEvent` callbacks, restored the boot framebuffer and closed.
  During the first pass a second process read seven distinct frames
  from `/dev/video0`. The lower marker moved one place per flip.
* The [lifetime test](../../../../xavier/kms-lifetime.c) exercised
  independent GEM, framebuffer and mapping lifetimes, duplicate and
  inherited descriptors, a short event read followed by a successful
  retry, and implicit restore on last close. It consumed event 13.
* The [fast run](fast.txt) received events 14–253. Within each pass
  the 119 intervals took 9.004012 and 8.605980 seconds, both about
  13–14 completed frames per second including userspace drawing.
  These events time synchronous blits. The physical link ran at
  60 Hz and there was no synchronization with vertical blanking.
* The captures before opening DRM, after the first demo, and after
  the fast run all had SHA-256
  `eff26bbde1ce9c26abf1721db8d5c1cc740e4316b111dd85065c333bc22f0e32`.
* The separate unmodified Debian `modetest` program showed a gap
  on this first boot. The initial `-D` search was interrupted.
  Both `-M keruba -c -e -p -f` and `-M keruba -c -e` reported missing
  property and plane ioctls, then the client exited with status 139.
  The shell survived and all seven secondary CPUs parked on exit.

## Recheck the cable output

[frames.y4m.gz](frames.y4m.gz) expands to **seven complete one-frame
Y4M files concatenated in order**, each 3,110,472 bytes. Each file has
the same 72-byte header as the saved boot capture, followed by one
3,110,400-byte read from V4L2. The checker recreates the rectangles
independently, calculates the quantized inverse transfer and applies
the [display model](../sunset/README.md). Chroma at odd edges is
consistent with averaging horizontal pairs on even rows on this kit.
The test covers every sample, including all the marker transitions.

```sh
rustc --edition 2024 -O check.rs -o /tmp/keruba-check-kms
gzip -dc frames.y4m.gz | /tmp/keruba-check-kms
```

All **21,772,800** samples fell within one code value of the prediction.
The PNG is an RGB preview of stage zero. The raw captures are the record.

## Run the applications

Build the [Xavier root kernel](../../../../../kernel/xavier/README.md#linux-display-interface)
with `--gpu --kms --capture` and the validated CBoot framebuffer handoff.
In the repository root on Debian Bookworm arm64 with GCC and
`libdrm-dev` installed, run

```sh
for name in kms-demo kms-lifetime; do
  gcc -std=c11 -O2 -Wall -Wextra -Werror -Wformat=2 -static \
      -I/usr/include/libdrm "compat/xavier/$name.c" -ldrm -lm -o "$name"
done
```

Copy the two files to an executable tmpfs in Alpine. Run
`./kms-demo`, `./kms-lifetime`, then `./kms-demo --fast` as root.
The demo draws pixels on the CPU. The GPU performs the copy. No 3D
context, shader compilation, EDID probing or timing change was tested.
