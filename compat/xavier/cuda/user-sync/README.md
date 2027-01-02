# Xavier R32.6.1 channel user syncpoint

`user-sync` creates a kernel-managed AS, TSG and mediated GPFIFO channel. It requests the channel’s user syncpoint and prints its ID, writable GPU VA, software maximum and live counter. It repeats the queries through a duplicated channel FD, closes the original and checks the surviving FD. R32 dynamically assigns the ID. Both channel queries must agree with the host’s `SYNCPT_READ_MAX`. [Channel query and return fields](https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/os/linux/ioctl_channel.c#L997-L1045) · [Counter allocation and initial value](https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/common/sync/channel_sync.c#L287-L324)

`--submit` allocates a Volta compute object and one 4 KiB NvMap command buffer. It submits one ten-word GV11B HOST WFI semaphore release targeting the writable GPU VA returned for this channel. The zero payload increments that counter by one. The probe waits up to 5,000 ms on the allocated ID and verifies the new live value modulo 2³². R32 tracks the user counter’s software maximum separately. This test expects both maximum queries to retain the initial value through the GPU release. Samples are taken before final channel close, which retires the user timeline. [Shim mapping](https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/gv11b/fifo_gv11b.c#L1928-L1953) · [Exact release encoding and increment count](https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/gv11b/fifo_gv11b.c#L2025-L2063) · [Host software maximum](https://github.com/OE4T/linux-tegra-4.9/blob/24bb9fd5cc76d7358a2082cf8b8ad9753c5bd98f/nvidia/drivers/video/tegra/host/nvhost_syncpt.h#L102-L106) · [Separate mediated submission timeline](https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/common/sync/channel_sync.c#L147-L160)

Run on little-endian LP64 Xavier with `/dev/nvhost-ctrl-gpu` and `/dev/nvhost-ctrl`. The driver must advertise GV110 architecture, GV11B implementation, host1x syncpoints, user syncpoints and their GPU addresses. Submission also requires `/dev/nvmap`, a working channel AS with the RW shim alias installed, the Volta compute class, and mediated GPU execution. Only the command dma-buf is mapped by the CPU.

Build from the checkout root with the staged headers. [Published header sources and checksums](../discovery/README.md#published-headers-and-build)

```sh
headers=target/bootstrap/session70/cuda-discovery-headers
aarch64-linux-gnu-gcc -std=c11 -O2 -Wall -Wextra -Werror -Wpedantic \
    -static -isystem "$headers" compat/xavier/cuda/user-sync/user-sync.c -o user-sync
./user-sync
./user-sync --submit
```

Success prints `PASS user-sync` and exits 0. A failed capability, ioctl or value check exits 1. Invalid arguments exit 2.
