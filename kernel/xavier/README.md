# Jetson AGX Xavier

Keruba boots Alpine on the Tegra194 development kit from an alternate
CBoot entry. The serial, RAM, storage and network builds below are
different images. The table describes what we have run on the kit.

## Hardware status

| Device | Running on the physical kit | Remaining work |
| --- | --- | --- |
| Boot and console | L4T R32 CBoot, firmware device tree, EL2 to EL1, two-way serial over the Tegra Combined UART and PSCI reset | The USB serial adapter belongs to the carrier. Keruba has no native USB host or device driver. |
| CPUs and memory | [All eight Carmel cores](#multicore-test), GICv2, per-core timers, MMU and [30 GiB written and checked twice](../../compat/results/xavier-20270101/memory/README.md) | Long mixed workloads across all four clusters need more testing. |
| PCIe and NVMe | PCIe C0, Gen 3 ×4, 512 GB SSD, [read-only partition devices](../../compat/results/xavier-20270101/alpine-drives/README.md) and [writable ext4 root](../../compat/results/xavier-20270101/nvme-root/README.md) in a 64 MiB file or a [124 MiB desktop image](../../compat/xavier/sway/README.md#boot-with-the-desktop-files-already-installed), each with two guard pages | C0 owns the SSD. Other storage controllers and routine whole-partition writes remain open. |
| eMMC | SDMMC4 reads the 31.3 GB user area, both GPT copies and [42 partition entries](../../compat/results/xavier-20270101/alpine-drives/README.md). Alpine mounted a 64 MiB ext4 root read-write and [read back 8 MiB after reboot](../../compat/results/xavier-20270101/emmc-first-write/README.md#larger-file-on-boots-171-and-172) | Some CMD24 completions take over 500 ms. Ten warm boots passed with a longer wait. Writes stay inside a [guarded file](#alpine-on-a-guarded-emmc-extent) on APP. No boot partition or power-loss testing. |
| Ethernet | [Gigabit EQOS](../../compat/results/xavier-20270101/ethernet/README.md), Marvell PHY, DHCPv4, DNS, ping, TCP, UDP, HTTPS and [SSH](../../compat/results/xavier-20270101/ethernet/ssh/README.md) | One polled queue per direction. No Wi-Fi or Bluetooth driver. |
| Board services | BPMP mailbox, selected clocks, resets and PHY GPIO, RNG1, Tegra RTC and [MAX20024 wall time](#wall-time) | Long-term drift and retention without power need testing. Firmware controls thermal and power policy. |
| HDMI input | [C5 and the Elgato HD60 Pro](#hdmi-input) captured the boot screen and Keruba’s moving test card at 1080p through `/dev/video0` | One fixed RGB input. No V4L2 streaming queue, hot-plug support or HDMI audio. |
| Integrated GPU | [GV11B](#integrated-gpu) power and queues, CE2 blits, [Vulkan shaders](#linux-render-interface) on Volta | [DRM/KMS](#linux-display-interface) presents mapped buffers. Weston, Mesa EGL and CUDA share the GPU. The NVK driver is experimental. |
| Desktop and input | [Weston](../../compat/xavier/weston/DESKTOP.md) or [Sway](../../compat/xavier/sway/README.md) on HDMI, an Alpine terminal, [serial control](../../compat/xavier/sway/README.md#control-sway-over-serial) through a virtual keyboard and mouse and libinput, [live video to a Mac](../../compat/xavier/display/README.md) | CBoot sets the HDMI mode. USB input and device hotplug remain open. |
| Other peripherals | PCIe supports the tested SSD and HDMI capture card | Cameras, audio and general expansion bus drivers remain open. |

## Integrated GPU

Use `--gpu` with `scripts/xavier_root.py` to include the GV11B driver
in a fresh network build. It can run alongside `--capture`. On this kit
CPU 0 checks the physical device tree and asks BPMP to power the GPU
before Alpine mounts its root. It leaves a borrowed clock alone. Only
a freshly powered GPU can enter engine setup. The device pages are
private to the boot CPU. QEMU exercises the rest of the boot path.

The [first two boots](../../compat/results/xavier-20270101/gpu/discovery/README.md)
recorded chip ID `0x15b000a1`, four engine records and the original clock
warning. The second boot set the GPC rate before enabling it and the
warning went away. On the next boot at `d3663a1`, PFIFO reported 512
channel slots. PBDMA 0 and 1 serve runlist 0. PBDMA 2 serves runlist 1,
the asynchronous CE2. Keruba enabled PFIFO and CE2, read back
`MC_ENABLE=0x40200100`, checked the bus and MMU status, and restored
`0x40000000` before releasing its BPMP votes. That test used no GPU
buffers. The HDMI capture card and CBoot display run independently.

The [first hardware submission](../../compat/results/xavier-20270101/gpu/copy/README.md)
at `fd343e9` used the independent CE2 queue with a nonprivileged
channel. Keruba built the page tables and commands, then published
one GPFIFO entry. The GPU fetched it, copied a 64-byte pattern, and
released a one-word semaphore. After stopping the channel and powering
down the GPU, Keruba compared all three pages including their guards.

At `d1b2c70` the driver added a read-only command mapping and a writable
surface. Two overlapping color fills and the original copy used one
41-word batch. All 1,024 pixels matched, including the untouched border.
The [descriptor proof](../../verification/gv11b-gpfifo/README.md)
covers the word count and fetch extent. Separate hardware checks cover
the mappings, command execution and completion.

Use `--gpu --capture --hdmi-loopback` to try the [GPU sunset](../../compat/results/xavier-20270101/gpu/sunset/README.md).
The boot image first verifies the offscreen commands, then saves the
matched CBoot picture and lets CE2 draw into exactly 2,025 pages of
display memory. The CPU reads every pixel back for comparison. The
driver restores the original picture after two minutes or on shutdown.
The first run at `548a89e` also reproduced the original HDMI capture
after the restore.

The register names and topology fields follow NVIDIA’s [GV11B
definitions](https://github.com/OE4T/linux-nvgpu/tree/cd26a9e24802bf0c6be4c9d7faa112906c1b8977/drivers/gpu/nvgpu/include/nvgpu/hw/gv11b).
The packet and page-table builders link to their class and Nouveau
references. Host tests cover the first board table, malformed chains,
ambiguous DMA routes and descriptor encodings. Hardware and firmware
remain outside those tests.

For the R32.6.1 development kit an optional
`--gpu-firmware /path/to/gv11b` checks and packages the board's own
`NETD_img.bin`. The private build reads its graphics context layout and
reports the firmware reservation. Neither the file nor a firmware-bearing
image belongs in git. This option alone leaves the graphics engine in reset.

Add `--gpu-gr` to use the full R32.6.1 production package with
`--gpu --gpu-firmware /path/to/gv11b`. The builder checks the
[ten file hashes](../../scripts/xavier_root.py) before compiling.
A private run of [the first staging code](https://github.com/daeken/Keruba/commit/80f9c86)
enabled PGRAPH, read one GPC, four TPCs, eight SMs, PES masks
`0x5` and `0xa`, and two L2 partitions. It measured the PMU, FECS
and GPCCS instruction and data capacities, staged 145,920 bytes in
kernel RAM, then released the hardware. The CPU leaves the existing
graphics firmware reservation to NVIDIA's loader. That run stopped
before firmware execution.

[The next six boots](../../compat/results/xavier-20270101/gpu/controllers/README.md)
brought up the PMU, FECS and GPCCS using the kit's signed production
loader. A successful run requires a fresh loader result, a valid PMU
queue layout, acknowledgements of region initialization and both
controller IDs, the FECS ready handshake and three size replies.
The front-end controller reported a 228,608-byte context, 164,352
bytes for ZCULL and 5,632 bytes for performance monitoring.
The boot CPU polls the controllers with interrupt delivery masked.
[Four more hardware tests](../../compat/results/xavier-20270101/gpu/clear/README.md)
covered device setup, saving and restoring the initial GR context and
a C397 clear. The first submission stalled with PBDMA0 reporting
`ENG_RESET`. Runlist 0 needs both logical copy engines enabled alongside
GR. With those votes, the hardware wrote the expected report and all
4,096 pixels matched. The boot test then releases power and clocks.
CE2 and the Linux display interface remain available afterwards.

The shared-page directory now lives in the boot metadata arena.
The eight-core capture and KMS image with the production files shrank
from 12,755,056 bytes to 1,753,088 bytes despite the added firmware.
The on-board workload still discovered 34,099,691,520 bytes of RAM
and managed 32,480,808,960 after reservations.

## Linux render interface

The private `--gpu-gr` build now registers a root-only Nouveau render node
after the C397 self-test, memory checks and power release succeed. The
[initial DRM discovery runs](../../compat/results/xavier-20270101/gpu/render-node/README.md)
reached Mesa's NVK driver and passed separate [channel, shared buffer
and binding checks](../../compat/xavier/render/README.md). The display
card retains its own driver identity.

Each open description owns GPU objects, a 40-bit virtual address space,
buffer handles and synchronization objects. The GPU maps pinned 4 KiB
pages from system RAM. CPU mappings share the same pages and keep them
alive after the handle closes. GPU addresses in the upper half belong
to the kernel's graphics context and queue. Use this development image
only with trusted local graphics clients. It accepts raw GPU command
streams and provides no isolation guarantee for untrusted workloads.

Two Nouveau channels can share one address space. This lets NVK keep a transfer
queue and a graphics queue open together. Keruba runs one submission at
a time and waits for a hardware report before signaling completion.
Switching channels retires the previous runlist and restores the selected
graphics context. The `--switch` test draws on channels 2, 1, then 2.
The last draw omits the surface, scissor and color methods, so the result
depends on the GPU restoring the saved state. All three readbacks passed
on the Xavier. The first NVK queue setup reached the engine and reported
a front-end controller error. After teardown, another render job and the
HDMI display test both worked on the same boot.

[Boot 108](../../compat/results/xavier-20270101/gpu/nvk/board-108.txt)
recorded FECS host status `0x20000` and method data `0x419ea8`. NVK uses
an MME macro to set warp exception reporting at that offset. Render
contexts now list that additional 32-bit register. The boot self-test
keeps the original R32 set. The register controls all bits of the SM
warp report mask, so keep this driver limited to trusted clients.

[Boot 109](../../compat/results/xavier-20270101/gpu/nvk/README.md)
ran the unmodified Debian 13 arm64 Mesa 25.0.7 NVK driver on Alpine.
All three [Vulkan runs](../../compat/xavier/nvk/README.md) returned
identical images. Each completed four submissions on channels 2, 2,
1 and 2. Both shaders ran on GV11B and every pixel and guard byte
matched. This uses the experimental Tegra opt-in. The driver warns
that it is non-conformant. The first tests opened the display copy
and render sessions in turn.

[Boot 110](../../compat/results/xavier-20270101/gpu/zink/README.md)
added access to the cache type register and user cache maintenance by
virtual address on the eight Carmel cores. Mesa 26.1.6 uses these AArch64
operations for shared-memory GPUs. Both the [cache tests](../../compat/xavier/render/README.md#aarch64-cache-operations)
and the [OpenGL ES 3 test](../../compat/xavier/zink/README.md) passed.
The two Mesa versions produced identical triangle images. The larger
spacecraft test found 17 pixel differences of one color step across a
121-frame sequence.

[Boot 113](../../compat/results/xavier-20270101/gpu/wayland-dual/README.md)
switched between two render clients with independent address spaces and
two channels apiece. Weston used Zink over NVK. Its Vulkan client sent
pixels through `wl_shm`. Completed fences can now travel as pollable
file descriptors. Each submission still finishes before the next begins.

[Boot 114](../../compat/results/xavier-20270101/gpu/wayland-prime/README.md)
added PRIME buffer sharing. A display allocation, a Nouveau handle,
a dma-buf and their CPU mappings can refer to the same GPU pages. The
[transfer test](../../compat/xavier/prime/README.md) passed in both
directions across a Unix socket. The EGL triangle and Vulkan cube used
Wayland’s Linux DMA-BUF protocol. Weston’s GL compositor used a headless
output and a [capture module](../../compat/xavier/weston-hdmi/README.md)
to present over HDMI. This path still copies the composited image.
Weston’s native DRM backend and kmscube chose llvmpipe and failed on
that boot.

[Boot 117](../../compat/results/xavier-20270101/gpu/wayland-refresh/README.md)
ran Weston directly on DRM with Mesa 26.1.6. Its Zink compositor, a
Vulkan cube and OpenGL ES clients used the real GV11B. The capture
card recorded 64 different HDMI samples of glmark2's jellyfish.

[Boot 144](../../compat/results/xavier-20270101/gpu/desktop/README.md)
ran Weston’s desktop shell, `weston-terminal` with a PTY and the CUDA
client in a second window. A separate EGL client could run after Tide
closed. Starting it while Tide was drawing exhausted the two available
GPU address spaces on this kernel.

[Boot 146](../../compat/results/xavier-20270101/gpu/desktop-mixed/README.md)
ran the same programs in both launch orders. Each Nouveau client now
reserves one pair of channels. A Tegra client reserves three pairs for
its six channels. Weston, two separate EGL clients and Tide used all
six pairs in one run. That run needed the terminal to close and
`mesa_glthread=false` to fit the CPU task table. The [queue
checks](../../verification/gv11b-pairs/README.md) cover allocation in a
finite model and the translation from channel number to queue.

[Boot 147](../../compat/results/xavier-20270101/gpu/input/README.md)
registered a keyboard and mouse with [uinput](../../compat/xavier/input/README.md)
before starting Weston. The fixture publishes their seat records in
`/run/udev` from the guest’s sysfs data. Both runs delivered the full
`uname -a` sequence through evdev, libinput, Weston and the terminal PTY.
This tests coldplug only. USB and input hotplug remain open. The strict
launcher now stops before DRM if the seat has no event nodes. An earlier
run reached Weston’s empty-seat error path and exited with status 139.
That shutdown issue remains unresolved.

[Boot 148](../../compat/results/xavier-20270101/gpu/desktop-threads/README.md)
filled all 64 task slots twice and joined all 59 test workers after
each round. The original two-EGL and CUDA test completed with Mesa’s
default settings, virtual input and the terminal still running. One
sample counted 38 tasks. The same session ran Vulkan, OpenGL ES and
CUDA clients together twice. The recording shows all three windows
moving. The kernel still serializes GPU submissions.

[Boot 153](../../compat/results/xavier-20270101/gpu/sway-first/README.md)
started Sway 1.10.1 on the same hardware. [Boot 155](../../compat/results/xavier-20270101/gpu/sway-duo/README.md)
ran glmark2 and vkcube together. Adding a CUDA workload later in the
same session exposed a limit of 64 DRM synchronization objects per
render file. [Boot 156](../../compat/results/xavier-20270101/gpu/sway-start/README.md)
reproduced the limit directly and tested the Sway launcher with two
terminal PTYs, virtual input and serial-only operation.

[Boot 157](../../compat/results/xavier-20270101/gpu/sway-trio/README.md)
repeated both workloads with a growable per-file table. Sway reached
75 synchronization objects. A separate probe created 1,027. The driver
keeps handles stable when the table grows or another object is removed.
The three graphics clients all finished, and Sway's IPC kept responding.
Sway still logged ten transaction timeouts while placing windows and two
warnings about closing framebuffers. The final HDMI image matched the
boot image.

## Tegra CUDA interface

[Boot 137](../../compat/results/xavier-20270101/gpu/cuda/README.md)
ran our PTX vector kernel through the board’s unmodified R32.6.1 CUDA
driver. The `--gpu-gr` build exposes Tegra control, NvMap, channel,
scheduling group and host1x interfaces alongside Nouveau. The driver
can keep six queues per Tegra address space and two such spaces active.
It executes one bounded GPU batch at a time. The preemption control
changes the FECS save image on each affected lane while the runlist
is withdrawn. Testing covers setting the modes and subsequent progress.
It does not establish how quickly a running shader can be interrupted.

[Boot 138](../../compat/results/xavier-20270101/gpu/cuda-tide/README.md)
ran the [Tide renderer](../../compat/xavier/cuda/tide/README.md) and
Weston together. The CUDA application used five Tegra channels and
Weston used the Nouveau interface. Two shared-memory Wayland buffers
carried 240 frames. The direct client received 240 frame callbacks and
240 buffer releases. A separate offscreen run matched the SHA-256 of
the entire animation on Jetson Linux.

[Boot 139](../../compat/results/xavier-20270101/gpu/cuda-tide/README.md#native-wayland-buffers-on-boot-139)
let Weston scale 960×540 buffers to the 1080p output. The
[first CUDA Runtime tests](../../compat/results/xavier-20270101/gpu/cuda-runtime/README.md)
on boots 139 and 140 exposed a missing context handoff between sibling
channels. Boot 141 carried the saved GPU state between those channels.
Two CUDA streams exchanged events and produced correct matrix results
with both pinned and pageable memory.

On [boot 142](../../compat/results/xavier-20270101/gpu/cuda-blas/README.md)
each graphics scheduling group kept its address space and saved engine
method page even when the last channel closed. NVIDIA’s cuBLAS library
passed both single and strided batched SGEMM on the board.

[Boot 143](../../compat/results/xavier-20270101/gpu/cuda-tide/README.md#direct-cuda-writes-on-boot-143)
added NvMap registration of existing shared memfd pages. A CUDA
client wrote into two Wayland buffers. Both the shared-memory and
DMA-BUF versions ran 240 frames under native Weston. The latter
exported linear ABGR8888 planes through `NVMAP_IOC_FROM_VA`. The
driver holds the original file cache frames through the GPU lease
and counts those pins as writable aliases. Closing the source fd
or reusing the user address cannot redirect an existing lease.
See the [lifetime tests](../../compat/xavier/cuda/memory/README.md)
and the [registration arithmetic proof](../../verification/nvmap-registration/README.md).
The CPU still checks the rendered bytes and stages the final scanout.

The board remains a trusted local development target. Use its installed
libraries privately as described in the [CUDA probe](../../compat/xavier/cuda/README.md).
For detailed Tegra ioctl traces, set `KERUBA_GV11B_TRACE_ABI=1` in the
build environment. Ordinary builds log failed requests, queue errors
and sampled hardware completions. A single CUDA process can otherwise
write roughly 100 KiB of diagnostics to the serial port.

## Linux display interface

Build with `scripts/xavier_root.py --gpu --kms --cpus 8`. Include
`--capture` to see the results on `/dev/video0`. KMS and the temporary
`--hdmi-loopback` test both take ownership of the saved boot display,
so select one. Pass through the original CBoot arguments. The image
checks the exact reserved region, head, dimensions and stride before
mapping the screen. The node appears only after a physical GPU job
passes. QEMU skips the hardware path.

[The first libdrm run](../../compat/results/xavier-20270101/gpu/kms/README.md)
used one read/write open file description on `/dev/dri/card0` (226, 0).
The first open controls the display. Up to seven other read/write opens
can each allocate and import buffers independently. Each file has 32
GEM handle slots. The display owner has eight framebuffer slots. `dup`,
`fork` and descriptor passing share the originating file, including
any pending flip. Closing a separate allocator file leaves the display
alone. Mappings keep their own references and can outlive the card.
`CLOSEFB` removes the caller's framebuffer ID from its list. If the
display is using that buffer, it keeps the backing storage until a
successful replacement, a disable or the owner's final close. The
application can still read a pending flip event. Framebuffer IDs are
file-local and owner teardown restores the boot picture. Passing active
scanout to a different display owner remains open.

The legacy Linux [DRM interface](https://github.com/torvalds/linux/blob/v6.12/drivers/gpu/drm/drm_ioctl.c)
lets a display owner confirm a second open with `GET_MAGIC` and
`AUTH_MAGIC`. The client still cannot change the mode. There are no
leases or hardware cursor plane. A request to withdraw a cursor is
valid. The connector’s DPMS property supports blanking and restoring
the selected framebuffer. The HDMI link stays powered.

The dispatcher reads current shared pages directly into a pinned upload
buffer, falling back to the file for gaps. Presentation leaves dirty
state and ordinary file writeback alone. The CPU converts channel order
and color transfer. The GPU has read-only access to the upload pages.
Applications never map registers or the boot framebuffer.

[The 1080p comparison](../../compat/results/xavier-20270101/gpu/scanout/README.md)
measured the same binary and userspace against three kernels. PRIME
snapshots map up to 128 pages at a time. With a shared color curve,
the driver can convert one read-only PRIME page directly into its
upload page. That timing is logged as `snapshot_and_color_us`. Ordinary
shared files still fill the upload pages first (`snapshot_us`) and
then convert in place. Each path compares the complete first eligible
frame against the scalar conversion. If any page differs, the driver
uses the reference bytes and stays on the scalar path thereafter.
Independent channel curves always use the scalar path. The
[verification notes](../../verification/xavier-color/README.md)
separate the table model from instruction and hardware tests.

[The reusable CE2 channel](../../compat/results/xavier-20270101/gpu/stream/README.md)
holds the GPU power vote, BAR2 binding, page tables and runlist while
presenting. All 128 descriptors are prepared before binding. Keruba
waits for matching GET, PUT and a system-scope release on each copy.
Restoring the boot image or blanking stops the channel and returns the
domain to its initial power state. The driver keeps the backing memory
pinned until that handoff is confirmed.

The fixed HDMI-A-1 mode is nominally 1080p60. With a validated live
HDMI capture and display clocks, the driver reads the NVDisplay raster
and timestamps. Linux clients see the [measured 59.94 Hz mode](../../compat/results/xavier-20270101/gpu/vblank/README.md)
and can wait for absolute or relative refreshes on the first CRTC.
The dispatcher samples the counter even with the card closed. If timing
validation fails, the nominal mode remains and WAIT_VBLANK is unsupported.

Page flips are synchronous copies and can tear. A single event slot
shared by vblank and copy completions serves read and poll. Closing
the last descriptor restores the saved picture.
The card presents at the firmware mode. EDID, hotplug, clock changes
and a hardware page latch remain open. Shader work uses a separate
[render node](#linux-render-interface).

After the first run, [an unmodified Debian
`modetest`](../../compat/results/xavier-20270101/gpu/mesa/README.md)
found the universal primary plane and displayed its own test card.
The driver exposes the immutable plane type, full-screen plane updates,
damage refresh and 256-entry software gamma ramps. Stock `kmscube`
uses GBM, EGL and Mesa softpipe to draw a rotating cube. In a separate
run Mesa llvmpipe initialized and the client received SIGSEGV.

## HDMI input

On this kit the HDMI output loops back through the Elgato HD60 Pro in
the C5 slot. CBoot drives the display. The optional capture build checks
the [device tree](c5_map.rs), brings up the [slot](pcie/c5.rs) and talks
to the [capture card](hd60.rs). The default disk build leaves C5 alone.

```sh
python3 -B scripts/xavier_root.py --capture --cpus 8 --smoke alpine.ext4
```

Use the resulting `target/xavier/root-capture/Image` with the same
guarded-root procedure as below. The virtual rehearsal checks Alpine
and root persistence. Only the physical board has the C5 slot.

On the kit, the card identifies as `12ab:0380`, subsystem `1cfa:0006`,
class `048000`. The two memory BARs are 1 MiB and 4 KiB. The bridge
forwards a 2 MiB range and only CPU 0 can reach the first page of
each BAR. The card sees its mailbox at PCI address `0x40000000`.
The first attempt to end the outbound translation at the exact last
byte of BAR5 failed register readback. Rounding the aperture to match
the bridge fixed this. The firmware can take ten seconds to come up.
The driver waits for a complete version reply before using the receiver.
On the kit it read firmware 1.11, released the receiver from reset
and measured 1,920 active pixels with 2,200 clocks per line and 1,125
lines per frame twice. The independent horizontal and vertical timing
counters agreed with a progressive 60 Hz signal. DMA stayed off during
this first lock test.

On the [first frame attempt](../../compat/results/xavier-20270101/hdmi/README.md),
the driver registered four preview buffers and isolated audio sinks in
a pinned arena below 4 GiB. It enabled bus mastering, received a preview
in slot zero, stopped the worker and checked both PCI command registers
before reading the pixels. All 3,110,400 bytes of I420 fit in one slot.
The image in RAM excludes the unused tail of the slot.

Alpine can copy `/dev/hdmi-boot.y4m` like a regular file. It includes
a 72-byte Y4M header on the tested 1080p60 RGB input. Decode the file
on the host with the same limited-range BT.709 conversion used here.

```sh
ffmpeg -i hdmi-boot.y4m -vf scale=in_color_matrix=bt709:in_range=tv:out_range=pc -frames:v 1 boot.png
```

### Reading live frames

The [live driver](../linux/src/xavier/capture.rs) starts one capture
session for the boot. It keeps a separate copy of the first picture,
then lets Alpine request fresh ones from `/dev/video0`. At 1920×1080
you can use BusyBox alone.

```sh
dd if=/dev/video0 of=/opt/frame.i420 bs=3110400 count=1
```

This produces raw I420 without a header. To get a Y4M file, compile
the [test client](../../compat/xavier/hdmi-read.c) on AArch64 Linux,
copy it to a writable RAM filesystem in Alpine and run it there.

```sh
cc -O2 -std=c11 -static -o hdmi-read compat/xavier/hdmi-read.c
# In Alpine, run the client from RAM and save the last complete frame.
./hdmi-read 12 live.y4m
```

The [V4L2 read interface](../linux/src/video.rs) reports one fixed
YU12 format. A read returns at most one picture. A short buffer gets
the prefix and the next read starts a new picture. Readers share a
one-frame queue. Blocking and nonblocking reads, `poll`, `select` and
scatter reads all worked. The driver drains earlier events and waits
for a fresh completion. CPU 0 invalidates only the completed slot.
It discards candidates if the time since the previous poll reaches
40 ms, ahead of the expected slot reuse at 60 Hz. The [linked Verus
checks](../../verification/xavier-capture-window/README.md) cover the
slot calculations and elapsed-time test. The physical card determines
when it actually reuses a slot. Shutdown stops the
card and checks both PCI bus-master enables.

The [first longer run](../../compat/results/xavier-20270101/hdmi/live/README.md)
delivered 3,600 complete pictures in 71.929 s
(50.05 per second). In the entire boot, the driver accepted 3,616
pictures across all four slots and discarded 142 late candidates.
The first and last saved images showed the same CBoot splash.

The [repeat run](../../compat/results/xavier-20270101/hdmi/timing/README.md)
delivered 3,600 frames in 60.855 s (59.16 per second). The loader
now cleans each page of code and synchronizes the instruction caches
once per mapping or fork. That cut the average time to fork, run
BusyBox `true` and wait for it from 104.733 ms to 14.187 ms on this
board. Across that boot the card supplied 5,042 accepted frames with
zero candidates rejected for lateness. A reader can still miss input
frames between requests.

The kit has only been tested with 1080p60 RGB. The driver has a 720p60 mode
that still needs a physical test. No audio or compressed stream is
exposed.

The [NVIDIA CBoot source](https://developer.nvidia.com/downloads/embedded/l4t/r32_release_v7.4/sources/t186/cboot_src_t19x.tbz2)
and the [Tegra194 host driver](https://github.com/torvalds/linux/blob/v6.12/drivers/pci/controller/dwc/pcie-tegra194.c)
describe the slot and firmware interface. The [MZ0380 protocol notes](https://github.com/FlapjackRetro/elgato-hd60pro-linux/blob/d2dfdb395f7ccc5ab151256b57cbc1f186e7bac7/docs/PROTOCOL.md)
and [MST3367 timing measurements](https://github.com/Wolffyx/hd60pro-linux-driver/blob/a7bd99c7070f00cfc602f911e268f4793d9211dc/src/mz0380-mst3367-signal.c)
document the card commands and counters. Keruba uses the existing EDID
and the card’s onboard firmware. It writes neither.

### Watch the HDMI input from another computer

The [preview client](../../compat/xavier/hdmi-view.c) accepts a frame
count from 1 to 10,000. It reads complete 1080p pictures on the
Xavier and averages each three-by-three square in each I420 plane.
It writes 640 × 360 Y4M to standard output at a target of eight frames
per second. It keeps one input frame and one preview frame in RAM.
The hardware still captures 1920 × 1080.

Build the client in an AArch64 Linux environment and copy it to a RAM
filesystem on the board.

```sh
cc -O2 -std=c11 -static -o hdmi-view compat/xavier/hdmi-view.c
```

The client needs a binary pipe or a file for output. If you already
have a working SSH session to Alpine, use a command like this on the
viewing computer. Replace `xavier` with your configured destination.

```sh
ssh -T xavier '/opt/hdmi-view 480' | ffplay -loglevel error -autoexit -i -
```

The command requests about a minute of video. For the existing
[one-session Dropbear test](#one-ssh-session-on-the-xavier), follow
the setup below and use this command on the peer for 96 frames.
The transfer messages go to standard error.

```sh
python3 -Bu ssh_peer.py "$PEER" "$BOARD" "$PIN" ./ssh-once --preview 96 | ffplay -loglevel error -autoexit -i -
```

The [physical run](../../compat/results/xavier-20270101/hdmi/monitor/README.md)
sent the moving chart over TCP and a separate preview of the restored
splash over SSH. FFmpeg decoded all 96 frames of the SSH stream. The
board took 18.586 seconds for that stream and 12.020 seconds for TCP.
The Y4M header gives the target rate. For one frame at full resolution use
the `dd` command above. Neither client starts a network service.

### Check a moving picture

The [loopback test](../linux/src/xavier/loopback.rs) is opt-in.
The regular capture build only reads the card. To build a test image
for this kit and the dedicated Alpine filesystem, use

```sh
python3 -B scripts/xavier_root.py --capture --hdmi-loopback --cpus 8 --smoke alpine.ext4
```

Use `target/xavier/root-loopback/Image` in a separate guarded-root
entry. Keep the literal `${cbootargs}` before `root=/dev/vda` in
`APPEND` so CBoot supplies the active framebuffer. The [first
attempt](../../compat/results/xavier-20270101/hdmi/loopback/README.md)
omitted this and Keruba refused to draw. On the next boot, the same
Image checked the reservation, scanout geometry and splash pixels
before saving the original picture. The test writes only the active
1920 × 1080 pixels. CBoot still controls the display mode.

The [chart](../linux/src/xavier/loopback/chart.rs) shows eight colors,
sixteen gray levels and a moving light that advances four times a
second. During the two-minute test, run the [clip client](../../compat/xavier/hdmi-clip.c)
on Alpine with at least 200 MiB free in a RAM filesystem. Build it
in the same AArch64 environment as `hdmi-read`.

```sh
cc -O2 -std=c11 -static -o hdmi-clip compat/xavier/hdmi-clip.c
# On the board, with /opt on tmpfs
./hdmi-clip /opt/loop.y4m
```

The client takes 64 samples at a target of eight per second and
keeps them in memory until sampling ends. The first two recordings
each saw every position. Two jumps in the first and one in the
second show where sampling stalled. On timeout or shutdown Keruba
restores the original framebuffer and checks every word. On the
board, a fresh HDMI capture after timeout also matched
`/dev/hdmi-boot.y4m` byte for byte.

To observe every completed read without pacing or sending video,
run `./hdmi-view --samples 3600 > /opt/chart.txt` during the test.
Each line contains the elapsed microseconds and 56 bytes in hex.
They are the eight color centers in Y, Cb, Cr order, the luma of
the sixteen gray patches and the luma of the sixteen marker cells.
The sample times include any delays in userspace and the driver.

## First serial probe

This is a small freestanding Keruba image for the Tegra194 development
kit. It starts on CPU 0 at EL2, reads the firmware device tree, prints
a serial banner with the CPU and timer registers, waits a second and
requests a reset through PSCI. It does not start the Linux personality,
mount a filesystem, access PCIe or change the firmware.

## Build and test

With the repository toolchain and QEMU, from the repository root run

```sh
python3 -B scripts/xavier.py --smoke
```

The compiler uses the existing soft-float target. The build checks the
[arm64 Image header](https://docs.kernel.org/arch/arm64/booting.html)
and compares two links at the respective load addresses. The resulting
`target/xavier/Image` must be identical for both. The smoke test runs
that same file on QEMU virt at EL2, using a PL011 UART and the SMC
conduit. This checks the common path. QEMU does not emulate the
Xavier's mailbox or the resident system firmware.

## Hardware assumptions

The hardware path targets the P2888 module and P2822 development carrier
running L4T R32 CBoot. The entry assumes a single boot CPU, MMU off,
a 16-byte aligned private stack at the top of the image reservation and
a trusted, readable FDT in x0. The entry builds the stack itself. CBoot
must keep the image and FDT disjoint. No general RAM allocator is active.

The FDT must identify the Jetson Xavier and Tegra194, the enabled
combined UART and PSCI 1.0 through SMC. The [board check](board.rs)
uses the second register range in the combined UART node. The probe
checks the CPU part and image address before touching that register.

The [Tegra Combined UART](https://github.com/NVIDIA/python-jetson)
routes the boot CPU's messages through an SPE mailbox at `0x0c168000`.
The [driver interface](https://github.com/OE4T/linux-tegra-4.9/blob/oe4t-patches-l4t-r32.7.4/nvidia/drivers/tty/serial/tegra-combined-uart.c)
uses bit 31 for a pending message and bits 25–24 for the byte count.
This probe sends one byte at a time with bounded waits. The development
kit exposes the console through its [micro-USB FTDI interface](https://docs.nvidia.com/jetson/archives/r35.6.1/DeveloperGuide/AT/BoardAutomation.html).

An unexpected entry state or an unrecognized device tree parks the CPU.
Be ready to reset the board. Use a separate boot menu entry and retain
the working Linux option. Neither the build nor the smoke test writes
to the board.

## Linux userspace kernel

The opt-in `xavier` feature builds the [Linux personality](../linux/src/main.rs)
for the same kit. Use the [pinned BusyBox](../../compat/shell/README.md).
The rehearsal needs QEMU 10 or newer and `fdtput` from the device tree
compiler tools.

```sh
python3 -B scripts/xavier_linux.py --smoke --busybox /path/to/busybox
cargo test -p keruba-linux --offline --locked --features xavier \
    --target "$(rustc -vV | sed -n 's/^host: //p')"
```

The outputs are `target/xavier/linux/Image`, `keruba-linux.elf` and
`initrd.cpio`. The test places the same Image at `0x80080000` in a
QEMU virt machine with a Cortex-A72, GICv2, PL011 and PSCI via SMC.
A three-instruction stub at the usual virt entry sets x0 to the
device tree and branches to that Image. It tests EL2 entry, the
EL1 MMU and timer, the EL0 init and shell, console input, memory
drain and reset. The Tegra mailbox and firmware require the real kit.

On this CBoot installation the separate, non-default stanza uses
copies of the Image and the uncompressed newc archive under distinct
names. Keep the existing Linux entry, kernel and initrd intact.

```text
LABEL kerubainit
      MENU LABEL Keruba BusyBox
      LINUX /boot/Keruba.Image
      INITRD /boot/Keruba.cpio
      APPEND ${cbootargs} rdinit=/init keruba.audit=memory
```

The handoff must describe one contiguous 512 MiB window from
`0x80000000`, with no fixed firmware reservations between the image
start and `0xa0000000`. The kernel checks the supplied device tree
and initrd in the upper 384 MiB and lends only 64 MiB to private
user frames. The early console uses the physical mailbox. Four
EL1-only pages cover the console and GIC interfaces after MMU
activation. Serial input is polled. The physical timer uses INTID 30.
The existing tty name `ttyAMA0` is a userspace compatibility name.

The original profile has one CPU, a memory filesystem and a monotonic
clock. It has no RTC driver, persistent disk, network, GPU or video
capture support. Wall time starts at the Unix epoch. Exiting the
shell asks PSCI for a reset, returning control to firmware. The
shared geometry checks still run in their original address range.
The translation to board addresses, hardware setup and device
drivers are outside the current formal proofs.

## Multicore test

The [first four-core run](../../compat/results/xavier-20270101/smp/README.md)
used a RAM filesystem. On the [same kit with writable eMMC](../../compat/results/xavier-20270101/emmc-root/README.md),
Alpine saw
all eight CPUs. Five tests below passed eleven times each. The last
test started seven busy workers with distinct thread IDs. All eight
CPUs took timer interrupts, all seven workers parked and Keruba
flushed the root before resetting.

Choose `keruba.cpus=2`, `keruba.cpus=4` or `keruba.cpus=8` in the boot
arguments to request secondary CPUs. The default remains one.
Build the paired scheduler and rehearse the chosen count with

```sh
python3 -B scripts/xavier_linux.py --cpus 8 --smoke --busybox /path/to/busybox
```

This also needs Clang and the Rust linker. `target/xavier/smp/`
contains the Image, its ELF, the regular interactive `initrd.cpio`
and an additional `smp.cpio` with the six [SMP probes](../../scripts/linux_smp.py).
The rehearsal boots each archive separately. The probes include a
register migration test and a shutdown with work still running.
The test archive requests a reset when it finishes.

For an Alpine disk boot, `smp.tar` contains the same six executables
from that build. Copy it to a temporary directory on the board, check
its printed SHA-256, extract it there and run the commands below. Each
of the first five should report success. The last starts busy workers
and shuts the board down, so save your work first.

```sh
tar xf smp.tar
./smp && ./smp-context && ./smp-lifetime && ./smp-job-control && ./smp-times
sync
./smp-stop
```

An example separate CBoot test entry uses the SMP Image and
`smp.cpio` under these names.

```text
LABEL kerubasmp
      MENU LABEL Keruba SMP test
      LINUX /boot/KerubaSMP.Image
      INITRD /boot/KerubaSMP.cpio
      APPEND ${cbootargs} rdinit=/init keruba.audit=memory keruba.cpus=8
```

The [CPU map](../linux/src/xavier/cpus.rs) recognizes four Carmel clusters.
It checks the requested CPU nodes before asking PSCI to start any worker.
Logical CPUs 0 through 7 have affinities `0`, `1`, `0x100`, `0x101`, `0x200`,
`0x201`, `0x300` and `0x301` on the Xavier. Under QEMU they use 0 through 7.
Each worker verifies its own affinity, counter frequency and physical
timer interrupt before accepting work. CPU 0 alone drives the console.
Only the Xavier build reserves space for eight CPUs. The other Linux
images retain their existing CPU limits.

The initial table publication cleans the relevant data cache lines
to the point of coherency. The workers then rely on coherent shared
memory across the selected CPUs. The rehearsal cannot establish that
hardware property. The [PSCI handoff](https://docs.kernel.org/arch/arm64/booting.html)
and cache operations are outside the verified scheduler model.

## Alpine minirootfs

The [Alpine rehearsal](../../compat/alpine/ram/README.md) supplies the
stock AArch64 minirootfs with a serial inittab and the native musl
thread tests. Linux and Keruba boot the same archive. The test checks
all four CPUs, tmpfs and proc, and an offline installation of four
packages. The filesystem disappears on reset.

## Storage handoff

```sh
python3 -B scripts/xavier.py --storage --smoke
```

This builds a separate `target/xavier/storage/Image`. The QEMU
rehearsal tests entry and reset and skips Tegra registers. On the
kit the probe checks the device tree and all four lane mappings before
contacting the boot and power management processor (BPMP). It uses
the synchronous CCPLEX mailbox, a bounded channel reset and a ping
before asking about SDMMC4 and PCIe C0. It leaves inactive controllers
alone. Register access is limited to those two controllers, the
mailbox and the serial console. The inventory has no disk commands.

The [AGX Xavier guide](https://docs.nvidia.com/jetson/archives/r35.6.1/DeveloperGuide/HR/JetsonModuleAdaptationAndBringUp/JetsonAgxXavierSeries.html)
places the M.2 Key M slot on C0. The protocol references are the
[BPMP ABI](https://github.com/torvalds/linux/blob/v6.12/include/soc/tegra/bpmp-abi.h),
[IVC state machine](https://github.com/torvalds/linux/blob/v6.12/drivers/firmware/tegra/ivc.c),
[HSP layout](https://github.com/torvalds/linux/blob/v6.12/drivers/mailbox/tegra-hsp.c)
and [Tegra194 PCIe registers](https://github.com/torvalds/linux/blob/v6.12/drivers/pci/controller/dwc/pcie-tegra194.c).
An EL2 exception stops the probe, prints a diagnostic and requests
a PSCI reset. Use a separate menu entry and retain a bootable fallback.

### Read-only device probe

```sh
python3 -B scripts/xavier.py --read-disks --smoke
```

The separate `target/xavier/disks/Image` **takes ownership of both
controllers** on the kit. Use it only as a standalone boot option
with a working fallback. The device tree must match the R32 board
layout, the C0 domain and card power must already be on, and C0
must have coherent identity DMA. The Image includes a reservation
for the queue pages after the stack. QEMU virt skips all hardware
access. The probe has no commands that write user data.

It checks the selected eMMC card, asks BPMP to enable C0,
configures the four lane adapters and trains the M.2 link. It maps
only the direct endpoint on bus 1 and uses a 1 MiB window in the
device tree's nonprefetchable range. The register definitions
follow the [P2U registers](https://github.com/torvalds/linux/blob/v6.12/drivers/phy/tegra/phy-tegra194-p2u.c)
and [DesignWare PCIe registers](https://github.com/torvalds/linux/blob/v6.12/drivers/pci/controller/dwc/pcie-designware.h).
The [GPT reader](gpt.rs) checks the primary table or its backup.
The diagnostic prints sector checksums and the first partition's
geometry. It never prints payloads, disk identifiers or card serials.

### Storage protocol tests

```sh
rustc --edition 2024 --test -Dwarnings kernel/xavier/storage_tests.rs -o target/storage-tests
target/storage-tests
python3 -B kernel/xavier/nvme_qtest.py
```

The [SDMMC4 reader](emmc.rs) uses PIO. It reads EXT_CSD at the
firmware timing before considering legacy one-bit identification.
The firmware path requires an idle host and capacity above 2 GiB.
It only accepts a sector-addressed eMMC card in its user area.
The [NVMe reader](nvme.rs) polls one queue pair and reserves five
4 KiB pages for queues and data. It requires a 512-byte LBA format
with no extra metadata. Both have bounded waits. The hosted tests
exercise register ordering and failures. The NVMe test also runs
the same Rust queue code against an emulated PCI device and checks
a disposable read-only fixture before and after the run.

The extra `--write-test` option on `nvme_qtest.py` creates a second,
writable **temporary QEMU fixture**. It checks a flush, controller
restart, and full byte comparison after two writes. The board test
does not include the write commands.

### Block devices in Alpine

```sh
python3 -B scripts/xavier_alpine.py --storage --smoke
```

This opt-in image uses the normal four-CPU RAM root. Build inputs
are the [Alpine fixture](../../compat/alpine/ram/README.md) and the
pinned musl-dev and GCC packages in the same directory. The compiler
runtime links a static copy of [storage-read](../../compat/xavier/storage-read.c)
that can also run under Linux. The outputs are under
`target/xavier/storage-alpine/`. Use the Alpine CBoot arguments and
the matching `Image` and `alpine.cpio` in a separate boot option.

On the Xavier the boot CPU maps 18 privileged register pages and
keeps five DMA pages inside the kernel image. The board personality
recognizes the two drives before it starts init. A valid GPT adds
one read-only block node per occupied slot. QEMU virt skips the
Tegra hardware. On real hardware, run

```sh
storage-read /dev/mmcblk0 /dev/mmcblk0p1
storage-read /dev/nvme0n1 /dev/nvme0n1p1
```

Each call verifies both GPT headers and arrays, compares the whole
device and partition views of the ext4 superblock, and checks reads,
seeks and short reads at EOF. The first number on the size line
is the drive capacity in bytes and the second is the partition
capacity. These nodes do not provide writes or a disk root.

On the [first physical run](../../compat/results/xavier-20270101/alpine-drives/README.md)
all 42 eMMC partitions and the single NVMe partition appeared. Both
invocations passed. The board rebooted to Ubuntu, where the same five
sample reads matched Keruba byte for byte by SHA-256.

### Onboard Ethernet

```sh
cargo fetch --locked --manifest-path kernel/xavier-net/Cargo.toml
python3 -B scripts/xavier_alpine.py --ethernet --smoke
```

The first command primes the separate [board workspace](../xavier-net/Cargo.toml).
It pins the upstream [TCP timer fix](https://github.com/smoltcp-rs/smoltcp/pull/1219)
for a receiver that closes and reopens its window with data in flight.
The regular guest bootstrap still uses its recorded crates.io dependencies.

The offline build writes `target/xavier/ethernet-alpine/{Image,alpine.cpio}`. It
includes the storage profile. A physical boot takes over the wired
port and starts DHCPv4, so use a development network and keep the
serial console available. The QEMU rehearsal uses a restricted virtual
network with a VirtIO pair. It does not exercise the real controller.

The [driver](eqos.rs) polls one queue each way. The boot CPU owns
the descriptor rings and frame buffers in the kernel image. The
[board check](ethernet_map.rs) requires the R32 register layout,
coherent DMA, the Marvell PHY on MDIO address zero and GPIO PG.05.
The factory MAC comes from the chosen node. Firmware must leave DMA
identity mapped.
A controller failure leaves the RAM shell and disk readers available.

For the controller layout see the [DWMAC4 DMA definitions](https://github.com/torvalds/linux/blob/v6.12/drivers/net/ethernet/stmicro/stmmac/dwmac4_dma.h),
[Tegra pad calibration](https://github.com/torvalds/linux/blob/v6.12/drivers/net/ethernet/stmicro/stmmac/dwmac-dwc-qos-eth.c)
and [U-Boot EQOS implementation](https://github.com/u-boot/u-boot/blob/master/drivers/net/dwc_eth_qos.c).

The [first session](../../compat/results/xavier-20270101/ethernet/README.md)
shows a successful DHCPv4 lease and a TCP transfer with both disks
still usable. To repeat the socket checks with the current build,
run `ifconfig eth0` on the board. Wait for its IPv4 address, then
start the [one-shot peer](../../compat/xavier/ethernet_peer.py)
on a second machine on the same LAN. Use numeric IPv4 addresses.

```sh
python3 -B compat/xavier/ethernet_peer.py "$PEER_IP" "$BOARD_IP"
```

After the peer reports ready, run the following on the board with
the peer's IPv4 address. The [Alpine test program](../../compat/xavier/ethernet.c)
is included in the Ethernet initrd.

```sh
ethernet "$PEER_IP"
cat /proc/net/dev
```

Both ends check the contents of 1-, 61- and 1,472-byte UDP messages
and a 2 MiB TCP transfer in each direction. The peer exits after this
one exchange. It binds only the requested address and accepts test
traffic from the selected board on UDP 18457 and TCP 18458.
To test a slow reader, restart the peer with `--pause-reads` and
run the client again. This requests a 64 KiB receive buffer and
pauses for 80 ms per 256 KiB. Check a packet trace to confirm
whether that host actually advertised a zero window.

### Checking link state and DNS

Alpine can inspect the link, IPv4 addresses and main routing table with
`ip link`, `ip addr`, `ip route` and `route -n`. The route socket provides
read-only dumps. Configuration still uses DHCP or the existing interface
ioctls. No route editing or netlink multicast is implemented. The
[rehearsal](../../scripts/xavier_root.py) checks the same BusyBox tools
on VirtIO and sends ordinary and full-MTU pings to the virtual gateway.
The physical test sent five of each size both ways between the kit and
the Mac Studio. All 20 replies arrived. The echo interface accepts only
unicast IPv4 echo requests. It returns matching replies with the IP header.

When Alpine has no resolver configuration, the Ethernet fixtures link
`/etc/resolv.conf` to `/etc/keruba-resolv.conf`. A small
[init helper](../../compat/xavier/resolver.sh) takes a snapshot of
`/proc/net/pnp` and refreshes it every two seconds if the lease changes.
It stops if you replace the link. It leaves an existing resolver file or
link alone. The kernel also exposes `/proc/net/route`.

This matters for HTTPS. On the first physical checkout, BusyBox
`nslookup` and musl's `getent` read the proc file successfully. curl
timed out. That file reports a length of zero to clients that seek to
the end. A regular file with the same contents let both curl and
`git ls-remote` reach GitHub without a DNS override. The first checkout
had used `getent ahostsv4 github.com` and Git's per-command
`http.curloptResolve`. The Tegra RTC counted seconds from reset on that
boot, so we set UTC with Alpine's `date` before the HTTPS tests.
For a disk made with the earlier proc link, wait for `ifconfig eth0` to
show a lease and check `cat /proc/net/pnp` before taking a snapshot.

### Testing local streams

Build the [AArch64 transfer test](../../compat/xavier/stream-copy.c)
with the same inputs as the storage tests. Run that binary on both
Linux and Keruba.

```sh
python3 -B scripts/xavier_alpine.py --stream-copy stream-copy
chmod +x stream-copy
./stream-copy
```

Each case checks all 893,976 generated bytes and EOF. The first six
combine pipes and local stream sockets with nonblocking `read`, `readv`
and `fread`. The last uses a blocking writer with 16 KiB chunks and a
nonblocking stdio reader. It took 55 writes on Linux. The original
Keruba QEMU run made 115 short writes. After giving each socket room
for one full staged write, Keruba also took 55 writes. The test handles
partial writes in every case. It checks this particular blocking workload
against the Linux result, without assuming every stream write is atomic.
The [send proof](../../verification/unix-send/README.md) checks when a
write can commit and how it wraps in the ring. The queue tests check
that a retry leaves the queued data and file descriptors untouched.

### Timing the allocator and scheduler

The [placement test](../../compat/xavier/mmap-placement.c) allocates 256
single pages with no hint, first on their own and then following 64 MiB
of reserved or writable memory. It frees alternate pages, requests those
addresses again, checks zero fill and verifies the live pages. Only the
allocation and initial data checks are included in `allocate_ns`.

Use an existing Ethernet Image to run each program as PID 1 on four
virtual CPUs. The same option works with `--stream-copy`. Each output
file must be new. Omit `--probe-image` to build a test without booting it.

```sh
image=target/xavier/ethernet-alpine/Image
python3 -B scripts/xavier_alpine.py --mmap-placement mmap-placement --probe-image "$image"
python3 -B scripts/xavier_alpine.py --cpu-timing cpu-timing --probe-image "$image"
chmod +x mmap-placement cpu-timing
```

The [three pairs of QEMU runs](../../compat/results/xavier-20270101/native-build/placement/README.md)
show how much time the old search spent scanning an occupied prefix.
The [proof](../../verification/mmap-placement/README.md) checks when
it is safe to skip those pages.

Copy the two AArch64 binaries to Linux or Keruba on the board to compare
the same work. The [timing program](../../compat/xavier/cpu-timing.c)
counts a fixed sequence of integer operations while a second process
wakes on a 20 ms schedule. Pinning the worker to CPU 1 and the timer
to CPU 0 separates the compute and wakeup measurements.

```sh
./mmap-placement
./cpu-timing -s 5
./cpu-timing -s 5 -c 1 -t 0 -S
./cpu-timing -s 10 -t 0 -H
```

`-S` adds a sleeping thread to the worker process. `-H` measures only
the timer, which can run alongside a build. Compare thread CPU time with
wall time and look at the count and lateness of missed wakeups. The
checksum is comparable only for identical step counts. Performance
varies with clock speed and other work on the host.

The [file mapping test](../../compat/xavier/mmap-file.c) separates the
cost of populating a file, opening it, mapping it, checking each page
and unmapping it. Build the same static program for Linux and Keruba.

```sh
python3 -B scripts/xavier_alpine.py --mmap-file mmap-file
chmod +x mmap-file
./mmap-file /tmp 4
./mmap-file /opt 64
```

The directory selects the filesystem. Choose 4, 16 or 64 MiB according
to the free space there. Use `--read-only` as the last argument to skip
the read/execute mapping on a `noexec` mount. The test never runs the
file contents. It checks for 137 zero bytes after EOF on the final
page, then removes its temporary file and directory.

Keruba stages consecutive blocks for a private ext4 mapping that has
to read from disk. It can load a new range larger than its staging
buffer in batches. When a read fails, the kernel removes the new
pages. Replacing live pages still requires staging all the file bytes
before changing the mapping. The [mapping tests](../linux/src/vm/snapshot.rs)
exercise both paths, including a read failure after two full batches.

### Executing files larger than the cache

A dynamic disk build can read an ELF file's headers and load the segments
in batches. It no longer needs a cached copy of the entire executable or
its interpreter. The RAM budget for the mapped segments and the ELF address
windows still apply. A new image only replaces the running program after
all reads and mappings succeed.

Build the [same static test](../../compat/xavier/exec-disk.c) for Linux
and Keruba and copy it to the test guest. Pass a directory on writable
ext4. The shell case needs procfs mounted at `/proc` and `/dev/fd`
pointing at `/proc/self/fd`, as set up by the current Alpine fixture.

```sh
python3 -B scripts/xavier_alpine.py --exec-disk exec-disk
chmod +x exec-disk
./exec-disk /tmp
```

The program creates two sparse 145 MiB files and removes them afterward.
It checks arguments, the environment, zeroed memory, exit codes and scripts
run through file descriptors. The close-on-exec script case expects
`ENOENT`, since the shell cannot reopen the closed descriptor. All five
checks passed under Linux 6.12.121 and Keruba in Arm QEMU on separate
copies of the same 64 MiB ext4 image. The previous kernel returned
`ENOSPC` on the first ELF launch.

### Build Keruba under Alpine on the Xavier

The [first physical build](../../compat/results/xavier-20270101/native-build/README.md)
ran from the NVMe root. The steps below use the larger ELF window and
Rust's own linker. The old kernel needed a separate Alpine LLD install.
The [build helper](../../compat/xavier/native-build.sh) has also run on
Arm Alpine under Linux. Use a current disk boot, a working DHCP lease,
a correct UTC clock and a fresh RAM workspace. Check that `/opt` is an
unused mountpoint first. The downloaded compiler, checkout, and output
will disappear at reboot.

```sh
date -u
cat /etc/resolv.conf
apk add git curl xz libgcc libstdc++
mount -t tmpfs -o size=4g tmpfs /opt
git clone --depth=1 https://github.com/daeken/Keruba.git /opt/Keruba
cd /opt/Keruba
git fsck --full --no-progress
git rev-parse HEAD
sh compat/xavier/native-build.sh tools
sh compat/xavier/native-build.sh virt
```

The helper downloads five pinned Rust 1.100.1 archives, checks the SHA-256
of each one before unpacking it and uses one Cargo job. The
[linker wrapper](../../compat/xavier/musl-link.sh) lets Cargo build its
host programs without a C compiler. The target uses the repository's
freestanding configuration. `virt` builds the small kernel for the ordinary
Arm QEMU smoke tests and needs no network after toolchain installation.

For the disk-root Xavier image, use the same checkout and run these steps.
`fetch` gets the locked network dependencies. Both kernel builds run offline.

```sh
sh compat/xavier/native-build.sh fetch
sh compat/xavier/native-build.sh xavier
sha256sum /opt/keruba-build/xavier/Image
```

Copy each Image to the host and verify its hash before leaving Alpine.
The helpers never install a kernel or modify the boot menu. With the
[Arm test inputs](../../docs/running.md) and a fresh Alpine fixture
available, check the transferred kernels on the host.

```sh
python3 -B scripts/linux_smoke.py --cpus 4 --pty-exec --kernel virt.Image
python3 -B scripts/xavier_root.py --kernel xavier.Image --smoke alpine.ext4 --out check-xavier
```

The second command snapshots the supplied file, boots it twice on QEMU
`virt` with a private disk copy and records the serial logs. It does not
rebuild the kernel. The virtual test covers the common userspace, disk
and network paths. CBoot, eMMC, PCIe and EQOS still need a physical test.

### Wall time

The [PMIC calendar](pmic_rtc.rs) supplies UTC over the BPMP I²C service.
We set it once under Ubuntu. On two warm boots Keruba read it without
a manual time setting or a network time service. The Mac Studio
recorded when it sent each serial query and received the response.
For a reading of `s` whole seconds, the possible clock offset ranges
from `s - received` to `s + 1 - sent`. Intersecting these intervals
within each short burst of nine readings put all four estimates
within 0.6 seconds of the Studio. The estimate assumes a stable offset
over one burst. Ubuntu read back an eMMC file containing `1798860608`
with that same modification second. We have not tested the battery or
calendar retention with power removed.

### Hardware random bytes

The physical Ethernet profiles also check the R32 security engine node
and request its clock from BPMP. Only the RNG1 register page is mapped
for the boot CPU. The [driver](rng1.rs) owns the hardware mutex for
at most 128 bytes per transaction and polls for completion. It discards
the startup samples and checks for timeouts, alarms, stuck output and
failed cleanup. Any failure discards the whole read and stops the source.
The driver uses the register layout and hardware command sequence
documented by NVIDIA in the R32 [header](https://github.com/OE4T/linux-tegra-4.9/blob/30a11c940a505f333192ea19935e95a4d9f27e98/nvidia/drivers/crypto/tegra-se-elp.h)
and [Linux driver](https://github.com/OE4T/linux-tegra-4.9/blob/30a11c940a505f333192ea19935e95a4d9f27e98/nvidia/drivers/crypto/tegra-se-elp.c).

When present, the source supplies `AT_RANDOM`, `getrandom` and the random
device files independently of link status. If probing fails, the shell
can still start with no `AT_RANDOM`. User requests for random bytes fail.
The clock can vary the network stack's initial state only. QEMU retains
its VirtIO random device. The [simulated hardware tests](rng1_tests.rs)
check driver behavior. They cannot establish the quality of the noise source.

### One SSH session on the Xavier

We logged into Alpine from a Mac Studio over the board's gigabit port.
Dropbear ran on Keruba and returned the kernel release, account, Alpine
version, four CPUs, writable ext4 root and persistence marker. The test
uses an isolated lab LAN, a trusted serial console and disposable keys.
It never installs a service. The [test launcher](../../compat/xavier/ssh-once.c)
checks the tmpfs files, `AT_RANDOM` and two `getrandom` calls, waits up
to a minute for one connection from the specified peer, closes the
listener and runs the pinned public-key-only server in inetd mode.

Use the [NVMe image](#alpine-on-a-writable-nvme-extent) built with
`--dropbear-dir` and a kernel reporting `Keruba RNG1 hardware random bytes ready`.
On the build machine, prepare the launcher. The first run used
Homebrew Clang 21.1.6 (`--clang /opt/homebrew/opt/llvm/bin/clang`).
Copy it and the
[peer program](../../compat/xavier/ssh_peer.py) to the test computer.

```sh
python3 -B scripts/xavier_alpine.py --ssh-launcher ssh-once
```

On the serial console, check the DHCP lease and the hashes of both
programs against [the pins](../../compat/dropbear/artifacts.sha256).
The following commands assume the test image starts with no mount on
`/run`. Stop on any failure. Keep the board's private host key on tmpfs.

```sh
ifconfig eth0
sha256sum /usr/local/bin/dropbear*
umask 077
ulimit -c 0
mount -t tmpfs -o mode=0700,size=8m tmpfs /run
test "$(stat -f -c %t /run)" = 1021994 && mkdir -m 700 /run/board && cd /run/board
/usr/local/bin/dropbearkey -t ed25519 -f host >/dev/null
/usr/local/bin/dropbearkey -y -f host | awk '$1=="ssh-ed25519"{print $1,$2}' >host.pub
sha256sum host.pub
```

Set `PEER` and `BOARD` to the computers' numeric IPv4 addresses on both
machines. On the peer set `PIN` to the public file digest read over serial.
The peer creates a temporary OpenSSH identity, serves its public key
and the launcher, and deletes the temporary directory on exit.

```sh
python3 -Bu ssh_peer.py "$PEER" "$BOARD" "$PIN" ./ssh-once
```

On the serial console, set `BUNDLE` to the SHA-256 digest printed by
the peer. Verify it before extracting or executing anything. The final
command sends the **public** host key. The peer checks its pin and uses
strict host key checking for the SSH session.

```sh
wget -q -O once.tar "http://$PEER:18458/once"
echo "$BUNDLE  once.tar" | sha256sum -c - && tar xf once.tar
nc -n -w 5 "$PEER" 18458 <host.pub && ./ssh-once "$BOARD" "$PEER"
```

The optional `--pty` peer mode requests an interactive shell. Mount
`devpts` first with `mount -t devpts devpts /dev/pts`. The peer waits
for each prompt and checks terminal resizing, the PTY name, the shell's
parent, Alpine, the mounted filesystem, the marker and exit status 23.
Run a command on the serial console afterwards to check its job control.

For a binary round trip, put [root_peer.py](../../compat/xavier/root_peer.py)
beside the peer program. Use `--transfer save` once on a fresh test root.
This writes 2,097,289 bytes to a temporary file under `/var/lib`, calls
`fsync`, renames the file to `xavier-ssh.bin`, syncs it and returns it
over the channel. The peer checks all bytes. Use `--transfer read-back`
after a reboot to check the saved file without writing another copy.
Each run needs a fresh client key. Repeat the bundle exchange with
a new temporary tar name after removing the previous launcher and
`authorized_keys` from the RAM directory.

Check the client transcript and exit status on both machines. Return
to `/` and unmount `/run` before shutting down. No SSH key belongs on
the persistent root disk.

### Alpine on a writable NVMe extent

This opt-in [root profile](../linux/src/xavier/root.rs) runs Alpine's
`/sbin/init` from an ext4 image. It keeps the existing disk ABI.
`/dev/vda` denotes the root filesystem. QEMU supplies a VirtIO disk.
On the Xavier, PCIe and NVMe supply the same 4 KiB block operations.
The physical profile owns the controller until the last flush and
does not register raw disk endpoints. A separate [eMMC selection](#alpine-on-a-guarded-emmc-extent)
uses the same block interface.

Build a fresh [Alpine fixture](../../compat/xavier/alpine_ext4.py) with the
cached minirootfs, musl toolchain and offline ext4 formatter. The smoke test
runs the kernel twice on a temporary copy. It checks for a persistent file,
the requested CPUs in sysfs and two clean shutdowns. It leaves the source
intact. The default rehearsal uses four CPUs. Pass `--cpus 8` to the root
script to exercise every worker, or `--cpus 2` for a single worker.

```sh
cargo fetch --locked --manifest-path kernel/xavier-net/Cargo.toml
python3 -B compat/xavier/alpine_ext4.py alpine.ext4
python3 -B scripts/xavier_root.py --smoke alpine.ext4
python3 -B -m unittest discover -s compat/xavier -p test_root_file.py
cargo test --offline --locked --manifest-path kernel/xavier-net/Cargo.toml \
    --target "$(rustc -vV | awk '/^host: /{ print $2 }')" --features xavier-root,paired
```

To exercise the same storage and scheduler code without Ethernet, run
`python3 -B scripts/xavier_root.py --storage-only --cpus 8 --smoke alpine.ext4`.
This builds `target/xavier/root-storage/Image` from the root workspace.
Given the Rust toolchain, target and Alpine fixture, it needs no Cargo
downloads. QEMU supplies only a VirtIO disk. Both boots still require
eight CPU identities, the expected sysfs range, twenty concurrent
children, a persistent marker and a complete shutdown. The linked
[scheduler checks](../../verification/selection/README.md) use this
profile for the eight-CPU, 64-slot configuration.

The disk-root build has **64 task slots** for processes and threads.
Weston, the terminal and Mesa each start several workers. Together
with two EGL windows they could leave too few of the original 32
slots to launch a CUDA client. The [pthread test](../../compat/xavier/threads/README.md)
checks creation, wake and reuse against the task directories in procfs.
The kernel still has 40 sets of page tables in its low image window.
Threads can share a set. A new process or an exec that needs another
set can run out of them before all 64 task slots are occupied.

For a manual SSH exercise, the optional `--dropbear-dir DIR` on
`alpine_ext4.py` installs only the two pinned AArch64 executables
`dropbear` and `dropbearkey` under `/usr/local/bin`. The generator
checks both against the [build manifest](../../compat/dropbear/artifacts.sha256)
before formatting. It creates no keys, changes no accounts and leaves
the server stopped.

The board experiment needs a dedicated, private file on a clean ext4
`nvme0n1p1` with 512-byte sectors. On Linux, as the owner, use
`python3 compat/xavier/root_file.py create alpine.ext4 "$DEST"`
with a new file name. This copies the image between two 4 KiB guard
pages, syncs it and checks for a single, fully written extent. Save
the verification output privately. Repeat the check with
`python3 compat/xavier/root_file.py check "$DEST"` immediately
before an orderly reboot. A changed or fragmented extent is unusable.

For a separate, non-default CBoot entry, use the new
`target/xavier/root-alpine/Image`, omit the initrd and pass
`root=/dev/vda rootfstype=ext4 rw init=/sbin/init keruba.cpus=4`
plus the exact `keruba.nvme=` argument from the check. Do not inherit
a second root configuration. Keep Linux's default entry intact.

Never move, copy over, defragment, truncate or delete the backing
file while the entry is in use. The containing filesystem must
remain offline and unchanged during the entire Keruba boot. The
guards check geometry, location, token and UUID. They cannot pin the
file on a running Linux system or recover a damaged host filesystem.
Use disposable storage. After returning to Linux, run
`python3 compat/xavier/root_file.py check "$DEST" --extract after.ext4`
and `e2fsck -fn after.ext4`. Compare both guards and the contents of
`/var/lib/xavier-ext4-marker`. A second Keruba boot must report
`xavier-ext4: marker persisted`.

For a round trip through the disk, start the [fixed-content peer](../../compat/xavier/root_peer.py)
on the Studio with `python3 compat/xavier/root_peer.py "$PEER_IP" "$BOARD_IP"`.
In Alpine, set `PEER_IP` to the Studio's address. Work in `/var/lib` on
the ext4 filesystem. Stop if a command fails.

```sh
cd /var/lib
wget -qO wire.part "http://$PEER_IP:18456/disk"
sha256sum wire.part
fsync wire.part && mv wire.part keruba-wire.bin && sync
```

Check the size and digest against the peer. After a new boot, start the
same peer with the current lease and `--receive`, then run
`nc -n -w 15 "$PEER_IP" 18458 < /var/lib/keruba-wire.bin`.
The peer compares the data stream with the same byte pattern.
The expected length of 2 MiB plus 137 bytes exercises a partial last
block on both boots.

### Alpine on a guarded eMMC extent

The same image also accepts a single `keruba.emmc=` placement. On the
physical kit, CBoot loaded the kernel from eMMC and Keruba mounted
the guarded file on that same device as writable ext4. No initrd or
NVMe controller was needed. The raw device probe remains read-only.

Use the same offline procedure as for NVMe, including a dedicated
contiguous file, the final placement check, a separate boot entry and
a post-boot filesystem check. Choose a new file on the ext4 `APP`
partition, `mmcblk0p1`. These are the corresponding Linux commands.

```sh
python3 compat/xavier/root_file.py --emmc create alpine.ext4 "$DEST"
python3 compat/xavier/root_file.py --emmc check "$DEST"
# After rebooting to Linux
python3 compat/xavier/root_file.py --emmc check "$DEST" --extract after.ext4
e2fsck -fn after.ext4
```

Give CBoot only the resulting `keruba.emmc=` placement. Mixing it with
`keruba.nvme=` or repeating either argument refuses the mount. The
two media use different guard signatures. Keruba checks the primary
GPT, all partition bounds and the first slot's name and attributes,
then validates the two guards against the inner superblock and the
placement. The [window proof](../../verification/xavier-root-window/README.md)
covers translation to eight consecutive 512-byte sectors on both media.

For this root the [SDMMC4 driver](emmc.rs) keeps the 102 MHz clock
and bus timing that CBoot used to read the kernel. Returning to legacy
one-bit mode timed out at CMD1. [NVIDIA’s R32 CBoot source](https://developer.nvidia.com/downloads/embedded/l4t/r32_release_v7.4/sources/t186/cboot_src_t19x.tbz2)
sets the card address to 2 in `drivers/sdmmc/tegrabl_sdmmc_protocol.c`.
Keruba checks EXT_CSD for a high-capacity, sector-addressed USER area
and accepts the address only after CMD13 reports the ready transfer
state. The ordinary read-only handoff never grants write access.
The driver checks for a ready card before and after each single-sector
PIO write. It programs a 512-byte block and a count of one. CMD24
enables the block count and still requires Transfer Complete, idle
data lines and a ready CMD13 response. If the eMMC cache is enabled,
a flush sends the EXT_CSD flush command and waits
for the card to finish programming. A failed request stops further
filesystem operations. A 4 KiB write can still be partial on error or
power loss. No eMMC boot partition, hardware partition configuration
or card cache setting is changed.

**Intermittent write timeout.** During graphics testing, boots 151
and 154 stopped on CMD24 at the first filesystem write. Both refused
the mount and returned to Ubuntu. On 154, after 500 ms the controller
still reported a write in progress (`PRESENT=0x01fb01f6`). DAT0 was
high and `INT_STATUS` was zero. Ubuntu checked the mappings, guards
and filesystem. The entire test image was identical to the one after
boot 153. The same kernel image booted Alpine on 155.

These runs predate enabling the count on single-sector writes. That
change matches the transfer setup in [Linux's SDHCI driver](https://github.com/torvalds/linux/blob/v6.12/drivers/mmc/host/sdhci.c).
Boots 156 and 157 completed with that change. **Boot 158 failed again.**
Its controller reported the same present state, no interrupt, an
eight-bit bus with PIO selected (`HOST_CONTROL=0x20`), transfer mode
`0x02`, a 512-byte block and count one. The entire guarded image
matched boot 157 after Ubuntu checked the filesystem. Enabling the
count was insufficient. Keruba never retries a write of uncertain status.

Boot 159 reset both command and data paths on an idle controller before
the first write. The inherited host mode `0x3005` and enhanced strobe
survived, but the write timed out again. The guarded disk was identical.
On boot 160, `25cbeec8` instead refreshed pad drive calibration before
the first transmission. This follows the [Tegra driver’s calibration
sequence](https://github.com/torvalds/linux/blob/v6.12/drivers/mmc/host/sdhci-tegra.c#L480-L541)
with the bootloader's existing offsets. Keruba gates the card clock
while calibrating, restores it even on timeout, rechecks the mode
and requires a fresh ready CMD13. It leaves the tap, trim and bus
frequency unchanged. The first write completed in 42.7 ms. That boot
alone cannot establish the cause or frequency of the earlier timeouts.

Boot 162 timed out again with the calibrated kernel. In `97b79a0f`
Keruba allows the existing two-second CMD24 poll budget to cover a
still-active transmit as well as a card holding DAT0 low. At 500 ms,
the [host status bits](https://github.com/torvalds/linux/blob/v6.12/drivers/mmc/host/sdhci.h#L60-L66)
must show an inhibited data line and an active write, with no other
command, read or buffer readiness, for the high-DAT0 case to qualify.
This extends the wait only. Any controller error takes precedence.
Success still requires Transfer Complete, idle lines and a ready CMD13.

On [boots 163–172](../../compat/results/xavier-20270101/emmc-first-write/README.md)
all ten first writes completed. The controller was in the same state as
the prior timeout at 500 ms on three of those boots. All three went on to
report a zero block count and Transfer Complete. The sample covers
warm starts of one board. We cannot tell whether any interrupted
transfer would have finished or how far the latency can extend.

Boot 171 also wrote and synced an 8,389,156-byte file before launching
Sway. Ubuntu, the host Mac and a second Keruba boot each verified its
contents. Boot 172 removed the test file after another digest check.
[The script](../../compat/xavier/emmc-roundtrip.sh) uses the original
eMMC transfer as its input. The shutdown line for SDMMC4 counts
successful 512-byte writes and reports the longest full call, both
overall and excluding the first write.
