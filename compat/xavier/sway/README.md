# A tiling desktop on the Xavier

Sway 1.10.1 drives the Xavier's HDMI output through wlroots, DRM and
Mesa Zink on NVK. It starts with an Alpine shell in a Wayland terminal.
The [Weston desktop bundle](../weston/DESKTOP.md) supplies the terminal,
seatd, fonts and keyboard data. Only one compositor should own the display.

## Start a session

Use the three [matching arm64 archives](BUILD.md). The dedicated Alpine
test root uses socket-capable tmpfs at `/run` and `/opt`, a writable tmpfs
at `/dev/shm` with mode 1777 and devpts at `/dev/pts`. Install into that
guest with the Keruba display and render nodes available.

```sh
tar -C / -xzf zink-runtime.tgz
tar -C / -xzf weston-addon.tgz
tar -C / -xzf sway-addon.tgz
/opt/sway/start-desktop --check
/opt/sway/start-desktop
```

The foreground launcher starts seatd if necessary, waits for the display,
checks the hardware renderer, HDMI output, IPC and Wayland globals, then
opens a terminal. Each invocation prints a private log directory. The
runtime directory defaults to `/opt/xdg` and must be owned by the caller
with mode 0700. Set `SEATD_SOCK` to use an existing seat daemon. The
launcher only stops a seat daemon it started itself.

With `--check` the launcher also watches the terminal title and a Wayland
buffer release, finds the terminal in the Sway tree and shuts down. A
successful check prints `PASS` after cleanup. This verifies the session
protocol. A separate HDMI capture tests the actual picture.

By default the session can run from a serial console without input
devices. Add `--require-input` to either command to require a keyboard
and pointer in Sway and on the Wayland seat. Missing input returns 69.
The [board tests](../../results/xavier-20270101/gpu/input/README.md)
use virtual devices created **before** starting the session. Physical
USB input and hotplug remain untested here.

## Use the desktop

Super+Enter opens a terminal. Super+arrow moves focus. Super+V and
Super+H select a vertical or horizontal split for the next window.
Super+F toggles fullscreen, Super+Shift+Q closes a window and
Super+Shift+E exits Sway. See the [key bindings](config).

From a second guest shell, select the same runtime directory and socket.
The wrapper supplies the matching IPC socket by default.

```sh
export XDG_RUNTIME_DIR=/opt/xdg WAYLAND_DISPLAY=wayland-1
/opt/sway/run msg -r -t get_outputs
/opt/sway/run msg -r -t get_tree
/opt/sway/run msg 'split v'
/opt/sway/run msg 'exec /opt/weston/run terminal --shell=/opt/weston/session'
```

Closing the initial terminal leaves Sway running. Exit via
`/opt/sway/run msg exit` or send SIGTERM to the launcher. The latter
returns 143. A second launch in the same directory fails. After an
interrupted session, check for live children before using a fresh
private runtime directory. The launcher refuses existing session
sockets and lock files.

The board uses a fixed 1920 × 1080 mode, legacy KMS, software cursors and
a copy to the firmware framebuffer. The renderer is experimental. The
launcher checks for the GV11B renderer and refuses a software fallback.

## amd64 reference

Use a regular Linux build account with a working PTY and the three
matching reference bundles. This test runs Sway with one headless output
and the Pixman software renderer. It uses a temporary runtime directory
and exercises the packaged commands, IPC, terminal, empty seat, duplicate
launch rejection and SIGTERM cleanup. It requires no host KMS device.

```sh
python3 -B test_session.py reference/stage/opt/sway-reference \
    "$X86_WESTON/stage/opt/weston-reference" "$X86_ZINK/stage/opt/zink-reference"
```

For a manual smoke check, set `XDG_RUNTIME_DIR` to a dedicated directory
with mode 0700, `SWAY_WESTON_ROOT` and `WESTON_ZINK_ROOT` to the last two
paths above, then run `start-desktop --reference --check` from the first
bundle. The hardware configuration's Super+Enter shortcut uses absolute
guest paths.
