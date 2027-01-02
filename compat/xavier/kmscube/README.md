# Debian kmscube on Xavier

This add-on runs Debian trixie's unchanged arm64 `kmscube` executable, version `0.0.0~git20210103-1+b3`, using the Mesa 26.1.6 Zink/NVK runtime already installed in `/opt/zink`. It contains the executable, its additional shared libraries and a hardware acceptance launcher. The smooth cube uses no video decoder. [Debian package source](https://sources.debian.org/src/kmscube/0.0.0~git20210103-1/)

## Run on the guest

Use a quiet terminal for stdin. The program watches fd 0 for interruption on each frame, so a readable EOF from `/dev/null` or a closed pipe ends the run early. Start with the display connection active and no other owner of the modeset device.

```sh
tar -C / -xzf kmscube-addon.tgz
/opt/kmsc/run
KMSCUBE_FRAMES=419 /opt/kmsc/run
```

The add-on includes the Debian Mesa 26 GBM plugin `/opt/kmsc/gbm/dri_gbm.so` and the packaged Tegra, Nouveau and Zink DRI loader aliases. Its launcher sets `GBM_BACKENDS_PATH` before opening card0. The stock GBM library opens this module at runtime, so checking only the executable’s ELF dependencies misses it. Boot 111 exposed this omission in the first add-on. [GBM module loading](https://gitlab.freedesktop.org/mesa/mesa/-/blob/mesa-26.1.6/src/gbm/main/backend.c#L104-165)

The default launcher passes `-D /dev/dri/card0 -f XR24 -m 0 -c 61` to the original binary. It uses the legacy modeset/flip interface, a linear XRGB8888 GBM window surface and Mesa's `kmsro` winsys. It selects the GLVND Mesa vendor and the bundled Nouveau Vulkan ICD. It prints the application's output after exit. A pass requires an exit status of zero, the Zink renderer string containing `NVK GV11B` and `(MESA_NVK)`, and a final count matching the requested number of measured frames (60 by default). Kmscube excludes the first frame from its measurement. The success line is `PASS GV11B_HARDWARE_KMSCUBE`. Visual confirmation is the smooth shaded cube rotating on the physical HDMI output. [Frame loop and event handling](https://sources.debian.org/src/kmscube/0.0.0~git20210103-1/drm-legacy.c/#L43)

## The split-device path

Kmscube uses its card fd for GBM and DRM mode operations. It has no second command-line argument for a render node. The launcher uses `MESA_LOADER_DRIVER_OVERRIDE=kmsro`. Mesa discovers a compatible render node on the platform bus and its kmsro winsys constructs a Zink screen using the render fd and a separate display fd. With an independent display-only card, forcing `zink` directly would ask Zink to find a render sibling of that card. The separate render node needs its own real Nouveau platform identity. [Gallium device selection](https://gitlab.freedesktop.org/mesa/mesa/-/blob/mesa-26.1.6/src/gallium/auxiliary/pipe-loader/pipe_loader_drm.c#L348-425) · [Render-node enumeration](https://gitlab.freedesktop.org/mesa/mesa/-/blob/mesa-26.1.6/src/loader/loader.c#L230-284) · [Kmsro Zink constructor](https://gitlab.freedesktop.org/mesa/mesa/-/blob/mesa-26.1.6/src/gallium/winsys/kmsro/drm/kmsro_drm_winsys.c#L56-143) · [Zink DRM requirements](https://gitlab.freedesktop.org/mesa/mesa/-/blob/mesa-26.1.6/src/gallium/drivers/zink/zink_screen.c#L3854-3922)

The following operations are required for direct presentation.

1. **Discover devices.** Expose the independent HDMI primary node and the GV11B render node with the appropriate device IDs, DRM version strings, platform bus/device information and render-node sysfs links used by libdrm. Duplication of the KMS fd must preserve the same open file and GEM handle space. Zink matches the physical device to the render node's DRM major/minor. The Vulkan device needs external memory fd and DRM format modifier support.
2. **Share the KMS allocation.** For a scanout surface, Zink asks kmsro for a linear buffer on the display device. The helper issues `MODE_CREATE_DUMB` followed by `PRIME_HANDLE_TO_FD` with read/write and close-on-exec. Preserve dumb pitch, byte length and page backing across export. Report the implemented PRIME export capability. [Kmsro dumb export](https://gitlab.freedesktop.org/mesa/mesa/-/blob/mesa-26.1.6/src/gallium/auxiliary/renderonly/renderonly.c#L57-115) · [Zink linear scanout allocation](https://gitlab.freedesktop.org/mesa/mesa/-/blob/mesa-26.1.6/src/gallium/drivers/zink/zink_resource.c#L1623-1665)
3. **Render into those pages.** NVK imports the dma-buf through `PRIME_FD_TO_HANDLE` on the render fd and issues Nouveau `GEM_INFO`. Support truthful size, shared system-memory placement and linear tiling metadata. Allow ordinary VM_BIND and GPU writes against this imported object. Repeated import of the same dma-buf into one open must return the same live GEM identity. Closing a GEM handle or dma-buf fd must respect outstanding mappings, framebuffer and scanout references. The Vulkan memory-property query can itself temporarily import and release the dma-buf before image binding. [NVK fd property query](https://gitlab.freedesktop.org/mesa/mesa/-/blob/mesa-26.1.6/src/nouveau/vulkan/nvk_device_memory.c#L69-118) · [Nouveau import](https://gitlab.freedesktop.org/mesa/mesa/-/blob/mesa-26.1.6/src/nouveau/winsys/nouveau_bo.c#L166-219)
4. **Present completed rendering.** Zink's render-only resource returns the original KMS handle for the scanout. The application registers it with `MODE_ADDFB2`, sets the selected mode/connector/CRTC, then queues `MODE_PAGE_FLIP` with the event flag. GPU writes must be visible to display before the new buffer is scanned out. Deliver each completed flip event through a readable DRM fd with the original 64-bit user data. The previous scanout must stay pinned until the display releases it. At 1920 × 1080 the linear window uses a 7680-byte pitch and 8,294,400 bytes per buffer. [Kmscube framebuffer registration](https://sources.debian.org/src/kmscube/0.0.0~git20210103-1/drm-common.c/#L62) · [Legacy presentation](https://sources.debian.org/src/kmscube/0.0.0~git20210103-1/drm-legacy.c/#L49)

At inspection the Keruba KMS control path supported dumb allocations, ADDFB2, legacy modesetting and flip events. Its capability response reported zero for PRIME and its ioctl table lacked the export/import commands. Sharing actual pinned pages across the two DRM opens is the first missing data path. An offscreen Vulkan or GLES pass only validates rendering; the acceptance line also requires the real KMS events. The test has no simplified DRM shim.

## Reproduce the add-on

Use an existing verified arm64 Mesa 26.1.6 Zink bundle **build directory**, with `stage/opt/zink`, `FILES.sha256` and `provenance.json`. Run from this directory with Python 3.11+, the Debian archive keyring, curl, gpgv, dpkg, dpkg-deb, readelf, GNU tar and gzip.

```sh
python3 bundle.py --work ./hardware --zink-work /absolute/path/to/zink-26-build
(cd hardware && sha256sum -c SHA256SUMS)
```

The script reuses the signed trixie repository verification in the sibling Zink builder, verifies package SHA-256 values and copies the stock executable from its package. It resolves ELF dependencies against the verified base and adds each remaining library under `/opt/kmsc/lib`. The output includes a dependency graph, package provenance, per-file hashes and a timestamp-normalized archive.
