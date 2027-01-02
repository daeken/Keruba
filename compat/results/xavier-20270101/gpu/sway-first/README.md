# First Sway desktop on the Xavier

**Boot 153, January 2, 2027.** Sway 1.10.1 and wlroots 0.18.2 drove
the HDMI display directly through Keruba's DRM device. Mesa 26.1.6
reported Zink on NVK GV11B. The Elgato in the Xavier recorded the
terminal and `weston-simple-shm` tiled side by side at 1920 × 1080.
The pattern is a shared-memory client. The GPU composited the scene.

![Sway with an Alpine terminal and the shared-memory pattern](sway-pair-153.png)

## What worked and what failed

* Three opens of the primary DRM node each received handle 1 for
  different 8 KiB buffers. Writes stayed separate. Authenticating
  another client left display control with the original owner.
  DPMS Off produced a uniform black frame while keeping the HDMI
  link active. DPMS On restored the boot frame byte for byte.
* Sway's validation needed a running seat. The first session then
  lacked shared memory for the DMA-BUF format table and keymap.
  Mounting tmpfs at `/dev/shm` before starting the second session
  fixed both. The input devices were virtual. The terminal received
  all 18 key events for `uname -a` and Return through uinput,
  libinput and Wayland. Those keys produced the second
  `uname -a` in the screenshot.
* **glmark2 failed.** The compositor imported a PRIME buffer and
  Keruba returned `EINVAL` when it closed the handle on that same
  file. This file had no GPU address space. The demo exited zero
  despite a Wayland protocol error. The [launcher](../../../../xavier/wayland-demos/run.sh)
  now rejects that condition (`445187c6`), and `da230601` lets these
  clients close their imports. Neither fix was running in this capture.
* Both Sway processes exited successfully. After shutdown the HDMI
  capture matched the boot frame again.

## Recheck the record

From the repository root, run the following with a full history.
The public check verifies the [receipt](board-153.txt), published
image and Git trees. The optional second command replays the log
and frame checks against the original private recording.

```sh
p=compat/results/xavier-20270101/gpu/sway-first
python3 -B "$p/check.py" --git .
python3 -B "$p/check.py" --git . --raw "$BOOT_153_ARCHIVE"
```

The private ZIP has SHA-256
`fb8ae5bf6e66a261c80dc5bb6d9a2447cb17deffab91855d34ba36b20838573c`.
The raw check also accepts its unpacked directory. Serial logs, firmware
and the writable filesystem stay outside the repository.

To repeat the display management check on a prepared board, build
[the probe](../../../../xavier/kms-clients.c) with an AArch64 Linux
compiler and libdrm headers, then run it **before starting a compositor**.
It expects the Xavier boot framebuffer and blanks the display briefly.
The optional holds make it possible to sample both states over HDMI.

```sh
cc -O2 -std=c11 -Wall -Wextra -Werror -static -I/usr/include/libdrm \
    compat/xavier/kms-clients.c -o drm-clients
./drm-clients --hold
```
