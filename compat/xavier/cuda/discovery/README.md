# Jetson Linux R32.6.1 discovery ABI reference

This is a small probe for the NVIDIA kernel interfaces used during
CUDA 10.2 device discovery on Jetson AGX Xavier. It opens
`/dev/nvhost-ctrl-gpu`, `/dev/nvhost-ctrl` and `/dev/nvmap` read-only.
It reports GPU identity, graphics and compute classes, topology, ZCull,
engine runlists, clock data, Host1x capabilities and NvMap heap sizes
in line-oriented key/value records.

Use `--abi` for a device-independent inventory of the ioctl words,
directions and structure sizes. The probe queries `NUM_VSMS` before
`VSMS_MAPPING` to size the result. Its inventory marks
`ALLOC_AS` and `POLL_FD_CREATE` as excluded because those calls create
kernel objects. The client has no CUDA library or SDK dependency.

## Published headers and build

Use the `L4T Driver Package (BSP) Sources` from the
[NVIDIA R32.6.1 release](https://developer.nvidia.com/embedded/linux-tegra-r3261).
The exact three public NVIDIA headers are also available individually in
these pinned source mirrors, so no full BSP download is needed.

| Header | NVIDIA source path and mirror revision | SHA-256 |
| --- | --- | --- |
| `nvgpu.h` | [linux-nvgpu/include/uapi/linux/nvgpu.h](https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/include/uapi/linux/nvgpu.h) · `2c441a83d44857b71a599acfe76395942ea936bf` | `25a1986412a9dbbd770bf5e2035890701e731f79d10ebc14e05724926237254a` |
| `nvhost_ioctl.h` | [nvidia/include/uapi/linux/nvhost_ioctl.h](https://github.com/OE4T/linux-tegra-4.9/blob/24bb9fd5cc76d7358a2082cf8b8ad9753c5bd98f/nvidia/include/uapi/linux/nvhost_ioctl.h) · `24bb9fd5cc76d7358a2082cf8b8ad9753c5bd98f` | `3e1d1c2b6e00b23c6e0ad2706e6e8711042d69100e4e599d1d964ce9c104fe8d` |
| `nvmap.h` | [nvidia/include/uapi/linux/nvmap.h](https://github.com/OE4T/linux-tegra-4.9/blob/24bb9fd5cc76d7358a2082cf8b8ad9753c5bd98f/nvidia/include/uapi/linux/nvmap.h) · `24bb9fd5cc76d7358a2082cf8b8ad9753c5bd98f` | `388d30ae7a88c7f519c5d66d714e55d542958a6bbe14bf6a264d1cc0d916fd38` |

From the checkout on a Linux build host, stage these headers under a
local include root with a `linux/` subdirectory.

```sh
headers=$(mktemp -d)
mkdir "$headers/linux"
gpu=https://raw.githubusercontent.com/OE4T/linux-nvgpu/2c441a83d44857b71a599acfe76395942ea936bf/include/uapi/linux
soc=https://raw.githubusercontent.com/OE4T/linux-tegra-4.9/24bb9fd5cc76d7358a2082cf8b8ad9753c5bd98f/nvidia/include/uapi/linux
curl -fsSL "$gpu/nvgpu.h" -o "$headers/linux/nvgpu.h"
curl -fsSL "$soc/nvhost_ioctl.h" -o "$headers/linux/nvhost_ioctl.h"
curl -fsSL "$soc/nvmap.h" -o "$headers/linux/nvmap.h"
aarch64-linux-gnu-gcc -std=c11 -O2 -Wall -Wextra -Werror -Wpedantic -static \
    -isystem "$headers" compat/xavier/cuda/discovery/nvgpu-discovery.c -o nvgpu-discovery
```

Run `./nvgpu-discovery --abi` to check the build, then run it without
arguments on the target with access to the three device nodes.
Exits are 0 for completed core discovery, 1 for a device or core
query error and 2 for invalid usage. Optional queries report
`status=unavailable` with the exact errno when the platform declines
them. Clock rates and free heap sizes can vary with operating conditions.
This probe stops at kernel discovery. Use the [CUDA Driver API probe](../README.md)
to validate context creation and kernel execution.
