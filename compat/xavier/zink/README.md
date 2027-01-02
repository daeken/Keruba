# Xavier offscreen GLES 3 acceptance test

The test renders a 192 × 128 lighthouse scene into an RGBA8 framebuffer using surfaceless EGL, Mesa Zink and Vulkan. The fragment shader computes the scene from integer pixel coordinates. A separate CPU oracle checks every color and alpha byte, all 14 palette regions, and the four-pixel border protected by the scissor. A successful run can save a top-first RGB PNG of the GPU readback.

On Keruba `b5a7b6e` the unmodified arm64 Mesa 26.1.6 driver ran this
program twice on the real GPU. EGL reported version 1.5 and OpenGL ES
reported 3.2. Both images matched the reference byte for byte. NVK
warns that this Tegra configuration is experimental.

## Run on Xavier

Extract the arm64 archive into the guest root and run the launcher on the guest with the functional Nouveau render device available.

```sh
tar -C / -xzf zink-runtime.tgz
/opt/zink/run --png /tmp/lighthouse.png
```

The launcher pins the Mesa EGL vendor, the Zink DRI frontend and the single Nouveau Vulkan ICD in the bundle. The executable checks for an OpenGL ES 3 context and a Zink renderer string identifying both GV11B and the Mesa NVK driver ID. It prints the EGL and GL identities before validating the image. Zink builds this renderer string from the Vulkan physical device name and driver ID. [Mesa 25.0.7 renderer identification](https://gitlab.freedesktop.org/mesa/mesa/-/blob/mesa-25.0.7/src/gallium/drivers/zink/zink_screen.c#L169-195)

A passing readback has 2,496 matching guard pixels, 709 moon pixels, 80 lamp pixels, 232 wave crests, zero errors and RGBA CRC32 `6127a990`. The hardware success line is `PASS GV11B_HARDWARE`.

## Build the Debian bundle

Use Python 3.11 or later, curl, gpgv with Debian's archive keyring, dpkg, dpkg-deb, readelf, tar, gzip and an arm64 GNU/Linux C compiler with its glibc development sysroot. Use a new work directory. The script fetches EGL, GLES and zlib development headers for the target, compiles the probe and packages the runtime.

```sh
python3 bundle.py --arch arm64 --cc aarch64-linux-gnu-gcc --work ./hardware
(cd hardware && sha256sum -c SHA256SUMS)
```

The default selects the tested Mesa 26.1.6 trixie backport.
To reproduce the earlier result, use a separate work directory
and `--mesa 25.0.7`. On this kit that version runs Vulkan directly
but returns `EGL_BAD_ALLOC` at Zink context creation. Its Vulkan
device reports a device-local heap with no device-local memory type.

The 26.1.6 profile selects exactly `26.1.6-1~bpo13+1` for Mesa, including GBM. Other libraries come from trixie, trixie-updates and trixie-security. Both profiles use the 2.4.124 libdrm family. NVK 26.1.6 exposes the integrated GPU's system-memory heap as device-local and offers cached and coherent host-visible memory types on that heap. [Mesa 26.1.6 NVK memory setup](https://gitlab.freedesktop.org/mesa/mesa/-/blob/mesa-26.1.6/src/nouveau/vulkan/nvk_physical_device.c#L1561-1584)

Each archive includes the Vulkan loader and Nouveau ICD for other arm64 clients. For example, to run the existing offscreen triangle executable with the selected archive's Vulkan stack, use the following guest command.

```sh
VK_DRIVER_FILES=/opt/zink/vulkan.json NVK_I_WANT_A_BROKEN_VULKAN_DRIVER=1 \
    /opt/zink/lib/ld-linux-aarch64.so.1 --inhibit-cache --library-path /opt/zink/lib \
    /opt/nvk/bin/nvk-triangle --ppm /tmp/nvk-triangle.ppm
```

The builder verifies each InRelease signature, its signed package and contents indexes, and the downloaded package hashes. It writes the package origins, release digests and ELF dependency graph to `provenance.json`, per-file hashes to `FILES.sha256` and the archive to `zink-runtime.tgz`. The archive has its own loader and libraries under `/opt/zink`. Debian's shared Gallium library brings in LLVM 19 and Z3 as runtime dependencies. Exact archive reproduction requires the same signed indexes, compiler and glibc sysroot.

## Software reference

To run the same GLES program through Zink and Debian's lavapipe ICD on an amd64 Linux host, build the separate reference archive and request reference mode explicitly.

```sh
python3 bundle.py --arch amd64 --reference --cc cc --work ./reference
reference/stage/opt/zink-reference/run --reference --png ./reference.png
```

Reference mode checks the Zink renderer for llvmpipe and its Vulkan driver ID. Its success line is `PASS SOFTWARE_REFERENCE`. The per-pixel oracle is identical in both modes.
