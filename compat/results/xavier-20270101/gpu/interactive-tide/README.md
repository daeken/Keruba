# Interactive CUDA on the physical Xavier

[Watch the control test](keruba-interactive-tide.mp4) ·
[Run Tide](../../../../xavier/cuda/tide/README.md#explore-tide-on-the-xavier)

On January 2, 2027, boot 182 put an interactive CUDA window on Sway.
We used the Mac viewer to start it, freeze the scene, rotate the
trefoil, change the zoom and restore the original view. The second
test used the same executable and PTX module for the original
two-pass animation.

![Tide in Keruba Display with the Xavier live over HDMI](tide-on-mac.png)

## Evidence from both ends

The native viewer ran offscreen on the Mac. The test harness activated
its **Explore Tide** button, delivered simulated mouse events to the
preview and sent keyboard, middle-button and scroll actions through its
callbacks. Input traveled over the carrier serial port. A Wayland
client on the Xavier handled the events. The station collected both
logs and their SHA-256 checksums over serial before rebooting.

| Step | CUDA client | HDMI capture |
| --- | --- | --- |
| Pause at phase 80 | Frame 82 at the starting pose | Frame 190 |
| Drag right and down | Frame 89 at 1.783 and 0.888 radians | Frame 218, amber pause bars |
| Release and scroll twice | Frame 92 at 120% zoom | Frame 237, mint pause bars |
| Right-click to reset | Frame 93 matched all 2,073,600 bytes of frame 82 | Frame 255 matched every byte of frame 190 |
| Turn left and zoom out with the keyboard, then press R | Frame 98 matched all the same bytes again | Outside the clip |

The [interactive log](tide-interactive.txt) shows two drags, two
wheel ticks, two pause toggles, two resets and four keyboard
adjustments. Escape closed the fullscreen client. All 183 submitted
buffers were released. The [reference log](tide-reference.txt)
shows another 240 releases, 120 distinct phases, byte-for-byte
agreement on the second pass and the previous stream hash
`4cdf3a10ab90e3d9`.

The CUDA kernel drew 960 × 540 RGBA images on the Xavier's integrated
Volta GPU and exposed two linear DMA-BUF planes to Sway. Sway scaled
the client to fill the 1920 × 1080 HDMI display. The board's HD60 Pro
captured the scanout. The Mac received 657 checked 960 × 540 frames
over 137.06 seconds, including 142 distinct images. The first
fullscreen motion sequence reached about two frames per second at
the Mac. The video holds each received image for its observed time,
rounded to a 24 Hz playback grid. It covers frames 168 through 254
and runs for 25.29 seconds. CUDA frames, capture frames and encoded
video frames have separate numbering.

## Repeat the checks

Run `python3 -B check.py` here to check the published logs and media.
The byte comparisons ran on the Xavier. The logs report their outcome.
With Python 3.14 or later, `python3 -B check.py /path/to/extracted-record`
also checks both logs against serial output, all received data against
the per-frame checksums, seven original Y4M stills and the reset on HDMI.
The app reached Live 94.66 seconds after Boot. Stop returned to Ubuntu
in 39.04 seconds. The tty, both NVMe guards and the ext4 check passed.

| Artifact | Revision or SHA-256 |
| --- | --- |
| Kernel | `e32acf1c` |
| Presenter and scene | `5d096c5d` |
| Viewer and relay | `deaa9b64` |
| ARM64 client | `3c2669c7f08c627b075dd058348ede4c23c51d783d8a7b6ca32c6b6a54253cfe` |
| PTX module | `c59b74e672d54ab40b5208df33a98e9a53bb230110a69d56c0efe75cd2e51572` |
| Private record | `99aa7d36e098c011c1563391201946840df6e518730832e70823e2aac14ffe21` |
