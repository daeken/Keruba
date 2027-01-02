# Xavier R32.6.1 channel and TSG probe

`channel-smoke` opens `/dev/nvhost-ctrl-gpu`, creates a kernel-managed address space and a TSG, and opens a channel on the default graphics runlist. It binds the channel to VEID 0 and the address space, sets up a 64-entry kernel-owned GPFIFO, then unbinds and closes the descriptors. It leaves the queue empty throughout. [NVIDIA channel and TSG UAPI](https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/include/uapi/linux/nvgpu.h)

With `--notifier`, it also allocates a 4 KiB cacheable IOVMM dma-buf and checks that registering it as the error notifier clears just the 16-byte record. The user mapping and descriptor close before the channel, which owns a separate reference. This mode checks registration and initialization. It generates no GPU errors. [NVIDIA notifier initialization](https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/os/linux/ioctl_channel.c#L296-L342)

Build from the checkout root using the published Jetson Linux headers. Use `gcc` on Linux arm64 or the cross compiler below. The same header directory builds the [address-space and NvMap probes](../memory/README.md). [Header sources and checksums](../discovery/README.md#published-headers-and-build)

```sh
headers=target/bootstrap/session70/cuda-discovery-headers
aarch64-linux-gnu-gcc -std=c11 -O2 -Wall -Wextra -Werror -Wpedantic \
    -static -isystem "$headers" compat/xavier/cuda/channel/channel-smoke.c -o channel-smoke
```

Run on Jetson Linux R32.6.1 or a Keruba image exposing the corresponding devices.

```sh
./channel-smoke
./channel-smoke --notifier
```

A successful run ends with `PASS channel` after cleanup. Exit status 1 reports a failed operation or check, and status 2 reports incorrect arguments.
