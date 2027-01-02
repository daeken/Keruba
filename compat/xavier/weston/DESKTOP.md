# Start a Weston desktop on Xavier

On the dedicated Alpine guest, install the desktop-enabled Weston bundle at `/opt/weston` and the GV11B Mesa 26 bundle at `/opt/zink`. Use the guest's socket-capable tmpfs mounts for `/run` and `/opt/xdg`, and mount devpts at `/dev/pts` for the terminal. Run from a foreground shell.

```sh
/opt/weston/start-desktop
```

The launcher starts seatd if its default socket is absent, opens HDMI through Weston's DRM backend, verifies the GV11B NVK renderer and display globals with wayland-info, and opens a terminal running `/opt/weston/session`. Exiting that terminal leaves the desktop running. Exiting Weston returns its status. Ctrl-C or SIGTERM shuts down the launcher's children, including seatd when the launcher started it. Set `SEATD_SOCK` to use another already-running local seat daemon.

```sh
/opt/weston/start-desktop --check
/opt/weston/start-desktop --check --require-input
```

The smoke check waits for the session's AArch64 title and a Wayland buffer release from the terminal, then shuts down. Each startup phase allows 30 one-second polls. `--require-input` enables the bundle's existing input policy and checks for a published Wayland seat. Supply the input devices before starting the session.

The default Wayland socket is `wayland-0` in `XDG_RUNTIME_DIR`, which defaults to `/opt/xdg`. An absent runtime directory is created with mode 0700 on its existing filesystem. Each invocation prints its private log directory. The smoke check enables client protocol tracing for the terminal. After an unclean guest stop, check for an existing session before removing a stale `.start-desktop.lock` directory. Run the mock suite with `python3 -B test_start_desktop.py`.

Boot 148 ran the launcher on Xavier. The strict smoke test passed with both virtual devices, then returned status 69 on the empty seat. A normal session started without devices, displayed Alpine in a PTY and restored the original HDMI image after SIGTERM. The launcher returned 143 as expected. Weston reported a pending flip on shutdown. The captured image after shutdown still matched the boot image byte for byte.
