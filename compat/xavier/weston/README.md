# Weston on Xavier

The add-on runs Debian trixie arm64 Weston 14.0.2-1 and its unmodified clients with the Mesa 26.1.6-1~bpo13+1 NVK runtime in `/opt/zink`. It includes the headless and DRM backends, GL renderer, kiosk shell, seatd 0.9.1, xkb data, wayland-info 1.2.0 and the Wayland 1.23.1 libraries missing from that runtime. The launcher selects the bundled Mesa EGL vendor and Nouveau Vulkan ICD. The hardware evidence comes from Weston's GL renderer and the client frame or buffer events. The launcher's mode line only records the requested configuration.

## Headless hardware GL

For the DRM backend, seatd also needs a pathname socket. On the Xavier test root, mount a tmpfs on the otherwise unused /run before starting seatd. A system that already provides this mount needs no change.

On Keruba, choose a private directory on the guest's tmpfs that supports pathname Unix sockets. The verified boot 111 path is `/opt/xdg`. Its `/tmp` mount could not bind the socket. The path must be short enough for Linux's Unix socket address, including the display name. Use the same directory and display name in every guest shell.

```sh
tar -C / -xzf weston-addon.tgz
export XDG_RUNTIME_DIR=/opt/xdg WAYLAND_DISPLAY=wayland-0
mkdir -p "$XDG_RUNTIME_DIR"
chmod 700 "$XDG_RUNTIME_DIR"
/opt/weston/run headless > /opt/xdg/weston.log 2>&1 &
weston_pid=$!
```

Allow the server to publish its socket. Inspect its log and globals.

```sh
grep 'GL renderer:' /opt/xdg/weston.log
/opt/weston/run info
```

The expected renderer contains `zink Vulkan`, `NVK GV11B` and `(MESA_NVK)`. Look for the enabled headless output and the `wl_shm`, `wl_output` and `xdg_wm_base` globals. Boot 111 reached the hardware GL renderer and served wayland-info. The headless backend renders into an FBO with a surfaceless EGL display. Kiosk shell hosts a fullscreen xdg-shell client without a desktop helper or fonts. The launcher relocates Weston's modules with its documented source-level module map. [Headless GL initialization](https://sources.debian.org/src/weston/14.0.2-1/libweston/backend-headless/headless.c/#L590) · [Offscreen renderbuffer](https://sources.debian.org/src/weston/14.0.2-1/libweston/backend-headless/headless.c/#L266) · [Weston module map](https://sources.debian.org/src/weston/14.0.2-1/libweston/compositor.c/#L9934)

Run each client separately in the foreground. Use Ctrl-C after it draws. With WAYLAND_DEBUG enabled, shared memory client output includes `wl_surface.attach`, `commit` and `wl_callback.done`. The EGL program draws a rotating GLES triangle and prints its frame count approximately every five seconds. Terminate the compositor with `kill -TERM "$weston_pid"` from its launcher shell.

```sh
WAYLAND_DEBUG=1 /opt/weston/run shm
/opt/weston/run egl
```

The shm client exercises descriptor passing, a shared pool mapping, compositor texture upload, repaint scheduling and frame callbacks. A native hardware EGL window also needs buffer transport. Inspect `/opt/weston/run info` for `zwp_linux_dmabuf_v1` version 3 or later. Mesa's hardware Vulkan Wayland WSI binds that global and negotiates image formats and modifiers. Weston publishes it when EGL supports dma-buf import. Version 4 or later feedback also needs a discoverable DRM device. The kernel must preserve a dma-buf fd across SCM_RIGHTS, import it into a separate DRM open, maintain its lifetime until buffer release and synchronize client writes before the compositor samples it. The x86 software reference used Wayland shm. Its frame count verifies the native EGL client loop only on that transport. [Mesa 26.1.6 registry handler](https://gitlab.freedesktop.org/mesa/mesa/-/blob/mesa-26.1.6/src/vulkan/wsi/wsi_common_wayland.c#L1443-1465) · [Weston EGL import and feedback](https://sources.debian.org/src/weston/14.0.2-1/libweston/renderer-gl/gl-renderer.c/#L4538) · [Weston EGL display client](https://sources.debian.org/src/weston/14.0.2-1/clients/simple-egl.c/#L717) · [Weston shared-memory client](https://sources.debian.org/src/weston/14.0.2-1/clients/simple-shm.c/#L498)

## HDMI DRM backend

Stop the headless compositor and release card0 from any previous display test. Use an existing seatd if one is running. Otherwise start the bundled daemon on the guest, with writable socket-capable `/run`. The daemon listens on Debian's fixed `/run/seatd.sock`. The launcher sets `SEATD_VTBOUND=0` for a seat independent of a Linux VT.

```sh
/opt/weston/run seatd &
seatd_pid=$!
/opt/weston/run drm
```

Use the same client commands once the DRM backend logs an enabled HDMI output. Stop the compositor and use `kill -TERM "$seatd_pid"` if you started the daemon. The launcher selects Mesa's GBM DRI backend and kmsro for the split render/display devices. Both `dri_gbm.so` and its matching libgallium are required. The add-on carries the former in `/opt/weston/gbm` and uses the latter from the verified Zink base. [GBM module discovery](https://gitlab.freedesktop.org/mesa/mesa/-/blob/mesa-26.1.6/src/gbm/main/backend.c#L104-165) · [Seat daemon startup](https://sources.debian.org/src/seatd/0.9.1-1/seatd/seatd.c/#L156) · [VT binding](https://sources.debian.org/src/seatd/0.9.1-1/seatd/server.c/#L42)

