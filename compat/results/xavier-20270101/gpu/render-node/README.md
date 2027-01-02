# Xavier Nouveau render node and first NVK enumeration · January 2, 2027

On physical boot 106, the Debian arm64 NVK driver from Mesa
`25.0.7-2+deb13u1` enumerated `GV11B Tegra (NVK GV11B)` and selected
graphics queue family 0. The candidate reported the NVK driver ID (24),
Vulkan API version 1.3.305 and NVIDIA vendor ID `0x10de`. The same run
stopped at `vkCreateDevice` with `VkResult -1`
(`VK_ERROR_OUT_OF_HOST_MEMORY`). The kernel trace shows a second simultaneous
channel allocation returning `EBUSY` after three successful buffer
allocations and bindings. The application never submitted its triangle.

| Physical boot | Source revision | Result |
| --- | --- | --- |
| [105](board-105.txt) | `562b611` | libdrm found one platform device at `/dev/dri/renderD128` with compatible `nvidia,gv11b`. Opening it returned `ENXIO`. NVK enumeration returned `VkResult -3` (`VK_ERROR_INITIALIZATION_FAILED`). |
| [106](board-106.txt) | `f78c56b` | NVK enumerated GV11B. The standalone discovery, GEM buffers and sparse VM bindings checks all exited 0. The full Nouveau check stopped at its first `NOUVEAU_EXEC` with `EOPNOTSUPP` and exited 1. |

The two boots used the same [NVK probe and Debian runtime bundle](../../../../xavier/nvk/README.md).
The loader used the single Nouveau ICD. The standalone
[render-check](../../../../xavier/render/README.md) executable was built with
`aarch64-linux-gnu-gcc-14` against glibc and run with the bundle's explicit
ARM64 loader. Its tested source snapshot predates the change that saves
`errno` before formatting the error message. The checks themselves are
unchanged. The recorded successes cover discovery, buffer lifetime and VM
bindings. Userspace pixel verification is still pending. The
[earlier kernel-only C397 clear](../clear/README.md) is a separate result.

```sh
python3 -B compat/results/xavier-20270101/gpu/render-node/check.py --git
```

The checker compares the selected lines and the two committed source tree
IDs. The excerpts give SHA-256 digests for the tested C source, both full
serial recordings and the boot 106 prefix ending with the first NVK
candidate. With access to the original boot directories, use
`--raw BOOT105 BOOT106` to verify the digests and exact excerpt order against
the originals.
