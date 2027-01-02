# Orbital Dawn and Tide on Wayland

`nvk-orbit-wayland` opens a standard xdg-shell window and presents the 960 × 540 Orbital Dawn scene rendered by Mesa NVK. The client turns each completed Vulkan RGBA8 readback into a native-endian XRGB8888 `wl_shm` buffer. It renders the scene on the GPU and uses shared memory for presentation. The compositor chooses its own rendering backend.

[Tide](../cuda/tide/README.md) shares this presentation code. Build
its CUDA host with `make tide` and point it at the PTX file and the
board's driver library. Both programs submit 960 × 540 buffers to the
compositor when it offers `wp_viewporter` and the configured window is
16∶9. For other shapes the default path fits the picture into a
window-sized buffer and adds black bars where necessary. This also
works without the viewport protocol.

Tide's `--mapped` and `--dmabuf` options keep the original GPU
registrations. When a tiling compositor suggests a different shape,
the client requests a 16∶9 viewport that fits inside the tile. For
example a 945 × 503 tile fits 880 × 495 with room for the compositor
to center the image. Direct buffers need `wp_viewporter` to resize.

The window acknowledges its initial xdg-shell configure before attaching a buffer. Each of the two buffers uses a size-sealed memfd and becomes available for writes again after its `wl_buffer.release` event. The window follows the compositor's configured dimensions while preserving the scene's aspect ratio. Frame callbacks pace commits and the test waits for the final callback before holding or exiting.

## Optional Wayland input

[Interactive CUDA Tide](../cuda/tide/README.md#explore-tide-on-the-xavier)
opts in with `window_enable_input` before opening its DMA-BUF window.
The presenter binds a seat and delivers focused key presses, pointer
positions and buttons, vertical scroll and resize events to a caller
callback. The input dimensions describe the actual logical surface.
A scaled output can therefore use the same 960 × 540 buffer pool.

Update application state in this callback. It can run during acquire,
present, wait or cleanup. Call `window_wait_input` between frames when
idle, without holding a direct draw lease. The function returns after
dispatch or timeout. Check `window_close_requested` for a clean close
after an error return. Keep the callback context alive until
`window_finish` completes. The older client-side desktop decoration
mode handles its own pointer and cannot use the new callback.

## Build

Use a C11 compiler, Make, pkg-config, `libvulkan-dev`, `glslc`, `libwayland-dev`, `libwayland-bin` and `wayland-protocols`. The build compiles the original Orbital Dawn sources and shaders, and generates bindings from the installed stable xdg-shell and viewporter specifications. The arm64 test bundle uses Debian trixie Wayland 1.23.1-3 and wayland-protocols 1.44-1.

```sh
make
./build/nvk-orbit-wayland --frames 120 --hold-ms 3000 --ppm last.ppm
```

`--frame N` selects the first animation frame. `--frames N` defaults to one, `--hold-ms N` defaults to 3000, and `--ppm PATH` saves the last rendered frame. Orbital Dawn rendering requires an NVIDIA GPU with the Mesa NVK driver ID. Each frame reports the Vulkan readback statistics. The final summary includes Wayland commits, frame callbacks, buffer releases, peak simultaneously busy buffers and elapsed milliseconds.

## Run the arm64 bundle on Keruba

Extract the archive at `/`. Start an xdg-shell compositor and set `XDG_RUNTIME_DIR` and `WAYLAND_DISPLAY` to its socket. Set the directory explicitly on Keruba. The [Weston launcher](../weston/README.md) uses a private directory on the tmpfs at `/opt/xdg`. The Debian arm64 Vulkan loader and driver remain in the [NVK runtime bundle](../nvk/README.md).

```sh
export XDG_RUNTIME_DIR=/opt/xdg WAYLAND_DISPLAY=wayland-0
/opt/wl-client/run --frames 120 --hold-ms 3000
ORBIT_VULKAN=26 /opt/wl-client/run --frame 24 --frames 120 --hold-ms 3000
```

The default launcher uses `/opt/nvk`. `ORBIT_VULKAN=26` selects the NVK ICD in `/opt/zink/vulkan.json`. The bundle supplies the Debian `libwayland-client.so.0` and `libffi.so.8`. It uses the selected Vulkan runtime's glibc loader and other runtime libraries.

## Present CUDA frames from stdin

Pipe the producer's binary stdout to the Debian client. Send producer logs to stderr. For three frames, the producer must write 6,220,800 bytes.

```sh
export XDG_RUNTIME_DIR=/opt/xdg WAYLAND_DISPLAY=wayland-0
ORBIT_VULKAN=26 /opt/wl-client/run --rgba-stdin --frames 3 --hold-ms 3000 < frames.rgba
```

Each frame consists of 540 top-to-bottom rows of 960 pixels in R, G, B, A byte order with no padding or header. The client ignores alpha and presents through the same callback-paced XRGB8888 buffers. It makes no Vulkan calls in this mode. It reads exactly the requested frames and starts the hold after the final callback, even if the producer keeps the pipe open. Early EOF reports the frame number and byte count and exits with failure. The final summary includes commits, callbacks and buffer releases. The producer can use Xavier's own C library while the client runs with the bundled Debian loader.

## CUDA-backed shared buffers

With `tide-wayland --mapped`, CUDA writes RGBA directly into the
two shared mappings. The compositor must offer `WL_SHM_FORMAT_ABGR8888`.
An acquired mapping carries a slot and a lease number. The presenter
only commits the current lease, then waits for release before reusing
that slot. It keeps the addresses stable until the application finishes
and unregisters them. The default XRGB path remains available without
host registration. See [the CUDA example](../cuda/tide/README.md#write-cuda-pixels-into-the-shared-buffer).

## Send CUDA pixels over DMA-BUF

The optional [`make tide-dmabuf` target](../cuda/tide/README.md#share-the-pixel-plane-with-weston-over-dma-buf)
builds a separate `tide-wayland-dmabuf` executable. Pass
`--wayland --dmabuf` for two linear ABGR8888 planes exported by the
Tegra NvMap interface. The client binds version 3 of linux-dmabuf,
waits for the modifier list and uses asynchronous buffer creation.
A Wayland frame callback controls pacing. The buffer release determines
when the producer may write that slot again. To inspect the exchange,
set `WAYLAND_DEBUG=1` for a short run.

## Shared pool resize check

Compile the standalone client with a Linux C compiler.

    cc -std=c11 -O2 -Wall -Wextra -Werror pool-resize.c -o pool-resize
    ./pool-resize

This exercises the file mapping operation used by libwayland when a client grows a shared pool. The test keeps a peer alias, closes the original descriptor and forces the kernel to move a nonzero-offset mapping. It then shrinks and grows the mapping in place, verifying both aliases and the adjacent page. It requires no GPU or compositor.
