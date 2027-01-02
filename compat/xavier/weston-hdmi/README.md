# Weston 14 HDMI bridge for Xavier

`weston-hdmi.so` is a loadable module for the Debian trixie Weston 14.0.2 headless GL backend. Weston renders and composites the real desktop using Zink over NVK. The module requests a framebuffer capture after output damage through Weston's `weston_capture_v1` protocol. Only the module's private in-process connection is authorized for the selected output.

The module converts the captured pixels for the existing libdrm presenter. It presents changed frames as XRGB8888 to the physical HDMI connector on `/dev/dri/card0`. It uses the presenter’s dumb buffers and synchronous page flips. The compositor owns the rendering, and the temporary bridge uses CPU readback and a copy to the display buffer. Capture requests coalesce while a readback is pending. The module restores the previous CRTC during normal Weston shutdown.

## Run on Keruba

Install the headless [Weston addon](../weston/) and its `/opt/zink` NVIDIA NVK runtime. Run as the sole client of `/dev/dri/card0`. The HDMI mode must be progressive 1920 × 1080 at approximately 60 Hz.

```sh
tar -xzf /opt/weston-hdmi-arm64.tgz -C /
/opt/weston-hdmi/run
```

The wrapper is equivalent to loading the module on the stock Weston launcher.

```sh
/opt/weston/run headless --width=1920 --height=1080 \
    --modules=/opt/weston-hdmi/weston-hdmi.so
```

The regular mode requires a 1920 × 1080 headless output and a live GL context whose renderer identifies Zink and NVK GV11B. It rejects software rendering before opening the display. Weston reports captured, changed, and presented frame counts, with RGB checksums and a final restoration status.

## Build and reference test

Build using C11, Make, `pkg-config`, `wayland-scanner`, and the libweston 14, Wayland, Pixman, GLES and libdrm development packages. The default protocol XML comes from Debian `libweston-14-dev`. For a cross-build, set `WESTON_CAPTURE_XML`, `BRIDGE_CFLAGS` and `BRIDGE_LIBS` to the target development files.

```sh
make
KERUBA_WESTON_HDMI_CAPTURE_ONLY=1 \
    /opt/weston/run --reference headless --modules="$PWD/build/weston-hdmi.so"
```

Capture-only mode still reads the compositor's real output but never opens DRM. On a reference machine, connect a regular Wayland application and verify that its changing content produces different framebuffer hashes. Stop Weston with SIGTERM to print the capture summary.
