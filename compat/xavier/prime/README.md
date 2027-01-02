# Xavier PRIME sharing probe

`prime-check` exercises the real DRM endpoints on Xavier using a fresh allocation for each test. The KMS path allocates a 1920 × 1080, 32-bit dumb buffer on `/dev/dri/card0`. It uses the returned pitch and size and keeps the buffer offscreen. The render path creates a three-page linear, CPU-mappable GART BO on `/dev/dri/renderD128`. Both paths import the exported dma-buf through an independent Nouveau open file description. Each render open initializes the upper half of its 40-bit VA space with Nouveau VM_INIT before creating or importing objects.

## Run

Extract `prime-check.tgz` on the guest alongside the Debian arm64 NVK runtime. With no option the probe runs both tests. These two commands isolate failures.

```sh
tar -C / -xzf prime-check.tgz
/opt/nvk/lib/ld-linux-aarch64.so.1 --inhibit-cache --library-path /opt/nvk/lib /opt/prime/bin/prime-check --kms-to-render
/opt/nvk/lib/ld-linux-aarch64.so.1 --inhibit-cache --library-path /opt/nvk/lib /opt/prime/bin/prime-check --render-to-render
```

Each run prints the actual DRM driver names, PRIME capabilities, GEM placement, tiling, mmap cookies and per-phase byte counts. It validates a different pattern in each direction over the entire allocation. Final success requires zero mismatches, a successful fd-only reimport and a successful read from the final surviving VMA. The checks cover CPU-visible aliasing and object lifetime. GPU execution, presentation and Wayland socket descriptor passing require their own acceptance runs.

## Object lifetime

* Repeated import into one DRM file description returns the same live handle and requires a single GEM_CLOSE. Different DRM file descriptions have independent handle namespaces, so the same numeric value can validly occur on both. [DRM PRIME and GEM_CLOSE](https://docs.kernel.org/gpu/drm-uapi.html#drm-ioctl-prime-fd-to-handle)
* An exported dma-buf keeps its allocation alive after the exporting handle, both DRM file descriptions and their VMAs are gone. The probe reimports the surviving fd, closes that fd, then checks the new GEM mapping. It finally closes the importing handle and DRM fd and reads the last live VMA. [DMA-BUF shared objects](https://docs.kernel.org/driver-api/dma-buf.html)
* DMA-BUF export requests read/write access and atomic close-on-exec. The probe checks both descriptor properties and the documented seek contract. Zero-offset SEEK_END returns the allocation size, zero-offset SEEK_SET rewinds, and SEEK_CUR returns EINVAL. [DMA-BUF userspace interface](https://docs.kernel.org/driver-api/dma-buf.html#userspace-interface-notes)

## Build

Use a Linux arm64 compiler and the DRM UAPI headers provided with Mesa 26.1.6. A Debian arm64 host can use `cc` in place of the cross compiler. The executable links only to glibc and the arm64 loader. The original Mesa source headers were used for the staged cross-build. QEMU validated the executable and its command-line interface using the guest loader and libraries.

```sh
aarch64-linux-gnu-gcc -std=c11 -Wall -Wextra -Wpedantic -Werror -O2 \
  -isystem /path/to/mesa-26.1.6/include/drm-uapi prime.c -o prime-check
```
