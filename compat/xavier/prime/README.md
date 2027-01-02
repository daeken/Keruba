# Xavier PRIME sharing probe

`prime-check` exercises the real DRM endpoints on Xavier using a fresh allocation for each test. The KMS path allocates a 1920 × 1080, 32-bit dumb buffer on `/dev/dri/card0`. It uses the returned pitch and size and keeps the buffer offscreen. The render path creates a three-page linear, CPU-mappable GART BO on `/dev/dri/renderD128`. Both paths import the exported dma-buf through an independent Nouveau open file description. Each render open initializes the upper half of its 40-bit VA space with Nouveau VM_INIT before creating or importing objects.

## Run

Extract `prime-check.tgz` on the guest alongside the Debian arm64 NVK runtime. With no option the probe runs the two original boot 114 cases. These commands isolate failures.

```sh
tar -C / -xzf prime-check.tgz
/opt/nvk/lib/ld-linux-aarch64.so.1 --inhibit-cache --library-path /opt/nvk/lib /opt/prime/bin/prime-check --kms-to-render
/opt/nvk/lib/ld-linux-aarch64.so.1 --inhibit-cache --library-path /opt/nvk/lib /opt/prime/bin/prime-check --render-to-render
```

Each original case prints the actual DRM driver names, PRIME capabilities, GEM placement, tiling, mmap cookies and per-phase byte counts. It validates a different pattern in each direction over the entire allocation. Final success requires zero mismatches, a successful fd-only reimport and a successful read from the final surviving VMA.

## Cross-process dma-buf test

Build the current source for the additional mode and run it explicitly.

```sh
/opt/nvk/lib/ld-linux-aarch64.so.1 --inhibit-cache --library-path /opt/nvk/lib /opt/prime/bin/prime-check --dma-buf
```

The receiver forks before the sender opens a DRM device. The sender exports a fresh BO, duplicates the dma-buf with `F_DUPFD_CLOEXEC`, closes the original fd and GEM owner, and writes a pattern through a shared mapping of the duplicate. It sends the duplicate over an AF_UNIX stream with `SCM_RIGHTS`, then closes it and its socket. The receiver checks `MSG_CMSG_CLOEXEC` and waits for socket EOF before reading any data.

The test runs KMS→Nouveau and Nouveau→KMS. In each direction, the receiver maps the dma-buf directly, imports it twice into a fresh DRM file description, checks handle reuse and re-exports it. The two dma-buf mappings must see each other's writes across the entire allocation. CPU access through these mappings uses matching `DMA_BUF_IOCTL_SYNC` START and END operations. The receiver also checks the Nouveau GEM mapping in the first direction. In the second it checks the KMS alias if the driver supports `MODE_MAP_DUMB` on imported GEM objects. The line `imported_kms_map_dumb=pass` confirms that extra alias. An unsupported imported-handle mapping is reported separately, and PRIME import, re-export and both dma-buf mappings must still succeed. [Linux dma-buf CPU access](https://docs.kernel.org/driver-api/dma-buf.html#cpu-access-to-dma-buffer-objects)

For each direction the receiver exports a completed read/write sync_file, checks close-on-exec and polls for readability, imports that fence through the re-exported dma-buf, closes the fence fd, then exports and checks a fresh fence. This case covers completed producers and CPU-visible data. Pending GPU fences, display presentation and Wayland protocol exchanges require separate tests. Both directional `PASS dma-buf` lines and a zero process exit status indicate completion. [Linux dma-buf UAPI](https://git.kernel.org/pub/scm/linux/kernel/git/torvalds/linux.git/tree/include/uapi/linux/dma-buf.h?h=v6.12)

## Object lifetime

* Repeated import into one DRM file description returns the same live handle and requires a single GEM_CLOSE. Different DRM file descriptions have independent handle namespaces, so the same numeric value can validly occur on both. [DRM PRIME and GEM_CLOSE](https://docs.kernel.org/gpu/drm-uapi.html#drm-ioctl-prime-fd-to-handle)
* An exported dma-buf keeps its allocation alive after the exporting handle, both DRM file descriptions and their VMAs are gone. The probe reimports the surviving fd, closes that fd, then checks the new GEM mapping. It finally closes the importing handle and DRM fd and reads the last live VMA. [DMA-BUF shared objects](https://docs.kernel.org/driver-api/dma-buf.html)
* DMA-BUF export requests read/write access and atomic close-on-exec. The probe checks both descriptor properties and the documented seek contract. Zero-offset SEEK_END returns the allocation size, zero-offset SEEK_SET rewinds, and SEEK_CUR returns EINVAL. [DMA-BUF userspace interface](https://docs.kernel.org/driver-api/dma-buf.html#userspace-interface-notes)

## Build

Use a Linux arm64 compiler, the DRM UAPI headers provided with Mesa 26.1.6, and Linux headers exposing the dma-buf sync_file ioctls. A Debian arm64 host can use `cc` in place of the cross compiler. The executable links only to glibc and the arm64 loader. The original two-case binary was checked with QEMU. On January 2, 2027, all three modes passed on the physical Xavier under Keruba `d106bfa` (Boot 114). Both transfers over a Unix socket preserved the complete data after the sender closed its handles. The receiver also mapped the imported KMS handle and completed both sync-file round trips.

```sh
aarch64-linux-gnu-gcc -std=c11 -Wall -Wextra -Wpedantic -Werror -O2 \
  -isystem /path/to/mesa-26.1.6/include/drm-uapi prime.c -o prime-check
```
