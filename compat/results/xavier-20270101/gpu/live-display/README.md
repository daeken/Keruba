# Live HDMI over SSH on Xavier

On physical Jetson AGX Xavier boot 177, kernel `e32acf1c` and the
display capture tools at `e3db700c` sent the 1920 × 1080 BT.709 I420
HDMI loopback to a Mac over SSH. The sender compressed a stream of
Y4M frames with Zstandard. The [local serial console](../serial-desktop/README.md)
supplied keyboard input independently of the display connection.
The sender declared a nominal 8 Hz stream.

The first connection reached Dropbear's 120-second session limit
and ended partway through a compressed stream. The receiver recorded
496 complete frames and reported an incomplete-stream error. The
replay checks the SHA-256 of each complete `FRAME\n` marker and its
I420 payload against the original receiver log. It also requires the
decoder to reject the missing stream ending. The last partial frame
had 2,752,512 decoded bytes including its marker.

There were 233 distinct complete frames. First-to-last receipt time
was 118.381149 s, with a median gap of 153.155 ms and a longest gap
of 2.818293 s. Across all 495 adjacent sample pairs, the three
application regions moved together 18 times while the terminal region
stayed fixed. These transitions ended at frame indices 336 through
354. The checker uses the same four luma regions and motion thresholds
as [Boot 157](../sway-trio/README.md). Archived stills for frames 341
and 495 match the wire frame payloads exactly.

The separate Sway showcase had its own HDMI capture disabled. The
Vulkan cube attached 420 buffers, the OpenGL ES jellyfish reported
9 fps for its configured 60-second scene, and CUDA Tide completed
240 frames, commits, callbacks and buffer releases. All 120 repeated
Tide phases matched byte for byte. After the display connection ended,
the desktop still accepted **Ctrl+]** then **p** on the serial console
and saved a complete HDMI still. That session exited normally and
restored its tty settings. Sway logged six transaction timeouts and
one 73 ms libinput delay.

The final HDMI read matched the original boot frame. Keruba stopped
the capture and NVMe drivers cleanly. After returning to Ubuntu with
entry 1, the extent check matched all 31,746 mapped pages including
both guards, and the ext4 check completed.

[Selected receipt](receipt.txt)

```sh
p=compat/results/xavier-20270101/gpu/live-display
python3 "$p/check.py"
python3 "$p/check.py" --raw "$BOOT_177_ARCHIVE"
```

Raw replay uses Python 3.14 or newer for its standard-library
Zstandard decoder. Pass the capture directory or the sealed ZIP
with SHA-256
`e2ecf1cc38baa9a8dfb2119911ed367c8a5a1016681112cd4cb27136288a0758`.
