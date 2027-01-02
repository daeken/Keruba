# Hardware vblank waits on Xavier

Alpine applications can ask the display when it last refreshed, wait
for a particular refresh or receive a timestamped event through libdrm.
Keruba reads the running NVDisplay head on the Jetson AGX Xavier.
CBoot still owns the mode. No display register write is needed.

## What ran on January 2, 2027

| Test | First run [12f2f06](board-92.txt) | After the idle fix [9ddd5c5](board-93.txt) |
| --- | --- | --- |
| Debian `modetest` | 1920×1080, 59.94 Hz | 1920×1080, 59.94 Hz |
| Seven readings from Debian `vbltest` | 59.88–59.98 Hz | 59.87–60.29 Hz |
| Relative waits on the first open | 30 frames in 30 waits | 30 frames in 30 waits |
| Inactive interval | 45 counts in 44.578082 s, **failed** | [2,998 counts in 50.016874 s](idle.txt), passed |
| First framebuffer readback | All 8,294,400 bytes matched | All 8,294,400 bytes matched |

On the first run two events were 44.578082 seconds apart.
The driver could no longer determine the number of missed edges
within its clock tolerance. It credited one edge on recalibration and
lost most of the interval. The next kernel samples once a second in
the dispatcher, even when nobody owns the card. It counts hardware
edges in short intervals and renews the monotonic timestamp separately.
After 50 seconds with the device closed, the measured and expected
counts agreed. A stalled head or dispatcher can still break continuity.

The [vblank test](../../../../../compat/xavier/kms-vblank.c) covers
relative and absolute waits, a missed target, a sleep, invalid flags,
CRTC selection, monotonic timestamps and a cookie passed through
`poll` and `drmHandleEvent`. The [paced client](paced.txt) paired 240
refresh waits with 240 page flip completions on the same descriptor.
Each edge preceded the matching completion. The events have different
meanings. A vblank records a refresh. A page flip reports the end of
a GPU copy into the live buffer. The screen can still tear.

## Recheck

Run `python3 -B check.py` in this directory. The checker retains the
original failed interval, verifies the fixed count and checks every
recorded edge against its matching copy. Build `kms-vblank` and
`kms-demo` using the [same compiler flags as before](../kms/README.md#run-the-applications).
Boot a physical `--gpu --kms --capture` image with the supported
firmware display and the HDMI loop connected. Run one client at a time.

```sh
./kms-vblank --idle
./kms-demo --paced
modetest -M keruba -c -e -p -f
(sleep 8 && echo) | vbltest -M keruba
```

The two Debian programs were unmodified arm64 binaries from
`libdrm-tests` 2.4.114-1+b1. We used their packaged dynamic loader and
libraries on Alpine. The serial excerpts omit a repeated print of the
last three lines of each `vbltest` log. Both runs returned to
Ubuntu, passed the offline filesystem checks and preserved both guards.

The SHA-256 digests of the private archives are
`d4eb59760608fe49f737c6fb828148ecf6ef8a0a7d8f732de79dbfadfa2a6c9b`
and `c0f21b32efe93c1c5fc9c456910f77cf56e6303c28816cbc838afd6bfbc8b0d2`.
The archives contain the board's graphics package and remain private.
