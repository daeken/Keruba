# Xavier R32.6.1 host1x counter probe

`host-sync` opens `/dev/nvhost-ctrl` read-only and reads syncpoint 1. It passes the observed value to `WAITEX` and `WAITMEX` with a zero timeout, arms one poll notification on the same threshold, and allows one second for delivery. It issues zero counter increments. [NVIDIA control UAPI](https://github.com/OE4T/linux-tegra-4.9/blob/24bb9fd5cc76d7358a2082cf8b8ad9753c5bd98f/nvidia/include/uapi/linux/nvhost_ioctl.h#L333-L364) · [R32 poll implementation](https://github.com/OE4T/linux-tegra-4.9/blob/24bb9fd5cc76d7358a2082cf8b8ad9753c5bd98f/nvidia/drivers/video/tegra/host/host1x/host1x.c#L422-L445)

Build from the checkout root using an arm64 Linux compiler and the published headers. [Header sources and checksums](../discovery/README.md#published-headers-and-build)

```sh
headers=target/bootstrap/session70/cuda-discovery-headers
aarch64-linux-gnu-gcc -std=c11 -O2 -Wall -Wextra -Werror -Wpedantic \
    -static -isystem "$headers" compat/xavier/cuda/host/host-sync.c -o host-sync
```

Run `./host-sync` on stock Jetson Linux or Keruba. The output records the read and wait values, the split timestamp and clock ID, and the poll descriptor and event mask. Zero is a valid timestamp. The counter may advance between reads. A pass requires successful zero-timeout waits and a notification carrying both `POLLIN` and `POLLPRI`. Exit status is 0 on success, 1 on failure and 2 for command-line arguments.
