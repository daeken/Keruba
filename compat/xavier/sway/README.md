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
returns 143. On boot 160, `msg exit` printed “Unable to receive IPC
response” as the socket closed. The launcher returned 0, seatd
stopped and the original picture returned. Check the launcher’s
status and log if the IPC client loses its connection during exit.

A second launch in the same directory fails. After an
interrupted session, check for live children before using a fresh
private runtime directory. The launcher refuses existing session
sockets and lock files.

The board uses a fixed 1920 × 1080 mode, legacy KMS, software cursors and
a copy to the firmware framebuffer. The renderer is experimental. The
launcher checks for the GV11B renderer and refuses a software fallback.

## Run the GPU demo

Install the [Wayland demos](../wayland-demos/README.md) at
`/opt/wayland-demos` before starting. From the serial shell, with the
desktop open and only its first terminal present, run the following
command. The default exercise opens glmark2's OpenGL ES jellyfish
and a Vulkan cube.

```sh
/opt/sway/showcase
```

On a single serial console you can instead start the desktop in the
background. Wait for “Sway desktop ready” before running the demo.

```sh
/opt/sway/start-desktop &
desktop=$!
# Once ready
/opt/sway/showcase
/opt/sway/run msg exit
wait "$desktop"
```

To add CUDA, supply the matching R32.6.1 Jetson driver and its NVIDIA
libraries under `/opt/cuda/lib`. Follow the [Tide build instructions](../cuda/tide/README.md)
and install `tide-wayland-dmabuf` as `/opt/tide/tide-dmabuf` with
the compiled shader at `/opt/tide/tide.ptx`. The Sway archive does
not include NVIDIA libraries, the shader or these demos.

```sh
/opt/sway/showcase --cuda
```

Add `--capture` to either invocation to sample the HDMI loopback at 8 Hz
for eight seconds. Build [hdmi-clip.c](../hdmi-clip.c) for arm64 and
install it as `/opt/hdmi-clip`. The captured file needs about 190 MiB
free on the runtime filesystem. The recorder reads `/dev/video0` and
writes `hdmi.y4m` and `times.log` in the printed log directory.
It also uses about 190 MiB of process memory.

Each run checks for simultaneous windows, 420 Vulkan buffer attachments,
a positive jellyfish frame rate and the expected hardware renderer
identities. With CUDA it also requires 240 callbacks, 240 releases, a
matching stream digest and a byte-for-byte repeat of all 120 views.
The clients close and the desktop stays open. Inspect the captured frames
separately to check motion. The [packaged run](../../results/xavier-20270101/gpu/sway-showcase/README.md)
includes an HDMI replay check and a run with no CUDA or input devices.
The [first recording](../../results/xavier-20270101/gpu/sway-trio/README.md)
used the same three applications with manual window placement.

Run `python3 -B test_showcase.py` to test the script with host fixtures.
The fixtures cover failed layout, incomplete rendering, mismatched logs
and client exits. Hardware tests use the packaged applications.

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
