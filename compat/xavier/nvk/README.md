# Xavier offscreen NVK triangle

[The first three physical runs](../../results/xavier-20270101/gpu/nvk/README.md)
passed on the Jetson AGX Xavier with Keruba at `97ff3a9`. All three
images matched the software reference byte for byte.

`nvk-triangle` selects a graphics queue on an NVIDIA integrated or discrete GPU that reports the Vulkan driver ID `VK_DRIVER_ID_MESA_NVK`. It prints the loader's device name, vendor and device IDs, device type, Vulkan API version, driver ID, driver name and driver information. The default mode exits with an error if it cannot select that GPU. [Vulkan driver properties](https://docs.vulkan.org/refpages/latest/refpages/source/VkPhysicalDeviceDriverProperties.html) · [Vulkan driver IDs](https://docs.vulkan.org/refpages/latest/refpages/source/VkDriverId.html)

## Build

On Debian 13 arm64, use a C compiler, Make, `libvulkan-dev` and `glslc`. Run from this directory.

```sh
make
./build/nvk-triangle --ppm /tmp/nvk-triangle.ppm
```

The Debian amd64 cross-build needs the arm64 cross compiler, libc development sysroot and arm64 Vulkan loader development files.

```sh
make OUT=build-arm64 CC=aarch64-linux-gnu-gcc
```

The host `glslc` generates two C include files from the original GLSL and targets Vulkan 1.0 SPIR-V. The C compiler embeds both shaders in the executable. `GLSLC`, `CPPFLAGS` and `LDFLAGS` can select another host shader compiler or point at a separate target sysroot. On the target, the executable needs the arm64 Vulkan loader, Mesa NVK ICD and its runtime dependencies, and access to the GPU render node. `--ppm PATH` is optional and writes a 64 × 64 binary RGB PPM from the mapped readback image.

## Memory types

The probe prints each Vulkan memory heap and its memory types before
creating the logical device. Compare the `local` flag on both. On
Xavier Mesa 25.0.7 reports one local heap and a single host-visible
memory type without the device-local property. The triangle prefers
device-local image storage and can also use that shared memory type.
See [the first physical results](../../results/xavier-20270101/gpu/nvk/README.md)
for the original output before these extra diagnostics.

## Expected result

The vertex shader generates one triangle. The fragment shader shades alternating eight-pixel warm and cool squares using the fragment coordinate. Vulkan clears an RGBA8 attachment, draws the triangle, and copies the image to a host-visible buffer. The program waits up to ten seconds on the submission fence before it reads pixels.

The CPU checks all 4,096 pixel centers. The triangle covers 864, and 3,232 retain the clear color. Each row has 16 guard bytes, with 64 additional bytes before and after the rows. All 1,152 guards must retain `0xa5`. The program prints five sampled pixels, the two expected region sizes, and its observed pixel and guard mismatch counts. A successful hardware run must include both lines below.

```text
triangle_pixels=864 clear_pixels=3232 pixel_mismatches=0 guard_bytes=1152 guard_errors=0
NVIDIA_NVK_HARDWARE PASS
```

The expected PPM SHA-256 is `986325734f2bb044f62f6254221edad20103bb720d2efa8cf40dd68be12d16bb`.

## Software reference

On a machine with Mesa llvmpipe available, select the reference explicitly.

```sh
./build/nvk-triangle --reference-llvmpipe --ppm /tmp/reference.ppm
```

This mode requires a CPU device with the Mesa llvmpipe driver ID and labels its result `SOFTWARE_REFERENCE_ONLY`. It exercises both shaders, the graphics pipeline and readback entirely on the reference device.

## Using the Debian driver from Alpine

From a Debian host with the tools listed in [bundle.py](bundle.py), use
a fresh work directory. Supply the arm64 executable produced above.

```sh
python3 bundle.py --triangle build-arm64/nvk-triangle --work /tmp/nvk-work
cd /tmp/nvk-work
sha256sum -c SHA256SUMS
```

The helper verifies Debian's signed release metadata and package hashes.
It packages the arm64 dynamic loader, the test executable and the shared
libraries needed to load NVK. It adjusts the driver path in the sole ICD
manifest to point under `/opt/nvk`. Keep the archive local. The Debian
updates in the bundle can change over time. Retain `provenance.json`,
`FILES.sha256` and `SHA256SUMS` alongside the test results.

Transfer `nvk-runtime.tgz` to the guest and extract into an empty temporary
`/opt`. Mesa 25.0.7 requires its experimental Tegra opt-in on this kit.

```sh
tar -xzf nvk-runtime.tgz -C /
VK_DRIVER_FILES=/opt/nvk/nouveau_icd.json NVK_I_WANT_A_BROKEN_VULKAN_DRIVER=1 \
    /opt/nvk/lib/ld-linux-aarch64.so.1 --inhibit-cache --library-path /opt/nvk/lib \
    /opt/nvk/bin/nvk-triangle --ppm /opt/triangle.ppm
sha256sum /opt/triangle.ppm
```

[Boot 104](../../results/xavier-20270101/gpu/clear/board-104.txt)
records the initial device enumeration failure before render-node support.
The expected image digest above comes from llvmpipe.
