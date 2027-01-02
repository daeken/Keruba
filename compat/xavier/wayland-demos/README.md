# Stock Debian Wayland 3D demos on Xavier

This arm64 add-on uses the stock Debian trixie `glmark2-es2-wayland` binary and full scene data from `2023.01+dfsg-2`. It also includes `vkcube` from `vulkan-tools 1.4.304.0+dfsg1-1`. Debian builds Wayland into its unified `vkcube` binary as `--wsi wayland`.

The add-on uses Mesa 26.1.6 from `/opt/zink` and client libraries from the existing [Weston kit](../weston/README.md). It installs under `/opt/wayland-demos`. The launcher pins the Nouveau Vulkan ICD, selects Zink for EGL Wayland and checks the program's renderer identity, exit status and Wayland diagnostics before printing `GV11B_NVK_WAYLAND_PASS`. Stock Wayland EGL and Vulkan WSI exercise native client buffer sharing. The Orbital Dawn SHM demo exercises a separate buffer path.

On Boot 153 the compositor rejected a DMA-BUF from glmark2. The client still printed a score and exited zero. The launcher now rejects that protocol error. The pass marker by itself cannot establish that a frame made it to the monitor. For display results, check the compositor log and HDMI capture as well.

## Run on the Xavier

Extract the archive after installing the existing Zink 26 and Weston bundles. Set the same socket environment used by the running compositor.

```sh
tar -C / -xzf wayland-demos-arm64.tgz
export XDG_RUNTIME_DIR=/opt/xdg WAYLAND_DISPLAY=wayland-0

/opt/wayland-demos/run scenes
/opt/wayland-demos/run glmark --size 960x540 -b clear:duration=3
/opt/wayland-demos/run glmark --size 960x540 -b jellyfish:duration=12
/opt/wayland-demos/run vkcube --width 960 --height 540 --c 120
```

The default glmark run shows the translucent jellyfish scene. The clear scene is a short swapchain smoke test. The launcher prints the client log on exit and propagates program failure codes. It uses a regular temporary file so Alpine can run it without named pipes. Native WSI can fail at buffer export or swapchain creation if the kernel or compositor lacks the relevant DMA-BUF path.

Start Weston through `/opt/weston-hdmi/run` to observe the native clients on the physical HDMI bridge, or use `/opt/weston/run headless` for a headless test. Keep compositor launcher output with the client log.

## Build

Use Python 3.11 or newer, a Debian archive keyring, curl, gpgv, dpkg-deb, GNU readelf, GNU tar and gzip. The existing trixie arm64 metadata directory must contain `InRelease` and `Packages.xz`. The installer stages live outside the new work directory.

```sh
mkdir build
python3 bundle.py --work build \
    --index-dir /path/to/trixie-arm64-index \
    --keyring /path/to/debian-archive-keyring.gpg \
    --zink /path/to/zink/stage/opt/zink \
    --weston /path/to/weston/stage/opt/weston
```

The builder verifies the signed index and all three Debian package digests, audits the AArch64 ELF dependency closure against the supplied bases, and packages original binaries, models, textures, shaders and license files. `provenance.json` records Debian package and index hashes and the verified ELF inventory. The Zink base supplies `libwayland-client.so.0`. The Weston base supplies `libwayland-cursor.so.0`, `libwayland-egl.so.1`, `libjpeg.so.62` and `libpng16.so.16`. Additional libraries stay in the base bundles.
