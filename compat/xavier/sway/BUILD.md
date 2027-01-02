# Debian Sway add-on for Xavier

The hardware archive installs Debian trixie Sway 1.10.1-2, swaymsg and their additional shared libraries under `/opt/sway`. wlroots is 0.18.2-3. The amd64 reference archive uses `/opt/sway-reference`. Both reuse the matching Mesa 26.1.6-1~bpo13+1 Zink runtime and Weston 14 desktop bundle. Debian's wlroots binary links XCB libraries, which are included where needed. Each archive includes the Debian sway and swaymsg executables, a small native Wayland configuration, the runtime wrapper and the [session launcher](README.md). The arm64 archive also includes the [GPU demo launcher](README.md#run-the-gpu-demo) and the libdl, libpthread and librt compatibility libraries used by the optional CUDA driver. The builder checks the Debian loader and libc against the Zink manifest.

Build on Linux with Python 3.11+, curl, gpgv, a Debian 13 archive keyring, dpkg, GNU readelf, tar and gzip. Supply trusted build directories for [Zink](../zink/README.md) and [Weston](../weston/README.md) with their staged libraries, provenance and file manifests. Use Weston's `--desktop` option and match the architecture of all three bundles. Choose a new output directory for each invocation.

```sh
python3 -B bundle.py --work hardware --zink-work "$ARM_ZINK" --weston-work "$ARM_WESTON"
python3 -B bundle.py --reference --work reference --zink-work "$X86_ZINK" --weston-work "$X86_WESTON"
(cd hardware && sha256sum -c SHA256SUMS)
(cd hardware/stage && sha256sum -c ../FILES.sha256)
(cd reference && sha256sum -c SHA256SUMS)
(cd reference/stage && sha256sum -c ../FILES.sha256)
```

The default metadata helper is `../zink/bundle.py`. For a standalone build, pass its path with `--zink-builder`. Use `--keyring` to select a private Debian archive keyring. The helper verifies signed releases and checks the sizes and hashes of the repository indexes and packages. The builder verifies the inherited library bytes, matches Weston's recorded Mesa dependencies, walks both executable dependency trees, checks ELF architecture and preserves Debian's local SONAME symlinks. The build records package versions, signed release and library hashes, dependencies and symlink targets in `provenance.json`. Exact reproduction uses the same signed indexes and base bundles.

Use `hardware/sway-addon.tgz` on the Xavier and `reference/sway-reference-addon.tgz` on amd64. After unpacking all three hardware bundles, check both binaries with the bundled loader.

```sh
ld=/opt/zink/lib/ld-linux-aarch64.so.1
libs=/opt/sway/lib:/opt/zink/lib:/opt/weston/lib
"$ld" --inhibit-cache --library-path "$libs" /opt/sway/bin/sway --version
"$ld" --inhibit-cache --library-path "$libs" /opt/sway/bin/swaymsg --version
```

Each binary reports version 1.10.1. These commands test dynamic loading. The supplied configuration disables Xwayland and swaybg and uses no external bar. Use the [packaged session test](README.md#amd64-reference) to exercise the two binaries and an interactive terminal together on an amd64 build host.

The existing desktop bundle supplies keyboard definitions (`XKB_CONFIG_ROOT=/opt/weston/xkb`), libinput quirks (`LIBINPUT_QUIRKS_DIR=/opt/weston/libinput`) and fonts (`FONTCONFIG_FILE=/opt/weston/fonts.conf`). wlroots can use an external cursor theme via `XCURSOR_PATH`. The PNP vendor lookup tables are generated from hwdata's `pnp.ids` during compilation of wlroots and libdisplay-info. [Debian wlroots DRM build](https://sources.debian.org/src/wlroots/0.18.2-3/backend/drm/meson.build/) · [Debian libdisplay-info build](https://sources.debian.org/src/libdisplay-info/0.2.0-2/meson.build/)
