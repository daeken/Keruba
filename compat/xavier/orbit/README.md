# Orbital Dawn

`nvk-orbit` is a headless Vulkan scene for the Jetson AGX Xavier render path. A faceted spacecraft rolls above five angular mountain ridges at sunrise. The scene uses original geometry and GLSL. The sky shader draws the atmosphere, sun and stars. The terrain and spacecraft use indexed triangle meshes and share a depth attachment. Satellite lighting follows the rotating face normals.

## Build and run

Build with a C11 compiler, Make, `libvulkan-dev` and `glslc`. The Makefile embeds Vulkan 1.0 SPIR-V from all four shaders. The binary uses Vulkan 1.2 instance creation.

```sh
make
./build/nvk-orbit --frame 0 --ppm orbit.ppm
./build/nvk-orbit --frame 24 --frames 120
```

The default mode requires an NVIDIA GPU with the Mesa NVK driver ID. Use the same Debian 13 arm64 runtime and Tegra environment as the Xavier triangle. See the [triangle runtime instructions](../nvk/README.md).

```sh
make OUT=build-arm64 CC=aarch64-linux-gnu-gcc
VK_DRIVER_FILES=/opt/nvk/nouveau_icd.json NVK_I_WANT_A_BROKEN_VULKAN_DRIVER=1 \
    /opt/nvk/lib/ld-linux-aarch64.so.1 --inhibit-cache --library-path /opt/nvk/lib \
    /opt/nvk/bin/nvk-orbit --frames 120 --ppm /opt/orbit.ppm
```

Frame indices are deterministic and wrap every 120 frames. Rendering starts at frame zero by default. `--frames` submits consecutive frames. `--ppm` writes the final successful frame as binary RGB. Each frame reports a hash of the 960 × 540 RGBA8 image, luminance counts, nonopaque pixels, guard errors and submission time. The test checks for visible contrast, opaque pixels, intact copy guards and changing adjacent frames.

## Live HDMI output

Build the separate NVK and KMS frontend with `make kms`, `pkg-config` and the `libdrm-dev` headers. The default `make` target only builds the offscreen test. Use `DRM_CFLAGS` and `DRM_LIBS` to point a cross-build at arm64 libdrm.

```sh
make kms
./build/nvk-orbit-kms --frames 120 --hold-ms 3000 --ppm last.ppm
./build/nvk-orbit-kms --display-first --frame 24 --frames 120 --hold-ms 3000
```

Run as the sole KMS client on `/dev/dri/card0` with a connected 1080p HDMI-A display. The frontend opens the display before initializing Vulkan and integer-scales the mapped 960 × 540 frames to 1920 × 1080. By default the first rendered frame modesets the display from the Vulkan callback. With `--display-first`, a black buffer modesets the display before Vulkan starts and the first rendered frame is shown on a page flip. Each subsequent presentation waits for its page-flip event. Live HDMI requires NVK in both orders.

The final frame remains visible for `--hold-ms` milliseconds, which defaults to 3000. The summary reports completed scene frames, any initial black frame, total elapsed milliseconds and restoration status. The frontend attempts to restore the original CRTC on exit, including Vulkan errors and ordinary termination signals.

Use the same Debian arm64 loader and NVK environment as the offscreen test on Alpine. The runtime must also include `libdrm.so.2`.

```sh
VK_DRIVER_FILES=/opt/nvk/nouveau_icd.json NVK_I_WANT_A_BROKEN_VULKAN_DRIVER=1 \
    /opt/nvk/lib/ld-linux-aarch64.so.1 --inhibit-cache --library-path /opt/nvk/lib \
    /opt/nvk/bin/nvk-orbit-kms --display-first --frames 120 --hold-ms 3000
```

## CPU reference

Pass `--reference-llvmpipe` to require a CPU device with the Mesa llvmpipe driver ID. The output is labeled `SOFTWARE_REFERENCE_ONLY`. The following commands verify that the cycle returns to the identical first frame on the same renderer.

```sh
./build/nvk-orbit --reference-llvmpipe --ppm first.ppm
./build/nvk-orbit --reference-llvmpipe --frames 121 --ppm last.ppm
cmp first.ppm last.ppm
```

## Presentation hook

Link `orbit.c` and `scene.c` with the generated shader includes and provide your own entry point. Call `orbit_run` with an optional `orbit_present` callback. It receives the mapped pixels once the fence and host cache invalidation complete. Rows start at the top of the image, pixel components are ordered RGBA, and the byte stride includes padding. The callback can consume those bytes until it returns. Returning false ends the run with a failed status. The render targets, mesh, command buffer, fence and readback allocation are reused for every frame.
