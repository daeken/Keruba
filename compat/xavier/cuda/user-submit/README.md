# Xavier R32.6.1 userspace submission probe

This standalone Linux LP64 program checks the documented GV11B userspace submission path with one HOST semaphore release into a private NvMap buffer. It checks the returned value, the GPFIFO consumer index, and every guard word in the report page. Completion has a five-second deadline. The channel closes before its shared queue and command buffers are released. [Volta GPFIFO and HOST methods](https://github.com/NVIDIA/open-gpu-doc/blob/master/classes/host/clc36f.h)

The driver must advertise GV11B userspace submission and expose the R32 GPU control and NvMap devices. The probe opens a kernel-managed address space and TSG and passes separate 4 KiB USERD and GPFIFO dma-bufs at offset zero to SETUP_BIND. When available, deterministic fast submission holds a power reference across the notification. The probe uses the returned token unchanged, including zero if stock Linux returns it. [R32 setup UAPI](https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/include/uapi/linux/nvgpu.h#L1530-L1576) · [R32 dma-buf setup](https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/os/linux/linux-channel.c#L436-L483)

The program maps the single 4 KiB notification page exposed by the control fd at offset zero. It prepares the push and GPFIFO entry, advances GP_PUT in the USERD dma-buf, orders those writes, then makes one 32-bit write of the token at byte offset 0x90 in that mapping. [R32 control mmap](https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/os/linux/ioctl_ctrl.c#L2003-L2048) · [Volta C361 notification](https://github.com/NVIDIA/open-gpu-kernel-modules/blob/main/src/common/sdk/nvidia/inc/class/clc361.h#L25-L31) · [NVIDIA push ordering](https://github.com/NVIDIA/open-gpu-kernel-modules/blob/main/src/common/unix/nvidia-push/src/nvidia-push.c#L443-L459)

Build from the checkout root with the published Jetson Linux headers. Use gcc on Linux arm64 or the cross compiler below. [Header sources and checksums](../discovery/README.md#published-headers-and-build)

    headers=target/bootstrap/session70/cuda-discovery-headers
    aarch64-linux-gnu-gcc -std=c11 -O2 -Wall -Wextra -Werror -Wpedantic \
        -static -isystem "$headers" compat/xavier/cuda/user-submit/user-submit.c -o user-submit
    ./user-submit
    ./user-submit --power-cycle

With `--power-cycle`, the driver must also advertise deterministic options and deterministic fast submission. After setting up its own channel, the probe allows and then disallows railgating with one channel descriptor per SET_DETERMINISTIC_OPTS request. Both requests must report one processed channel before the probe submits its single HOST release. This checks the channel's power policy permissions. Physical power state is outside the measurement. [R32 option flags and argument layout](https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/include/uapi/linux/nvgpu.h#L834-L866) · [R32 policy implementation](https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/os/linux/ioctl_ctrl.c#L1555-L1661)

Expected success after cleanup

    PASS channel setup=usermode submit=host-release entries=1
