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
