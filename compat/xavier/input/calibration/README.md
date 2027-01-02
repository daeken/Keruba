# Wayland pointer check

A fullscreen calibration canvas for checking where the compositor delivers pointer and keyboard events. It uses shared-memory XRGB8888 and a standard xdg-shell toplevel. Run it inside the dedicated Sway session.

## Build

Install the build-side `libwayland-dev`, `libwayland-bin` and `wayland-protocols` packages. Only the Wayland client library is needed at runtime. On a native Linux build host, run `make calibration` from the parent directory to build `build/pointer-check` and run its self-test. To build manually in this directory, use the following commands.

```sh
xml="$(pkg-config --variable=pkgdatadir wayland-protocols)/stable/xdg-shell/xdg-shell.xml"
wayland-scanner client-header "$xml" xdg-shell-client-protocol.h
wayland-scanner private-code "$xml" xdg-shell-protocol.c
cc -std=c11 -O2 -Wall -Wextra -Werror -pedantic \
    $(pkg-config --cflags wayland-client) pointer-check.c xdg-shell-protocol.c \
    $(pkg-config --libs wayland-client) -o pointer-check
./pointer-check --self-test
```

## Run

Start `./pointer-check` from the Sway environment, with stdout redirected if needed. Wait for `CONFIGURE width=1920 height=1080 fullscreen=1` and `READY` when testing a 1920×1080 unscaled output. Move the viewer pointer to the center and edges, hold and drag with the left button, release, then scroll. The on-canvas marker turns amber during a press. Escape exits and prints the summary.

`POINTER_ENTER`, `POINTER_MOTION`, `POINTER_BUTTON` and `POINTER_AXIS` report the latest surface-local `x` and `y` in logical pixels. The `x256` and `y256` fields preserve the exact Wayland positions in units of 1/256 pixel. Grabbed pointers can report coordinates outside the canvas. Left mouse button is `272` and axis `0` is vertical. `POINTER_MOTION pressed=1` records motion while a mouse button is held. `KEY` reports numeric evdev codes for this focused surface.

`SUMMARY` counts configured and submitted buffers, received releases and input events. Visual updates are frame-paced, while input records are emitted on receipt. `--self-test` exercises guarded pixel writes and edge/center rendering without connecting to Wayland.