The DRM backend still initializes libseat, libudev and libinput with `--continue-without-input`. Explicit card0 selection requires a discoverable DRM sysfs device and a working udev monitor on NETLINK_KOBJECT_UEVENT. Seatd must open the real DRM node, acquire master and send the device descriptor over its Unix socket. Weston requires the universal-planes client capability, a usable primary plane with its properties and formats, a connector/encoder/CRTC, framebuffer registration and vblank/flip events. Atomic KMS is optional when the legacy path works. Display/renderer sharing uses the same PRIME bridge as kmscube. The [Xavier runs](../../results/xavier-20270101/gpu/) include physical HDMI captures with kiosk shell. [Device selection](https://sources.debian.org/src/weston/14.0.2-1/libweston/backend-drm/drm.c/#L3705) · [udev monitor setup](https://sources.debian.org/src/weston/14.0.2-1/libweston/backend-drm/drm.c/#L4127) · [libinput seat](https://sources.debian.org/src/weston/14.0.2-1/libweston/libinput-seat.c/#L371) · [Required and optional KMS capabilities](https://sources.debian.org/src/weston/14.0.2-1/libweston/backend-drm/kms.c/#L1872)

## Windowed desktop

Add `--desktop` to the build command below to include the unmodified Debian desktop shell module, its helper, weston-terminal, DejaVu Sans and Mono, and the toolkit's panel and window icons. It also includes matching libinput device rules, a 24-pixel triangle launcher and a 1920×1080 wallpaper generated at build time by [art.py](art.py). The default build remains kiosk only. Use simple absolute paths without spaces for the bundle. The desktop launcher writes its own weston.ini to the private runtime directory. Give each desktop a separate directory.

On a [prepared Xavier guest](DESKTOP.md), run `/opt/weston/start-desktop` to start the desktop and a terminal together. Add `--check` for a bounded test that verifies hardware GL, HDMI, Wayland and terminal output, then shuts down. Add `--require-input` to require an input seat.

For manual startup, use the same seatd and runtime directory as for DRM above. Check that /dev/ptmx is present and devpts is mounted on /dev/pts before starting a terminal. Run these in one guest shell.

```sh
/opt/weston/run desktop > "$XDG_RUNTIME_DIR/desktop.log" 2>&1 &
weston_pid=$!
# Wait for desktop-client to launch and check the GL renderer in desktop.log.
/opt/weston/run terminal --shell=/opt/weston/session &
terminal_pid=$!
/opt/weston/run egl
```

The optional session script prints live system information on the terminal's PTY and then starts an interactive shell. Omit the shell argument to run a normal terminal. Stop the EGL client with Ctrl-C, then stop the terminal and compositor with `kill -TERM "$terminal_pid" "$weston_pid"`. Stop your test seatd last. By default both DRM modes allow unattended startup. To require input, run
`WESTON_REQUIRE_INPUT=1 /opt/weston/run desktop` with devices already registered
on the seat. When no evdev node exists, the launcher stops with status
69 before opening the graphics device. Weston and libinput still check
the seat and capabilities of any nodes they do find. For the isolated [virtual keyboard and mouse](../input/README.md),
run the fixture in desktop mode and [publish its seat metadata](../input/coldplug.md)
before starting Weston. The desktop includes the X11 UTF-8 Compose table
and selects it with `XCOMPOSEFILE` for the shell and terminal.

Look for the device names in Weston's log. On the test board,
`/opt/weston/run info` shows the keyboard at startup. Pointer capability
appears with the first mouse motion. A keyboard event in a terminal
trace and the resulting output in the HDMI capture exercise the input
path through to the shell. Physical USB devices need a separate driver.

For the amd64 software reference below, build with both `--reference --desktop` and use `run --reference desktop-headless`. This runs the same shell with a 1920×1080 headless output. Launch `run --reference terminal` and `run --reference egl` from the same runtime directory. On a headless system with no DRM devices, Mesa can report that the device allocator is unavailable and render through the software ICD.

## Reproduce and verify

Use Python 3.11 or newer, the Debian archive keyring, curl, gpgv, dpkg, dpkg-deb, GNU readelf, tar and gzip, with the verified Zink 26 build directory as input. The build verifies signed repository metadata and package size and SHA-256, checks ELF architecture and dependencies, reuses checksum-verified base libraries and emits a normalized archive, provenance and per-file checksums.

```sh
python3 bundle.py --work hardware --zink-work /path/to/arm64-zink-build
(cd hardware && sha256sum -c SHA256SUMS)
(cd hardware/stage && sha256sum -c ../FILES.sha256)
```

An explicit software reference uses `--reference --zink-work /path/to/amd64-zink-reference-build` with a new work directory. In that build, set `WESTON_ZINK_ROOT` to the reference Mesa root and `XDG_RUNTIME_DIR` to a private directory, then invoke `stage/opt/weston-reference/run --reference headless`. Pass `--reference` to each client launcher too. Native x86 Weston drew 199 simple-egl frames in five seconds through llvmpipe. QEMU loaded the arm64 binaries, both backends, GL and GBM modules. An arm64 compositor under QEMU with a separate test-only lavapipe ICD served wayland-info and the stock shared-memory client. The delivered hardware archive contains no software ICD.
