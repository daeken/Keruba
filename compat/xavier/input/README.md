# Xavier input

## Serial keyboard and pointer

[keruba-seat.c](keruba-seat.c) connects a local serial tty to a single
Sway session. Build a static executable on arm64 Linux with the Linux
input headers. A cross compiler targeting arm64 Linux also works.

```sh
cc -std=c11 -O2 -Wall -Wextra -Werror -Wpedantic -static keruba-seat.c -o keruba-seat
```

Pass `--seat /path/to/keruba-seat` to the [desktop image builder](../sway/image.py).
It adds the matching [coldplug script](coldplug.md). The command
[`keruba-desktop console`](../sway/README.md#control-sway-over-serial)
checks both files, stages the desktop and runs the helper on the
foreground tty. Start with an unused seat and no other compositor.

The helper registers the same two devices as the fixture below. It
publishes their properties, starts Sway with `--require-input` and
waits for the terminal before changing the tty to raw mode. Each key
press, release and modifier change ends with a separate `SYN_REPORT`.
The helper spaces key actions by 20 ms to limit queue pressure. It
supports basic US keyboard input and discrete pointer movements.
It does not provide Unicode composition, mouse dragging or a physical
USB driver.

Use Ctrl+] then x to finish. Normal exit restores the tty, stops the
session and removes both device records. A forced kill can interrupt
cleanup. The HDMI shortcut reads a single I420 frame from `/dev/video0`
and saves an uncompressed YUV4MPEG2 file under the guest's volatile
`/opt`. It works independently of the optional timed recorder.

Run these tests on Linux without opening any input devices.

```sh
for t in test-seat-keys test-seat-events; do
    cc -std=c11 -O2 -Wall -Wextra -Werror -Wpedantic "$t.c" -o "/tmp/$t" && "/tmp/$t"
done
sh coldplug-test.sh
```

## Absolute pointer for the Mac viewer

The [Mac viewer](../display/README.md) can use an optional build of
the seat helper. It needs a single Sway output at 1920 × 1080 with
scale 1. The Wayland client opens the desktop socket after Sway has
started. It binds version 1 of the wlroots virtual pointer manager.
The keyboard and Ctrl+] shortcuts still use the two uinput devices.
If Sway does not advertise the extension the helper keeps those controls.

Build on ARM64 Linux with the Wayland client development files,
`wayland-scanner` and [the wlroots protocol XML](https://github.com/swaywm/wlr-protocols/blob/master/unstable/wlr-virtual-pointer-unstable-v1.xml).
Use a glibc compatible with the Mesa bundle. The XML used in the first run
had SHA-256 `3ff6d540be0bc5228195bf072bde42117ea17945a5c2061add5d3cf97d6bb524`.

```sh
make check
make pixel VIRTUAL_POINTER_XML=/path/to/wlr-virtual-pointer-unstable-v1.xml
strip build/keruba-seat-pixel
```

The serial host can stage this executable in RAM for a single boot.
The standalone `keruba-desktop console` command still uses the static
keyboard build. Run `make calibration` with `wayland-protocols` installed
to build the [fullscreen coordinate check](calibration/README.md).

Once ready, the helper accepts SGR-style pixel reports of the form
`ESC [ < Cb ; X ; Y M` with no spaces. The top left is (1, 1) and the
bottom right is (1920, 1080), independent of preview size. A button
release uses lowercase `m`. Motion targets each pixel's center.

| Cb | Action |
| --- | --- |
| 0, 1, 2 | Left, middle or right button |
| 32, 33, 34 | Drag with the corresponding button down |
| 35 | Move with no buttons held |
| 64, 65 | Scroll a vertical wheel up or down |

A button or wheel packet also carries the pointer position. Motion
can be coalesced without losing the coordinates of a click. The helper
releases held buttons on a hover or before shutting down the pointer.
The Mac sends releases when the window loses focus or the video stalls.

## Input fixture

Build with stock Linux input headers. Run the default test only in the disposable guest with its compositor stopped. The caller needs the guest's existing access to `/dev/uinput` and the new `/dev/input` nodes.

```sh
gcc -std=c11 -O2 -Wall -Wextra -Werror -Wpedantic -Wformat=2 -static \
  uinput-check.c -o uinput-check
./uinput-check
```

The fixture creates a `BUS_VIRTUAL` keyboard and mouse under vendor `0x4b52`, products 1 and 2, version 1. It discovers each kernel-assigned `inputN` through `UI_GET_SYSNAME`, finds its `eventN` child in sysfs, and checks the matching device name, IDs, device numbers, capabilities and `uevent` device name. The test uses the nodes assigned by the guest.

The keyboard sends a fixed `KEY_A` press and release. The mouse sends `REL_X=7`, `REL_Y=-4`, and a `BTN_LEFT` press and release. Each of the four reports ends in `SYN_REPORT`. The fixture verifies their event types, values and monotonic timestamps. It uses an epoll watch on each duplicate, verifies that draining the original leaves the duplicate at `EAGAIN`, then reads both release reports through the duplicates after closing the originals. The monotonic timestamp check allows 50 ms of tolerance around the report.

Run `./uinput-check --hold` to register the keyboard and mouse for discovery, close the fixture's own evdev readers and wait after printing `READY`. The keyboard advertises common US keys, including letters, digits and modifiers. The mouse advertises three buttons and a relative wheel. This mode emits zero events. SIGINT, SIGTERM or SIGHUP destroys both devices.

## Weston desktop cue

Run `./uinput-check --desktop` in the isolated Keruba guest harness. After the fixture prints `READY uinput devices=2 desktop=1 waiting=SIGUSR1`, [publish the two seat records](coldplug.md), start Weston and open a fresh stock `weston-terminal` and focus its empty Keruba shell prompt using the US keyboard layout. Manually send `SIGUSR1` to the fixture PID from the harness.

The fixture sends two relative mouse reports without buttons, then types the fixed `uname -a` command followed by Return. Each key has separate press and release reports. After `COMPLETED`, the harness can check the terminal output or capture it while both devices remain registered. Send `SIGTERM` to destroy the devices. An interrupted cue run returns failure if it stops before `COMPLETED`.

## Kernel API expected

- `/dev/uinput` implements `UI_GET_VERSION` with version 5 or later, `UI_SET_EVBIT`, `UI_SET_KEYBIT`, `UI_SET_RELBIT`, `UI_DEV_SETUP`, `UI_DEV_CREATE`, `UI_GET_SYSNAME` and `UI_DEV_DESTROY`. Each write accepts whole `struct input_event` records and delivers completed reports to the evdev node.
- `/sys/class/input/inputN` exposes its `eventN` child, `id` and `capabilities` files. `/sys/class/input/eventN` exposes `dev`, `uevent` with `DEVNAME=input/eventN`, and `device/name`.
- `/dev/input/eventN` implements character-device metadata, `EVIOCGNAME`, `EVIOCGID`, `EVIOCGBIT` and `EVIOCSCLOCKID` with `CLOCK_MONOTONIC`. Nonblocking reads on the empty event queue return `EAGAIN`. Duplicate descriptors share the queue and nonblocking state. Epoll reports `EPOLLIN` for completed unread reports.
