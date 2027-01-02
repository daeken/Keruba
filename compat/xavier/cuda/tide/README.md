# Tide on the Jetson AGX Xavier

Tide draws a rotating trefoil above a tidal inlet. A Volta thread casts
one ray per pixel. A second march samples the knot reflected in the
water. The shader draws the small Keruba signature too. Each frame has
960 × 540 pixels. The animation repeats every 120 frames.

## Build

Compile [tide.cu](tide.cu) with Clang's CUDA frontend and NVPTX backend.
We used Homebrew LLVM 16.0.6 on an Apple Silicon Mac. It emits PTX 6.1
for the board's `sm_72` target. The code uses Clang's device builtins,
so this build runs without a CUDA toolkit.

```sh
clang++ --cuda-device-only -x cuda --cuda-gpu-arch=sm_72 \
    -nocudainc -nocudalib -std=c++14 -O3 -Werror -Wall -Wextra \
    -ffp-contract=fast -fno-math-errno -S tide.cu -o tide.ptx
```

Build the [host](tide.c) on the Xavier's Ubuntu installation so the
executable uses the same glibc as the [CUDA libraries](../README.md#first-cuda-kernel-execution).
It loads the CUDA Driver API at runtime.

```sh
gcc -std=c11 -Wall -Wextra -Werror -Wpedantic -O2 tide.c -o tide -ldl
```

## Run

Keep the board's glibc loader, CUDA driver, PTX compiler and dependencies
in the same private installation used by the vector test. Copy `tide`
and `tide.ptx` to `/opt`. On the Keruba GPU image, in the Alpine shell,
define the following function.

```sh
tide() {
    lib=/opt/cuda/lib
    CUDA_CACHE_DISABLE=1 "$lib/ld-linux-aarch64.so.1" --inhibit-cache \
        --library-path "$lib" /opt/tide --library "$lib/libcuda.so.1" \
        --ptx /opt/tide.ptx "$@"
}
tide --frames 1 --output /opt/first.rgba
tide --frames 240 --verify-loop --output /dev/null
```

Each launch clears alpha and places guard words before and after the
GPU output. After synchronization, the host checks every alpha byte,
the guard words and color variation. `--verify-loop` retains the first
120 frames in RAM, about 237 MiB. The 120 phases must be distinct and
every repeated phase must match the original byte for byte. `--start`
selects the first phase. The program writes status lines to standard
error and raw little-endian RGBA pixels to standard output by default.
Use `--output` for a file. The elapsed time includes copies, validation
and output. It excludes context creation and compilation.

With [native Weston](../../weston/README.md) running, install the
[Wayland client](../../wayland-client/README.md) and run in the same
Alpine shell.

```sh
export XDG_RUNTIME_DIR=/opt/xdg WAYLAND_DISPLAY=wayland-0
set -o pipefail
tide --frames 240 --verify-loop 2>tide.log |
    ORBIT_VULKAN=26 /opt/wl-client/run --rgba-stdin --frames 240 --hold-ms 1000
grep '^PASS tide ' tide.log
```

The producer uses NVIDIA's driver. The client reads exact frames from
the pipe, converts them into shared Wayland buffers and waits for frame
callbacks. Weston composites those buffers with Mesa. This path keeps
the two sets of runtime libraries in separate processes and copies
pixels through system RAM.

## Explore Tide on the Xavier

In a fresh [Keruba Display](../../display/README.md) session with the
interactive client staged, select **Explore Tide** before typing or
clicking in the video. Tide asks Sway for the full screen. To launch
it again from a guest terminal use `sh /run/board/play-tide`. To
repeat the original 240-frame DMA-BUF test with the same executable
and PTX module, run `sh /run/board/play-tide --check`.

| Action | Mouse | Keyboard |
| --- | --- | --- |
| Turn the trefoil | Drag with the left button | Arrow keys |
| Zoom between 70% and 180% | Vertical wheel | + or − |
| Pause or resume | Middle click | Space |
| Reset rotation and zoom | Right click | R |
| Return to the terminal | | Escape |

A drag freezes the animation until release. The amber bars mark a
drag. Mint bars mean paused. A paused view stays paused after reset.
The display controller translates clicks and wheel ticks into Wayland
events. The CUDA client gets its pointer and keyboard events from
the seat on its own surface. It uses the configured logical window
size for drag distances even though the CUDA plane stays 960 × 540.

The `tide_interactive` entry point in [tide.cu](tide.cu) takes a rotation
in milliradians on two axes, a zoom percentage and a state for the
pause indicator. Both the eye ray and its reflection use the rotation.
The inverse rotates the surface normals for lighting. The original
`tide` entry point takes only the pixel address and phase as before.

While paused, the host waits for input or a resize between frames.
It keeps a copy of the first unmodified paused view. After a changed
view and a reset on the same phase, it compares all 2,073,600 RGBA
bytes with that reference. See the `view_reset` line in the log named
by the launcher. Normal frame checks still run on every CUDA launch.

### Build and run the interactive client

Use the PTX build above and the [DMA-BUF build](#share-the-pixel-plane-with-weston-over-dma-buf)
below. On a host with the older version 3 protocol XML, pass
`LINUX_DMABUF=/usr/share/wayland-protocols/unstable/linux-dmabuf/linux-dmabuf-unstable-v1.xml`
to make. The control tests need Linux input headers and a C compiler.
Run these commands from the root of the repository.

```sh
make -C compat/xavier/wayland-client check-controls
compat/xavier/wayland-client/build/tide-wayland-dmabuf \
    --library /path/to/libcuda.so.1 --ptx /path/to/tide.ptx \
    --wayland --dmabuf --interactive --frames 120000
```

The frame count bounds the number of launches. The session also has a
wall-clock limit. Interactive mode requires direct Wayland buffers
(`--mapped` or `--dmabuf`) and its own input handling. It excludes
the client-side titlebar and deterministic loop verification. The
[launcher](play-tide) uses the existing glibc loader in the guest
and the board's private CUDA installation.

## Present directly to Wayland

Build the host and the shared xdg-shell presenter together on Linux with
Wayland client headers, wayland-scanner and wayland-protocols installed.

```sh
make -C ../../wayland-client tide
../../wayland-client/build/tide-wayland --library /path/to/libcuda.so.1 \
    --ptx tide.ptx --wayland --frames 240 --verify-loop
```

Use one consistent glibc runtime for this executable and all its
dependencies. The Xavier test combined Debian trixie's AArch64 glibc,
libwayland-client and libffi with the board's R32.6.1 NVIDIA libraries.
The CUDA driver and PTX compiler still come from the board. This build
requires no Vulkan headers, loader or shaders.

The presenter reads each verified 960 × 540 RGBA image from host memory
and submits a sealed shared buffer. It waits for the compositor's frame
callback before the next commit and only reuses a buffer after release.
The timer in `PASS tide` starts after window setup and ends after the
last submit. The window's separate elapsed time includes configuration
and the last frame callback. Keep the pipe variant above for applications
that use two separate library environments.

## Write CUDA pixels into the shared buffer

On Linux, add `--mapped` to either the offscreen or Wayland command.

```sh
../../wayland-client/build/tide-wayland --library /path/to/libcuda.so.1 \
    --ptx tide.ptx --wayland --mapped --frames 240 --verify-loop
```

This mode needs host memory registration and mapped access on the
CUDA device. It uses `cuMemHostRegister` and
`cuMemHostGetDevicePointer` on a size-sealed, writable shared memfd.
The original file descriptor can close after mmap. The registered
pages stay live until the CUDA host unregisters each buffer during
cleanup. Registration failure stops the run.

With Wayland, the presenter requires ABGR8888. On this little-endian
device its bytes are exactly the RGBA that the CUDA kernel produces.
Each of the two 2,076,672-byte mappings has a 16-byte prefix before
the first pixel and room for a suffix guard. The host registers each
slot on first use. The CUDA kernel writes the pixel area, the client
synchronizes and checks the results, then commits the same slot.
It can only draw there again after `wl_buffer.release`. With
`wp_viewporter`, the mapped and DMA-BUF paths fit the largest
whole-pixel 16∶9 rectangle inside each suggested tile. Only the
destination changes. The two CUDA registrations stay at 960 × 540.
A tile smaller than 16 × 9 or a non-native size without the protocol
reports `ENOTSUP`. The optional desktop titlebar keeps its fixed size.

The mapped path removes the client’s CUDA upload, readback and
RGBA-to-XRGB copy. It still clears alpha, checks all pixels on the CPU
and optionally retains one loop to compare against the second. Weston
still uploads the `wl_shm` buffer for composition. The compositor and
the display driver can each make additional copies.

## Open a desktop window

Add `--desktop` to a `--wayland` command with the
[Weston desktop](../../weston/README.md#windowed-desktop).
Tide draws its title bar on a separate shared-memory surface.
On a pointer-enabled seat the bar requests a move on a left press
and accepts a close on the × button. The scene stays at 960×540
with its existing pixel format, verification, and transport. A close
before the requested frame count ends the program without a completed-run
PASS. The bundled Weston launcher starts kiosk shell by default, so use
a desktop-shell Weston session for this option.

## Share the pixel plane with Weston over DMA-BUF

The optional `tide-dmabuf` build also needs the public R32.6.1
[`linux/nvmap.h` header](../discovery/README.md#published-headers-and-build)
and the stable linux-dmabuf XML from wayland-protocols. From the
repository root, use an absolute path for the include directory.

```sh
headers="$PWD/target/bootstrap/session70/cuda-discovery-headers"
make -C compat/xavier/wayland-client tide-dmabuf CPPFLAGS="-isystem $headers"
compat/xavier/wayland-client/build/tide-wayland-dmabuf \
    --library /path/to/libcuda.so.1 --ptx /path/to/tide.ptx \
    --wayland --dmabuf --frames 240 --verify-loop
```

Each of the two slots is a size-sealed shared memfd. The CUDA driver
registers the whole 2,080,768-byte mapping. `NVMAP_IOC_FROM_VA` also
exports the page-aligned 2,076,672-byte subrange starting at the first
pixel as a dma-buf. This leaves a full prefix page for the CUDA guard.
A 960 × 540 ABGR8888 plane begins at offset zero in the exported file
with a 3,840-byte row pitch. Weston imports it through the
[linux-dmabuf protocol](https://gitlab.freedesktop.org/wayland/wayland-protocols/-/blob/main/stable/linux-dmabuf/linux-dmabuf-v1.xml).
The client requires an advertised linear modifier and waits for both
imports to succeed. It exits on failure. `--dmabuf` selects mapped
CUDA access itself and cannot be combined with `--mapped`.

The host synchronizes CUDA before commit. It waits for a release
before rendering into that slot again. At shutdown it destroys the
surface while keeping both buffers alive so Weston can release its
last reference. Only then does it unregister the mappings. The same
binary can also run the default and `--mapped` paths.

This mode removes the client’s readback and color copy, and avoids
Weston’s `wl_shm` texture upload. The test still validates the pixels
on the CPU. Weston composites on the GPU. Keruba still stages and
converts the output before updating the firmware display buffer.
