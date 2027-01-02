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
    ./user-submit --platform-atomic
    ./user-submit --cached
    ./user-submit --watchdog
    ./user-submit --multi
    ./user-submit --tsg-events
    ./user-submit --awaken
    ./user-submit --copy
    ./user-submit --copy --mixed
    ./user-submit --schedule
    ./user-submit --schedule --wfi
    ./user-submit --legacy
    ./user-submit --compute-setup

With `--power-cycle`, the driver must also advertise deterministic options and deterministic fast submission. After setting up its own channel, the probe allows and then disallows railgating with one channel descriptor per SET_DETERMINISTIC_OPTS request. Both requests must report one processed channel before the probe submits its single HOST release. This checks the channel's power policy permissions. Physical power state is outside the measurement. [R32 option flags and argument layout](https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/include/uapi/linux/nvgpu.h#L834-L866) · [R32 policy implementation](https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/os/linux/ioctl_ctrl.c#L1555-L1661)

Expected success for the default and power-cycle modes after cleanup

    PASS channel setup=usermode submit=host-release entries=1

## Platform atomic addition

`--platform-atomic` requires GV11B and advertised I/O coherence. It allocates a single 4 KiB IOVMM job buffer and reserves one 4 KiB GPU page. It maps that buffer at the reserved VA with flags `0x311` (fixed offset, I/O coherent, direct kind control and platform atomic), using linear incompressible kind zero. The queue and USERD retain their own dma-bufs. [R32 mapping flags](https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/include/uapi/linux/nvgpu.h#L1906-L1963)

The CPU initializes the accumulator at byte 256 to `0x12345670` and fills the unused space with guards. One GPFIFO entry executes a 32-bit unsigned HOST semaphore IADD of `0x29`, then the existing wait-for-idle HOST release to a separate word at byte 128. The CPU waits for the release and GP_GET, checks the sum, and verifies every guard and original push word. This exercises a single GPU read-modify-write on the requested mapping. Concurrent CPU/GPU atomic operations are outside the probe. [NVIDIA C36F semaphore methods and reduction fields](https://github.com/NVIDIA/open-gpu-doc/blob/master/classes/host/clc36f.h#L200-L241)

Expected output includes the following lines.

    map=pass heap=iovmm bytes=4096 page_size=4096 flags=0x311
    host_iadd=pass seed=0x12345670 addend=0x29 result=0x12345699
    PASS channel setup=usermode submit=host-iadd+release entries=1

## GPU-cacheable command reuse

`--cached` requests an I/O-coherent, GPU-cacheable IOVMM mapping with fixed VA, linear kind and flags `0x115`. One 4 KiB page holds the push at byte zero and a report word at byte 128. Ring slot zero submits a C36F HOST release of `0x93d4087b`. After GP_GET advances to 1, the CPU checks the release, command and guards. It then rewrites only the command's payload at byte 12. Ring slot one submits the same push VA. The second pass requires GP_GET 2, the new report value `0x64b19ea3`, the updated command and intact guards. Each pass has its own five-second polling deadline. [R32 mapping flags](https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/include/uapi/linux/nvgpu.h#L1906-L1939) · [C36F HOST release](https://github.com/NVIDIA/open-gpu-doc/blob/master/classes/host/clc36f.h#L200-L229)

This mode uses the public control ioctl `NVGPU_GPU_IOCTL_FLUSH_L2` with L2 writeback, clean-line invalidation and FB flush before the first CPU initialization and when checking a consumed submission. It also uses NvMap CPU cache maintenance before publishing a push and before reading the report. A pass establishes CPU-to-GPU command reuse and GPU-to-CPU readback with explicit maintenance. Cache hit rates and automatic coherence are outside the measurement. [R32 cache ioctl](https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/include/uapi/linux/nvgpu.h#L403-L409) · [Driver implementation](https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/os/linux/ioctl_ctrl.c#L602-L645)

Expected output includes the following lines.

    map=pass heap=iovmm bytes=4096 page_size=4096 flags=0x115
    release=0x93d4087b gp_get=1 guards=unchanged
    release=0x64b19ea3 gp_get=2 guards=unchanged
    PASS channel setup=usermode submit=cached-host-release entries=2

## Channel watchdog configuration

`--watchdog` configures its own channel before `SETUP_BIND`. It disables the watchdog, then requests an enabled watchdog with a 500 ms timeout and debug dumps disabled. It submits two invalid status combinations, neither status bit and both bits, and requires `-1` with `errno == EINVAL` for each. It then sets up the queue and submits the regular HOST release immediately. A pass covers the ioctl results and normal job completion. Watchdog expiry and recovery are outside the measurement. [R32 watchdog flags](https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/include/uapi/linux/nvgpu.h#L1675-L1683) · [Driver status handling](https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/os/linux/ioctl_channel.c#L322-L342)

Expected output includes the following lines.

    watchdog=pass disable=accepted enable_ms=500 dump=disabled invalid_status=EINVAL
    PASS channel setup=usermode submit=host-release entries=1

## Five channels sharing an address space

`--multi` opens one control fd, one GPU address space and two TSGs. Lanes 0 through 3 join the first TSG. Lane 4 joins the second. Each has its own channel fd, USERD, GPFIFO and two-page job buffer. All five use the same mapped control notification page, each with its own returned submission token. Before submission the probe checks that the five job VA ranges are disjoint and all queue cursors are zero.

Two rounds interleave the five lanes. Each submission sends one ordinary C36F 32-bit HOST release with a payload unique to its lane and turn. It waits up to five seconds for that release and GP_GET before publishing the next entry. After every submission it reads every lane's GP_GET, GP_PUT, latest report and all report-page guards. It then closes lane 2, opens a fresh channel in the first TSG and checks that the other four lanes retain their results. Finally it submits to the replacement and to lane 4. This tests channel selection, shared-AS addressing and channel lifetime with one outstanding submission at a time. [R32 TSG bind and unbind](https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/common/fifo/tsg.c#L103-L187) · [NVIDIA C36F HOST release](https://github.com/NVIDIA/open-gpu-doc/blob/master/classes/host/clc36f.h#L200-L241)

Expected success after all channel, buffer and shared-resource cleanup

    PASS channel setup=usermode submit=multi-host-release lanes=5 tsgs=2 entries=12 reopened=1

## Idle TSG event subscriptions

`--tsg-events` opens idle TSGs through the GPU control fd. It enables each of the six R32 event IDs and checks that each returned fd is blocking, has read/write access and has its close-on-exec flag clear. It checks zero-timeout `poll` and `epoll_wait` for normal, priority and writable readiness. No channels are attached and no GPU work is submitted. [R32 event UAPI](https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/include/uapi/linux/nvgpu.h#L1713-L1727) · [R32 event operations](https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/os/linux/ioctl_tsg.c#L231-L378)

Two idle TSGs independently enable the GR semaphore-write-awaken ID. A duplicate enable on the first TSG must return `EINVAL`, including while only a `dup` of the first event fd remains. Closing the final event fd allows re-enabling the same ID. The probe then closes the first TSG while retaining its event fd, polls and closes that fd, rechecks the independent subscription, and enables the ID on a fresh TSG. R32 detaches event subscriptions during final TSG release. The probe makes no assumption about reused fd numbers or TSG slots. [TSG release](https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/common/fifo/tsg.c#L378-L388)

Expected success after cleanup

    PASS tsg_events ids=6 fd=rdwr-blocking-cloexec-clear duplicate=EINVAL event_dup=pass reenable=pass tsg_lifetime=pass poll=empty epoll=empty

## C397 report semaphore with awaken

`--awaken` checks for the advertised C397 3D class, allocates that object on its own channel, and subscribes its TSG to both `BLOCKING_SYNC` (ID 2) and `GR_SEMAPHORE_WRITE_AWAKEN` (ID 5). A zero-timeout poll records and consumes either event already pending before submission. Run this experiment while other GPU work is idle if attributing a broadcast notification to this release.

One GPFIFO entry binds C397 and executes `SET_REPORT_SEMAPHORE_A..D` to a private mapped report page. The report uses a one-word release, all pipeline stages, preceding writes complete, flush enabled and `AWAKEN_ENABLE`. It writes `0x4e387a65` at byte 384. An ordinary C36F wait-for-idle HOST release writes an independent `0x93d4087b` at byte 128. The probe requires both values, GP_GET equal to 1 and every other word in the report page unchanged. [C397 report methods](https://github.com/NVIDIA/open-gpu-kernel-modules/blob/f6913565e860631c94879f463d0f3e0a7e7da9e2/src/common/sdk/nvidia/inc/class/clc397.h#L3643-L3721) · [C36F HOST release](https://github.com/NVIDIA/open-gpu-doc/blob/master/classes/host/clc36f.h#L200-L229)

The probe polls both event fds for up to one second after report completion. Each posted ID must yield both `POLLIN` and `POLLPRI`. R32's targeted GR semaphore handler posts ID 5 to the issuing TSG. Its nonstall path posts ID 2 to TSGs with bound channels, so unrelated GPU work can produce ID 2. The `after_submit id2=… id5=…` line records which notifications arrived. A pass requires at least one posted ID as well as the checked memory writes. Zero for both IDs fails the experiment. [R32 event polling](https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/os/linux/ioctl_tsg.c#L231-L255) · [Targeted GR handler](https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/gk20a/gr_gk20a.c#L5386-L5404) · [Nonstall GR handler](https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/gk20a/gr_gk20a.c#L6287-L6301) · [Blocking-sync notification](https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/common/fifo/channel.c#L2407-L2435)

Expected successful completion

    c397_report=0x4e387a65 awaken=enabled
    release=0x93d4087b gp_get=1 guards=unchanged
    PASS submit=c397-awaken host_release=pass guards=unchanged event=observed

## CE2 coherent copies

`--copy` requires the advertised Volta `C3B5` DMA class, I/O coherence and asynchronous engine instance 2 on runlist 1. It opens that runlist explicitly and uses its own TSG, ordinary NvMap buffers and the same userspace queue setup. [R32 engine inventory and channel UAPI](https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/include/uapi/linux/nvgpu.h)

Each of two submissions copies 128 bytes between disjoint virtual spans in a coherent mapping. The second submission inverts the source pattern and overwrites the first result at the same destination. Both submissions require the CE's system-flushed semaphore, a separate wait-for-idle HOST release and GP_GET advancement. The CPU verifies the original source, every destination word, the push, both completion words and all surrounding guards. The destination is initialized with guards before the first submission and subsequently written by CE2. [Volta C3B5 DMA methods](https://github.com/NVIDIA/open-gpu-kernel-modules/blob/f6913565e860631c94879f463d0f3e0a7e7da9e2/src/common/sdk/nvidia/inc/class/clc3b5.h)

`--copy --mixed` additionally submits a GR HOST release before each CE2 copy, using a separate TSG and disjoint job buffer on the same address space. It checks the GR cursors again after each copy. Both modes wait for each job before sending the next.

Expected success after cleanup, with `mixed=yes` when requested

    PASS channel setup=usermode submit=copy runlist=1 class=0xc3b5 entries=2 mixed=no

## TSG timeslice and live queue progress

`--schedule` uses one ordinary GR channel with a C3C0 compute object context. It prints the driver's default timeslice in microseconds. On the Xavier with configured limits of 1000–50000 µs, it requires exact set/get readback for 1000, 12345 and 50000, and requires 999 and 50001 to return `EINVAL` while preserving the prior timeslice. The default value can vary with the platform timer. R32 also allows system scheduling control to lock settings, in which case a setter can return `EPERM`. [R32 set/get handlers](https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/os/linux/ioctl_tsg.c#L513-L543) · [Range checks and runlist update](https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/gk20a/fifo_gk20a.c#L3542-L3557)

At each accepted setting the probe submits a distinct guarded HOST release on the same live queue. Each release completes before the next change. GP_GET must reach 1, 2 and 3 in order. This tests queue progress across runlist updates and leaves actual scheduling duration unmeasured.

`--schedule --wfi` also requests compute WFI on the channel after the second release. Graphics mode zero leaves the graphics setting alone. The program prints the actual return code and errno separately. R32 can reject a downgrade from an existing higher preemption mode. The final release tests the queue after either outcome. The PASS line covers the timeslice checks and three releases. [Channel ioctl adapter](https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/os/linux/ioctl_channel.c#L1013-L1033) · [GV11B preemption validation](https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/gv11b/gr_gv11b.c#L1560-L1603)

Expected success after cleanup

    PASS schedule=timeslice readback=pass boundaries=pass host_releases=3 guards=unchanged

## Legacy kernel-managed queue and host syncpoints

`--legacy` allocates a 64-entry ordinary channel queue with R32 `ALLOC_GPFIFO_EX`, binds a C3C0 compute object, and submits through `SUBMIT_GPFIFO`. The driver owns USERD and the ring. Three immutable six-word C36F HOST release packets live in the first page of a private I/O-coherent fixed mapping. They write distinct payloads to one guarded word in the second page. All buffers stay mapped through channel close, since every request explicitly skips buffer refcounting. [R32 legacy allocation](https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/os/linux/ioctl_channel.c#L1175-L1199) · [GPFIFO level and length](https://github.com/NVIDIA/open-gpu-doc/blob/master/classes/host/clc36f.h#L267-L278) · [R32 submission flags](https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/include/uapi/linux/nvgpu.h#L1574-L1602)

The first two requests each contain one GPFIFO entry with flags `0x34`. The first sets the hardware subroutine-level bit (bit 9), and the second uses main level. The probe waits up to five seconds for each distinct HOST payload and validates all other report-page words. It prints a separate result for each level. The HOST release command itself explicitly requests WFI.

On the same channel, a zero-entry request with flags `0x36` asks for a raw syncpoint fence. The probe calls `NVHOST_IOCTL_CTRL_SYNCPT_WAITEX` with a five-second timeout on the returned threshold, then `NVHOST_IOCTL_CTRL_SYNCPT_READ` on that ID, requiring both results to have reached the threshold using 32-bit wraparound comparison. A final `0x37` request waits on that already reached fence, submits the third release and requests another raw fence. If the returned ID is unchanged, its threshold must advance. The second wait/read and final guarded report must each succeed. The output records the actual phase outcomes independently. [R32 submission and raw-fence return](https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/os/linux/ioctl_channel.c#L800-L873)

Expected success after cleanup

    legacy_no_fence level=subroutine flags=0x34 count=1 result=pass
    legacy_no_fence level=main flags=0x34 count=1 result=pass
    legacy_fence op=get flags=0x36 count=0 result=pass
    legacy_fence op=wait-get flags=0x37 count=1 result=pass
    legacy_phases no_fence=pass raw_syncpoint=pass
    PASS legacy=alloc-gpfifo-ex submit=raw guarded_releases=3 host_fences=2

## GV11B compute class setup

`--compute-setup` allocates a C3C0 compute object on a new GR channel and binds it to subchannel 1 with `SET_OBJECT`. It submits five fixed software method requests on that subchannel, one per GPFIFO entry.

| Submission | Class method | Data |
| --- | --- | --- |
| 1 | `SET_SKEDCHECK` (0x23c) | 1, disable |
| 2 | `SET_SKEDCHECK` | 2, enable |
| 3 | `SET_SKEDCHECK` | 0, default |
| 4 | `SET_SHADER_CUT_COLLECTOR` (0x250) | 1, enable |
| 5 | `SET_SHADER_CUT_COLLECTOR` | 0, disable |

R32's GV11B compute handler handles both methods. For `SET_SKEDCHECK` it changes the setting for values 1 and 2. Its default branch preserves the current value. Each request ends with a distinct C36F HOST release with WFI into the probe's guarded report page. The next request begins only after the matching payload, expected GP_GET and every report guard have been checked. Each submission has a five-second polling deadline. Passing establishes queue progress across the five method requests. Internal register state is outside the measurement. [R32 method definitions](https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/gv11b/gr_gv11b.h#L72-L81) · [GV11B handlers and C3C0 dispatch](https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/gv11b/gr_gv11b.c#L1265-L1340)

Expected success after cleanup

    PASS compute_setup=c3c0 skedcheck=3 cut_collector=2 host_releases=5 guards=unchanged

## Compute preemption mode requests

Run `./user-submit --preempt` on Xavier. It allocates C3C0 compute objects on three GR channels. Lanes 0 and 1 share a TSG, while lane 2 has its own fresh TSG. Every request leaves the graphics field at zero. The table lists compute mode requests in order.

| Lane | Request | Expected result |
| --- | --- | --- |
| 0 | CTA (2) | Success |
| 1 | CTA (2), then CILP (4) | Both succeed |
| 0 | CTA (2) | `EINVAL` after its sibling selected CILP |
| 0 | CILP (4) | Success |
| 1 | WFI (1) | `EINVAL` |
| 0 | Unchanged (0) | Success |
| 2 | Unchanged (0), then CILP (4), then WFI (1) | Success, success, `EINVAL` |

Each ioctl prints the return value and errno. Its caller submits one guarded HOST release before the request and another afterward, including for expected refusals. Every release has a distinct payload and must pass the five-second GP_GET, report and guard checks. This exercises the public mode-setting contract and queue progress. Actual interruption of running compute work is outside the measurement. [R32 channel UAPI](https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/include/uapi/linux/nvgpu.h#L1729-L1741) · [TSG context and unchanged-mode handling](https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/gp10b/gr_gp10b.c#L2254-L2302) · [GV11B downgrade checks](https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/gv11b/gr_gv11b.c#L1560-L1600)

Expected success after cleanup

    PASS preempt=c3c0 tsgs=2 lanes=3 requests=10 guarded_releases=20
