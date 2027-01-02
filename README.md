# Keruba

Keruba is an experimental operating system kernel written from scratch in
Rust. Its goal is to run ordinary Linux programs unchanged. Today you can
**boot Ubuntu Server 26.04.1 LTS and Alpine 3.25.1 on both AArch64
and x86-64** in QEMU. Ubuntu starts its own systemd, runs journald
and gives you a local Bash prompt with Python 3.14.4. Alpine starts
OpenRC, lets you log in over SSH and installs packages with `apk`.
Both distributions boot from writable ext4 disks.

**Alpine 3.25.1 boots on a physical Jetson AGX Xavier.** See the
[hardware table](kernel/xavier/README.md#hardware-status) for the devices
we have tested on the board and the ones still missing. **All eight
Carmel cores run userspace.** Alpine saw CPUs 0–7. Five thread tests
passed eleven times each. All eight CPUs took timer interrupts, and
the [busy shutdown test](kernel/xavier/README.md#multicore-test)
parked all seven secondary cores before reset.

**Vulkan, OpenGL ES and CUDA run together on a Wayland desktop.**
The Jetson captured its own 1080p HDMI output while Sway tiled an
Alpine terminal, a Vulkan cube, glmark2’s jellyfish and a knot
rendered by CUDA. The [recording](compat/results/xavier-20270101/gpu/sway-trio/sway-keruba-gpu.mp4)
shows all three applications moving. CUDA produced 240 frames,
and [a second pass over the same 120 views](compat/results/xavier-20270101/gpu/sway-trio/README.md)
matched every byte. Keruba submits one GPU batch at a time.

![Alpine, CUDA, Vulkan and OpenGL ES under Sway on Keruba](compat/results/xavier-20270101/gpu/sway-trio/sway-keruba-desktop.png)

**Try it on the development Xavier.** Choose **8 · Keruba desktop**
at the serial boot menu. At `keruba-alpine$`, run the following command.

```sh
keruba-desktop demo --cuda --capture
```

The [desktop image](compat/xavier/sway/README.md#boot-with-the-desktop-files-already-installed)
has all the software on NVMe. It unpacks into RAM, runs the three
applications under Sway, records eight seconds of HDMI and returns
to the shell. Copy the recording out before shutting down. Ubuntu
remains the default boot entry. The [two-boot test](compat/results/xavier-20270101/gpu/offline-desktop/README.md)
also covers the smaller demo without CUDA or the recording tool.

For an interactive desktop, type [`keruba-desktop console`](compat/xavier/sway/README.md#control-sway-over-serial).
Watch HDMI and use the serial keyboard to type into Sway. Press
**Ctrl+]** then **Enter** to open a terminal, **Ctrl+]** then **p**
to save a still, or **Ctrl+]** then **x** to quit. The
[interactive run](compat/results/xavier-20270101/gpu/serial-desktop/README.md)
opened three terminals and ran both Mesa demos together.

**[Keruba Display](compat/xavier/display/README.md)** lets us boot and
operate the development Xavier from an Apple Silicon Mac. It shows
the board’s HDMI signal over SSH and sends keyboard and mouse input
through the serial adapter. With the optional Wayland controller you
can [point, click, drag and scroll](compat/results/xavier-20270101/gpu/mac-pointer/README.md)
directly in the video. The Mac window reached a live terminal in 91 seconds.
Its **GPU demo** button launched all three programs, which passed.
Use 540p for motion and 1080p for small text. The Jetson keeps its
display at 1080p in either case.

**[Explore Tide](compat/xavier/cuda/tide/README.md#explore-tide-on-the-xavier)**
opens a fullscreen CUDA scene in a fresh Mac session. Drag to rotate
the trefoil, scroll to zoom and press Space to pause. R resets the
view and Escape returns to the terminal. In our [recorded test](compat/results/xavier-20270101/gpu/interactive-tide/README.md),
two resets restored every byte of a paused image. The original 240-frame test
still passed. The viewer can slow to about two frames per second
when most of the picture changes.

The [first attempt](compat/results/xavier-20270101/gpu/live-display/README.md)
lost the stream to a two-minute timeout. With a separate time limit
for the viewer, [two complete sessions](compat/results/xavier-20270101/gpu/display-session/README.md)
delivered 911 frames at 540p and 603 at 1080p. The feed slows under GPU load.
The app depends on the lab’s capture card, serial host, network and
private boot configuration.

Sway and [Weston](compat/xavier/weston/DESKTOP.md) both use Mesa Zink
and NVK on the integrated GPU.
[Weston also ran the three applications](compat/results/xavier-20270101/gpu/desktop-threads/README.md).
Serial input uses a virtual keyboard and mouse. Firmware still sets the
HDMI mode. After a change to how long Keruba waits for eMMC writes,
[ten consecutive warm boots](compat/results/xavier-20270101/emmc-first-write/README.md)
reached Alpine on this board.

We installed four local packages with
`apk`, ran `jq` and `tree`, and verified **30 GiB twice**
in one process. Each unmap restored the exact free-memory count.
On that boot, [one directory held a million live files](compat/results/xavier-20270101/memory/README.md).
We replaced half of them and checked all million again. Parent and
child also shared a 2 GiB mapping in both directions.
The [RAM root](compat/alpine/ram/README.md) boots from eMMC. **Alpine
can read the real eMMC and the 512 GB NVMe SSD through Keruba.**
Keruba trained the
PCIe Gen 3 ×4 link and exposed all 43 partitions as read-only
block devices. [The same program on Ubuntu and Keruba](compat/results/xavier-20270101/alpine-drives/README.md)
verified both copies of each partition table and read both ext4
superblocks. All five sampled SHA-256 digests matched, including
a read 384 GiB into the SSD partition.

**Alpine now also boots from writable ext4 on the physical SSD.**
CBoot loads the kernel from eMMC, with no initrd. The kernel mounts
[a dedicated 64 MiB filesystem](kernel/xavier/README.md#alpine-on-a-writable-nvme-extent)
inside a guarded, contiguous file on the NVMe drive. Alpine downloaded
2,097,289 bytes over Ethernet and synced the file. After a reboot into
Ubuntu and a second Keruba boot, the Mac Studio got every byte back.
[The physical boot record](compat/results/xavier-20270101/nvme-root/README.md)
includes the first refusal and both successful runs. Ubuntu checked
the guards and ran `e2fsck` after each success. We also
[proved the bounds of each 4 KiB request](verification/xavier-root-window/README.md)
in the same Rust code that translates disk addresses.

**Alpine can also boot from [writable eMMC](kernel/xavier/README.md#alpine-on-a-guarded-emmc-extent).**
The [first run](compat/results/xavier-20270101/emmc-root/README.md)
wrote a marker, a 2,097,289-byte download and a sparse
file with two hard links. After a reboot through Ubuntu, Alpine on
eight cores sent every byte of the download back to the Mac Studio.
After each run Ubuntu checked both guards, matched all 16,386 pages
to a direct read and ran all five passes of `e2fsck`. Both storage
drivers restrict writes to the selected test filesystem. Ubuntu
remains the default boot entry. Keruba refused several mounts when
the first write took longer than 500 ms. The controller can still
have a block in flight at that point. Keruba now waits up to two
seconds for a pending transfer and requires the completion interrupt.
The [boot log](compat/results/xavier-20270101/emmc-first-write/README.md)
includes the failed attempts. On [boots 171 and 172](compat/results/xavier-20270101/emmc-first-write/README.md#larger-file-on-boots-171-and-172),
an 8,389,156-byte file survived a Sway session and reboots through
Ubuntu and back to Alpine. Long-term reliability is still open.

**The board keeps UTC across warm reboots.** Keruba read the MAX20024
calendar at each boot. Across 36 readings on the two eMMC boots,
Alpine’s clock stayed within 0.6 seconds of the Studio’s clock.
Ubuntu also read back the correct timestamp on an eMMC file.
We have yet to measure long-term drift or retention without power.

**Keruba captured the Xavier’s own boot screen over HDMI.**
CBoot drew the NVIDIA logo. Keruba brought up the [HD60 Pro in
the PCIe slot](kernel/xavier/README.md#hdmi-input), locked to
1920×1080 RGB at 60 Hz and saved [the first frame](compat/results/xavier-20270101/hdmi/README.md)
in RAM. Alpine sent it over Ethernet. All 3,110,472 bytes matched on
the board and both Macs. A [Linux V4L2 client](compat/xavier/hdmi-read.c)
then read 3,600 live frames from `/dev/video0` in 71.929 seconds.
After a [program loader change](compat/results/xavier-20270101/hdmi/timing/README.md)
the same test took **60.855 seconds, or 59.16 frames per second**.
Both tests used a still picture.

**We’ve seen Keruba change the screen through the real cable.**
Keruba painted a [two-minute test card](compat/results/xavier-20270101/hdmi/loopback/README.md)
in the framebuffer CBoot left running. Two recordings caught the
moving light in all 16 positions, with some skipped steps. When
Keruba put the original pixels back, a fresh HDMI capture matched
the boot picture byte for byte. The console still uses serial.

[Watch the live HDMI preview](compat/results/xavier-20270101/hdmi/monitor/preview.mp4)
that the Studio received over Ethernet. A separate [full-resolution
test](compat/results/xavier-20270101/hdmi/monitor/README.md) read 3,600
pictures in 60.539 seconds. Every sampled color and gray level matched,
and the marker advanced 242 times in order. We also sent a preview of
the restored boot screen over SSH.

![Keruba test card captured by Alpine through the HD60 Pro](compat/results/xavier-20270101/hdmi/loopback/first-pattern.png)

**Keruba runs commands on the Xavier GPU.** The [first command](compat/results/xavier-20270101/gpu/copy/README.md)
copied 64 bytes between two pages and wrote a completion value.
Keruba checked the data and the untouched words on both sides.
On the next boot the [GV11B copy engine](kernel/xavier/README.md#integrated-gpu)
drew overlapping rectangles in memory. All 1,024 pixels matched.
The test card above comes from the CPU. The [sunset below](compat/results/xavier-20270101/gpu/sunset/README.md)
came from the GPU, which drew 2,181 rectangles directly into the live
display buffer. Every pixel matched. The board captured this picture
through its own HDMI cable.

![First GPU-drawn picture captured on Xavier](compat/results/xavier-20270101/gpu/sunset/first-sunset.png)

**Linux applications can now put pixels on the Xavier’s screen.** A
[libdrm program](compat/xavier/kms-demo.c) opened `/dev/dri/card0`, drew
into two mapped buffers, and asked Keruba to display them in turn.
The GPU copied each frame. The [seven HDMI captures and replay
checker](compat/results/xavier-20270101/gpu/kms/README.md) follow the
moving marker through the cable. The first fast run delivered 240
flip events at about 13–14 frames per second. Debian’s unmodified
[`modetest` and `kmscube`](compat/results/xavier-20270101/gpu/mesa/README.md)
also ran. The [rotating cube](compat/results/xavier-20270101/gpu/mesa/cube-samples.mp4)
uses Mesa’s CPU renderer for OpenGL ES and hardware copies for output.
Keruba now [keeps the GPU queue open across frames](compat/results/xavier-20270101/gpu/stream/README.md).
With two pictures drawn ahead of time, the application received about
50 completions per second. Applications can [wait for the 59.94 Hz
display refresh](compat/results/xavier-20270101/gpu/vblank/README.md).
Copies can still tear.

**The Xavier's 3D engine has drawn its first pixels.** Keruba
[started the graphics controllers](compat/results/xavier-20270101/gpu/controllers/README.md),
saved a 228,608-byte graphics context and [cleared a rectangle in
hardware](compat/results/xavier-20270101/gpu/clear/README.md). Exactly
1,702 pixels changed and all 4,096 passed the check. That operation
uses fixed-function hardware.

**Linux programs can submit work to the GPU.** On the real board, Debian's
Vulkan driver [found GV11B, picked a graphics queue and allocated its
first buffers](compat/results/xavier-20270101/gpu/render-node/README.md)
through Keruba's new `/dev/dri/renderD128`. A [Linux program](compat/xavier/render/README.md)
then drew two rectangles on the 3D engine. It [switched channels and drew
again](compat/results/xavier-20270101/gpu/exec/README.md) using the first
channel’s saved color and bounds.
All five readbacks matched, including the untouched memory on both sides.

**Mesa runs hardware 3D on Keruba.** Debian's unmodified Mesa 25.0.7 NVK
driver ran a [Vulkan program](compat/xavier/nvk/README.md) on the integrated
Volta GPU. A vertex shader placed the triangle and a fragment shader drew
the checkerboard. The first three runs produced [the same image](compat/results/xavier-20270101/gpu/nvk/README.md).
All 4,096 pixels and 1,152 guard bytes matched every time. The image below
is the first 64 × 64 offscreen readback, enlarged eight times. Mesa marks
this Tegra path experimental. These tests cover a small part of Vulkan.

![First hardware Vulkan triangle on Keruba](compat/results/xavier-20270101/gpu/nvk/first-nvk-triangle.png)

**The GPU drew a moving 3D scene.** [Orbital Dawn](compat/results/xavier-20270101/gpu/orbit/README.md)
shows a rotating satellite over five mountain ridges. The GPU drew
241 offscreen frames. Each of the 120 poses repeated exactly on the
second turn. In the [first live run](compat/results/xavier-20270101/gpu/live/README.md),
one program kept Vulkan and HDMI open together. It rendered 135 frames
at 960 × 540, copied them through CPU-visible memory and presented them at
1080p. The Xavier recorded its own HDMI output with the PCIe capture card.
Afterward the screen matched its boot image byte for byte.

[Watch eight seconds of live HDMI output](compat/results/xavier-20270101/gpu/live/orbital-live.mp4)

![Six moments from the Xavier’s own HDMI capture](compat/results/xavier-20270101/gpu/live/orbital-live.png)

**OpenGL ES runs on the GPU too.** Mesa 26.1.6 reported EGL 1.5 and
OpenGL ES 3.2. Its Zink driver translated the draw into Vulkan commands
for NVK. The [lighthouse test](compat/results/xavier-20270101/gpu/zink/README.md)
ran twice, and all 24,576 pixels matched the reference both times.
This was an offscreen test.

**A stock OpenGL application can drive HDMI directly.** With no
compositor running, Debian’s `kmscube` drew a shaded cube on the
Xavier through Mesa’s GBM, Zink and NVK. [Watch the first recording](compat/results/xavier-20270101/gpu/kmscube/kmscube-live.mp4).
After fixing page flip timing, we ran a [controlled 1080p comparison](compat/results/xavier-20270101/gpu/scanout/README.md).
Batching the memory mappings and using Arm NEON for color conversion
cut median CPU frame preparation from 12.56 to 5.03 ms. Median cube
throughput rose from 28.38 to 30.82 fps over three runs per kernel.
In a [second comparison](compat/results/xavier-20270101/gpu/scanout/README.md#combining-the-snapshot-and-color-conversion),
Keruba converted the pixels while copying them from the application.
That cut median preparation from 4.99 to 4.08 ms. The cube went from
33.09 to 37.26 fps over five runs per kernel. All seven reference
images still matched byte for byte on HDMI.

**Wayland runs with hardware 3D on HDMI.** Stock Weston 14 now drives
the Xavier’s HDMI output through its native DRM backend. The compositor
and a separate client both use the GPU. Keruba still stages the finished
frame in memory and uses the GPU copy engine to update the display.
After a [timing failure in the first direct run](compat/results/xavier-20270101/gpu/wayland-drm/README.md),
we put page flips and refresh queries on the same clock. In the
[repeat test](compat/results/xavier-20270101/gpu/wayland-refresh/README.md)
one Weston session ran the EGL triangle, a shared-memory pattern,
a 160-frame Vulkan cube, two glmark2 runs and three more EGL clients.
The jellyfish scene reached 16 fps at 1920 × 1080. Weston exited
cleanly and restored the exact boot image.

[Watch eight seconds of Wayland on the Xavier’s HDMI output](compat/results/xavier-20270101/gpu/wayland-refresh/wayland-jelly.mp4)

![Six HDMI samples from glmark2 in native Weston](compat/results/xavier-20270101/gpu/wayland-refresh/wayland-jelly.png)

We got there in stages. The [headless tests](compat/results/xavier-20270101/gpu/wayland/README.md)
led to [the first pattern on HDMI](compat/results/xavier-20270101/gpu/wayland-hdmi/README.md).
[The first shared GPU buffers](compat/results/xavier-20270101/gpu/wayland-prime/README.md)
travelled over a Unix socket. In that earlier test a
[Weston module](compat/xavier/weston-hdmi/README.md) copied the finished
images through the CPU for display on HDMI.

In a separate run, Orbital Dawn ran alongside Weston in its own GPU context. The
client shared pixels through system RAM. [All 156 source images](compat/results/xavier-20270101/gpu/wayland-dual/README.md)
matched the earlier offscreen results. Weston sent 88 changed images
to HDMI and restored the original screen.

[Watch the Wayland scene on the Xavier’s HDMI output](compat/results/xavier-20270101/gpu/wayland-dual/wayland-live.mp4)

**Hardware compute works through Vulkan.** On the Xavier, Mesa’s NVK
driver dispatched [a vector addition on the GPU](compat/results/xavier-20270101/gpu/compute/README.md)
and got all 257 sums right. Both inputs and the guards around the result
stayed intact. Three more runs passed with the shader cache disabled.

**CUDA 10.2 runs on Keruba.** On the physical Jetson, NVIDIA’s
unmodified driver compiled our PTX for the Xavier GPU, launched a kernel
and copied the answers back. **All 257 sums matched and both guard words
stayed intact.** [The first successful run](compat/results/xavier-20270101/gpu/cuda/keruba-137.txt)
and three fresh processes produced identical output with the compiler’s
disk cache disabled.

**CUDA also draws a live Wayland animation.** In [Tide](compat/results/xavier-20270101/gpu/cuda-tide/README.md),
CUDA traces a rotating knot and its reflection in the water. Weston
uses the same GPU to composite the window on HDMI. A separate render
of all 240 source frames matched Ubuntu’s SHA-256 across nearly 498 MB.
The [latest client](compat/results/xavier-20270101/gpu/cuda-tide/README.md#direct-cuda-writes-on-boot-143)
lets CUDA write the pixels directly into two buffers that Weston
imports on the GPU. It presented all **240 frames at about 10.2
frames per second** and received every buffer back. The application
still checks the pixels on the CPU and the kernel stages the final
display image.

[Watch the CUDA and Wayland HDMI capture](compat/results/xavier-20270101/gpu/cuda-tide/cuda-dmabuf.mp4)

![Six samples of the CUDA buffers imported by Weston](compat/results/xavier-20270101/gpu/cuda-tide/cuda-dmabuf.png)

**CUDA C++ programs can coordinate two streams.** A program built with
`nvcc` multiplies two matrices using shared memory and thread barriers.
A second stream waits for the product and adds a column bias. All
1,591 products and 1,591 final results matched the CPU reference with
both pinned and pageable host memory. The [hardware record](compat/results/xavier-20270101/gpu/cuda-runtime/README.md)
includes the first failures, the [fix](https://github.com/daeken/Keruba/commit/cc4a8f30)
and the matching Vulkan run. These tests use Jetson Linux R32.6.1 CUDA
10.2 libraries. Keruba still submits one batch at a time.

**The desktop now runs Mesa and CUDA applications together.** The
[first windowed desktop](compat/results/xavier-20270101/gpu/desktop/README.md)
could show an Alpine terminal and one GPU application. Starting another
GPU client exhausted its queues. Keruba now allocates queues according
to the driver each client uses. In [both launch orders](compat/results/xavier-20270101/gpu/desktop-mixed/README.md)
the triangle kept spinning while CUDA drew all 240 frames of Tide.
Weston composited both windows on the same GPU.

[Watch the Xavier’s HDMI recording](compat/results/xavier-20270101/gpu/desktop-mixed/keruba-desktop-3d.mp4)

![The Alpine terminal on the Keruba Wayland desktop](compat/results/xavier-20270101/gpu/desktop-mixed/sunrise-146.png)

**The terminal accepts keyboard input.** On the Xavier, a
[virtual keyboard and mouse](compat/results/xavier-20270101/gpu/input/README.md)
sent events through Keruba’s evdev driver and libinput to stock Weston.
You can [watch the terminal run `uname -a`](compat/results/xavier-20270101/gpu/input/keruba-input.mp4)
and print the Keruba release. This was a fixed input sequence.
Physical USB keyboards and mice are still untested.

**NVIDIA’s cuBLAS library runs too.** One matrix product and a batch
of three gave [884 exact results](compat/results/xavier-20270101/gpu/cuda-blas/README.md).
The test checks every output, both inputs and the padding around them.
All four runs printed the same results as Jetson Linux.

The [first comparison](compat/results/xavier-20270101/gpu/cuda/README.md)
used the same executable on Ubuntu and Keruba. Initially Keruba stopped
at `cuInit`. By [boot 127](compat/results/xavier-20270101/gpu/cuda/keruba-127.txt)
the driver could identify the integrated GPU. [Platform atomics, cached
command buffers and watchdog controls](compat/results/xavier-20270101/gpu/tegra-cache/README.md)
followed. The final steps to a CUDA context were
[GPU message pages and compute preemption settings](compat/results/xavier-20270101/gpu/tegra-context/README.md).
We checked mode changes and continued queue progress. We have yet to
measure an interruption in the middle of a running kernel.

[Queue timeslices, hardware completion counters and compute setup](compat/results/xavier-20270101/gpu/tegra-submit/README.md)
also matched Jetson Linux twice. An application can ask for a completion
counter with an empty submission, then make the next submission wait for
that value. The GPU signaled both completions. All five compute settings
tested left the surrounding memory intact.

[Five live queues, dedicated GPU copies and 3D notifications](compat/results/xavier-20270101/gpu/tegra-ce2/README.md)
also matched Jetson Linux twice. Keruba can replace one queue while the
other four stay open, switch between graphics work and the dedicated
copy engine, and wake a waiting application when the 3D engine writes
its report. The driver runs these batches one at a time.

Keruba supports the
[first Tegra controls and memory mappings](compat/results/xavier-20270101/gpu/tegra-control/README.md).
The same test programs on Linux and Keruba shared 64 KiB between two
CPU mappings and mapped those pages into GPU address space. On the
next boot the [first Tegra command submission](compat/results/xavier-20270101/gpu/tegra-queues/README.md)
made the GPU write a known value and signal completion. All four
runs passed. The setup, notification and initial submission logs
matched NVIDIA Linux byte for byte. Keruba can also read the GPU
clock and map the synchronization counters read-only.

On the [next two boots](compat/results/xavier-20270101/gpu/tegra-user/README.md),
Keruba matched Linux’s counter reads, waits and poll events. A program
then submitted work through its own command queue. Keruba checked
each entry before handing it to the GPU. All nine runs returned the
expected value and left the surrounding memory intact.

The GPU can also [advance its channel’s own counter](compat/results/xavier-20270101/gpu/tegra-sync/README.md).
Five submissions advanced it from 0 to 5 across channel reopens, and
each CPU wait observed the requested value. Linux and Keruba start
the next channel at different counts.

Keruba and NVIDIA Linux also produced identical logs when the same
programs [remapped and reused sparse GPU address ranges](compat/results/xavier-20270101/gpu/tegra-as/README.md)
and [changed a queue’s power policy](compat/results/xavier-20270101/gpu/tegra-power/README.md)
before submitting work. These tests cover the driver’s response and
the GPU’s output. We haven’t measured the physical power rail.
Keruba also handles the [large address reservations and priority-inheritance
mutexes](compat/results/xavier-20270101/gpu/tegra-va-pi/README.md) used
during startup. A missing lock operation had kept CUDA waiting during
initialization. The recursive lock, handoff between threads and timeout
tests now match Ubuntu byte for byte.

**The Xavier also has wired networking.** Keruba negotiated a
gigabit link, acquired a DHCP lease and [downloaded its first HTTP
response](compat/results/xavier-20270101/ethernet/README.md).
A Mac Studio verified the 128 KiB binary that Alpine sent back over
TCP. The same boot read both drives and shut down cleanly.
A second boot answered pings and [exchanged three sizes of UDP
messages and 2 MiB in each direction over TCP](kernel/xavier/README.md#onboard-ethernet).
The first upload stalled when the receiver ran out of buffer space.
After a TCP timer fix, [five consecutive transfers passed](compat/results/xavier-20270101/ethernet/exchange/README.md),
including two with a deliberately slow reader and one while Alpine
checked both drives.

**The Mac Studio logged into the Xavier over SSH.** Alpine generated a
temporary host key in RAM using the [board’s RNG1 hardware](kernel/xavier/README.md#hardware-random-bytes).
The Studio verified the key through the serial console, then connected
to [Dropbear on Keruba](kernel/xavier/README.md#one-ssh-session-on-the-xavier).
It read back `6.12.121-keruba`, four online CPUs and the marker on
the writable NVMe root. The [SSH transcript and checks](compat/results/xavier-20270101/ethernet/ssh/README.md)
also cover an interactive terminal and a 2,097,289-byte file that
survived a reboot. We fixed a bug where the SSH session could leave
the serial shell without job control. Each test server accepts one
connection. The image starts with SSH off.

**The physical Xavier built Keruba while running Keruba.** Alpine on
the SSD downloaded Git and Rust over Ethernet, checked out all 3,069
files at [1115167](https://github.com/daeken/Keruba/commit/111516703d2fad4549f5e4922d50e835409ad80d)
and compiled a release kernel in 35 minutes. The [image and ELF matched
two Alpine Linux builds byte for byte](compat/results/xavier-20270101/native-build/README.md).
The Mac then booted the board's image in QEMU, passed 26 checks and
[ran BusyBox on four virtual CPUs](compat/results/xavier-20270101/native-build/busybox.bin).
That first build targeted QEMU Arm. The board used a manually set clock,
a DNS override on its first clone and Alpine's linker. After we saved the
DHCP resolver settings in a regular file, an ordinary GitHub clone and
`git fsck` succeeded on the same boot.

The Xavier then [compiled its own board kernel](compat/results/xavier-20270101/native-build/board/README.md) from a fresh GitHub
checkout at [57aae0e](https://github.com/daeken/Keruba/commit/57aae0ed3a0474c4052e159e0310284ed0e15bfe).
Both the ELF and boot image matched two Linux builds byte for byte.
The image booted twice in QEMU and reached Keruba on the physical kit.
That first board boot stopped at the eMMC handoff. The successful eMMC
boots above used a fixed kernel built on the Mac.

We also tested the [large executable loader](kernel/xavier/README.md#executing-files-larger-than-the-cache)
in Arm QEMU. Keruba ran Rust’s 157 MB linker directly from ext4 and
compiled, linked and ran a small Rust program. Linux and Keruba each
passed the same five checks with two sparse 145 MiB files on a 64 MiB
filesystem.

We saved the [first serial output](compat/results/xavier-20270101/README.md),
the [first BusyBox shell](compat/results/xavier-20270101/kernel/README.md),
[three multicore boots](compat/results/xavier-20270101/smp/README.md)
and the [first Alpine shell](compat/results/xavier-20270101/alpine/README.md).
The first 150,000-file run was still working after an hour. With
indexed directory lookups, the next run finished in under a minute.
The [three-page PDF](output/pdf/keruba-xavier-first-boot-2027-01-01.pdf)
includes the original serial text as attachments.

On Arm and x86-64 the [dynamic builds](compat/alpine/ram/README.md#ordinary-arm-guests)
use the RAM that firmware describes. They set aside the kernel, boot
inputs, firmware reservations and allocator metadata. Processes, file
data, inodes and directory entries share the rest. On **both architectures
in QEMU** Keruba and Linux each [created and verified 150,000 files](compat/alpine/ram/README.md#compare-the-ordinary-guests-with-linux)
in one directory, replaced half of them and verified the whole
directory again. Both architectures have also booted with **136 GiB**
configured in QEMU and reported about 132.7 GiB available after
reservations. Those boots checked discovery and accounting. The Xavier
test above touched every page of its 30 GiB allocation.

Use [`--dynamic-ram` or `--dynamic-disk`](compat/alpine/ram/README.md#distribution-builds)
to select this allocator. The network and Server builds can use it too.
In a [4 GiB x86-64 Ubuntu guest](compat/x86_64/ubuntu/README.md#use-the-firmware-ram-map),
both disk handoffs passed. Sharing [identical executable pages](compat/ubuntu/runtime-text/README.md)
also let Ubuntu complete the fresh boots and both handoffs with
512 MiB on one and four CPUs on **both architectures**.
The original distribution commands still select the fixed builds.
The self-hosting profile uses its own reserved memory banks.

**[Keruba can build itself](#building-inside-keruba)** on both architectures.
It fetches its source from GitHub, builds the kernel with Rust, and boots
the result. The rebuilt kernel can run the project's tests and proofs.

On each architecture we booted Ubuntu with Linux, shut down, then
booted that disk with Keruba. We also did it in reverse. Ubuntu could
read the previous boot's journal and run a new service after each
switch. These tests use a local console target with cloud-init and
SSH disabled on Ubuntu.

Both architectures report `Linux 6.12.121-keruba` to `uname -sr`.
Programs that check for Linux see the expected system name. The release
suffix identifies Keruba, and `uname -v` prints `Keruba Linux personality`.
The matching files are `/proc/version` and `/proc/sys/kernel/{ostype,osrelease,version}`.
The version names our compatibility target. Some Linux features are
[still missing](docs/progress.md#boundaries-and-next-work).

[What works](#what-works-today) · [Self-hosting](#building-inside-keruba) · [Threads](#what-works-with-threads)
· [Storage limits](#storage-and-service-limits) · [Linux tests](#linux-test-project)
· [Proofs](#how-much-is-verified)

Ubuntu Server on [Arm](#boot-ubuntu-server-on-aarch64) or [x86-64](compat/x86_64/ubuntu/README.md) ·
Alpine on [Arm](#boot-alpine-linux-on-aarch64) or [x86-64](compat/x86_64/alpine/README.md)

[![Ubuntu Server on Keruba showing four CPUs, systemd, the journal and Python](docs/images/ubuntu-server-aarch64.png)](docs/images/ubuntu-server-aarch64.png)

**Reports from 1 January 2027** · [Threading and storage update](output/pdf/keruba-threading-update-2027-01-01.pdf)
· [Project overview at 09:02 UTC](output/pdf/keruba-status-2027-01-01.pdf)

The update covers parallel threads on Server, repeated SQLite writes,
the disk failures and the latest proof and test results.
The earlier report walks through the boot process, the first LTP run
and the work that followed the December review.

## What works today

| In QEMU | AArch64 (64-bit Arm) | x86-64 |
| --- | --- | --- |
| [BusyBox](docs/running.md) shell, pipes, scripts and job control | Yes | Yes |
| [Multiple CPUs](docs/smp.md) running separate processes | 1–4 | 1–4 |
| [Native glibc threads](compat/threads/README.md) on Ubuntu Base | 164 cases on 1 and 4 CPUs | 164 cases on 1 and 4 CPUs |
| [Alpine musl threads](compat/alpine/threads/README.md) | 6 cases on 1 and 4 CPUs | 6 cases on 1 and 4 CPUs |
| [Python threads](compat/threads/README.md#ubuntu-server-python) on Ubuntu Server | 32 workers in eight batches | 32 workers in eight batches |
| [Python and SQLite on Server](compat/threads/steady.md) | 256 workers in 64 batches | 256 workers in 64 batches |
| [Writable ext4](docs/linux-storage.md), direct disk boot and journal recovery | Yes | Yes |
| [Local SSH](compat/dropbear/README.md) with Dropbear | Yes | Yes |
| Program loading | Static programs, Alpine's musl programs and Ubuntu's glibc programs | Static, musl and glibc programs |
| [Alpine 3.25.1](compat/alpine/README.md) with OpenRC and `apk` | Shell, SSH and offline packages | [Shell, SSH and offline packages](compat/x86_64/alpine/README.md) |
| [Ubuntu Server 26.04.1 LTS](compat/ubuntu/cloud.md) | Full cloud root, systemd, Bash and Python 3.14.4 | [Full cloud root, systemd, Bash and Python 3.14.4](compat/x86_64/ubuntu/README.md) |
| [Ubuntu Base 26.04.1](compat/ubuntu/README.md) | Bash with job control, persistent files and offline `dpkg` installs | [Bash and offline `dpkg` installs](compat/x86_64/ubuntu/README.md#smaller-images) |
| [Smaller Ubuntu systemd console](compat/ubuntu/README.md#start-a-systemd-console) | Boots to Bash with journald active | [Bash and journald](compat/x86_64/ubuntu/README.md#smaller-images) |
| [Ubuntu Server service test](compat/ubuntu/server.md) | systemd runs a test service and powers off | systemd runs a test service and powers off |

**Use a private VM with trusted programs and disposable disks.** Everything
runs as root. The standard machines have 512 MiB of RAM. Processes and
threads share a pool of 16 task slots by default. Server builds have 32
slots. The Xavier disk-root build has 64 slots and 40 page-table roots.
Threads in the same process share one root. CPU 0 handles system calls
and devices.
Processes with separate address spaces can run in parallel.
On Server, CPU 0 and a second CPU can now [run two threads from
one process together](docs/smp.md#paired-user-entry) by default.
Both threads must stop before Keruba handles either one's system call.
Smaller builds let siblings take turns unless built with `--paired`.
That option also prints timings at shutdown. In the [first 24 boots](compat/thread-pair/README.md#first-observations),
both architectures showed overlapping user intervals for the two
pthreads at two, three and four CPUs. The one-CPU controls showed none.

## Building inside Keruba

**Keruba built itself twice from GitHub on both Arm and x86-64.**
We started each build with an empty work directory, an empty Cargo
cache, Git and the Rust toolchain. Each guest resolved the servers,
cloned Keruba over HTTPS, checked the Git objects and downloaded all
eight locked crates. The host checked the crate hashes on disk.

A Linux control built the first kernel. We booted it on a fresh disk
and repeated the build inside Keruba. That output booted and rebuilt
itself on another fresh disk. **All three release files matched byte
for byte** on each architecture.

| [Empty-cache run at `e98c618`](compat/results/bootstrap-20270101/cold/README.md) | Release bytes | Proof configurations matching Linux | Rust tests passed |
| --- | ---: | ---: | ---: |
| [AArch64 on Apple silicon](compat/results/bootstrap-20270101/cold/aarch64/cycle/boot.serial.txt) | 1,024,000 | 52 / 52 | [584 / 584](compat/results/bootstrap-20270101/cold/aarch64/ext4/second.serial.txt) |
| [x86-64 on KVM](compat/results/bootstrap-20270101/cold/x86_64/cycle/boot.serial.txt) | 1,253,016 | 52 / 52 | [592 / 592](compat/results/bootstrap-20270101/cold/x86_64/ext4/second.serial.txt) |

We repeated the Arm bootstrap under
[software emulation on x86-64](compat/results/bootstrap-20270101/cold/README.md#repeat-the-arm-run-on-an-x86-64-host).
All six Arm releases matched byte for byte.

Each second-generation kernel booted offline, compiled a new Rust
program and ran Verus and Z3 on the checkout it had just built.
The verifier reported 2,154 successes across 52 runs, including
repeated checks of the same code under different configurations.
These cover [specific contracts](verification/profiles.md).
The whole kernel and the supplied compiler remain unproved.

Both rebuilt kernels ran the [complete proof and test suites](compat/results/bootstrap-20270101/cold/README.md#linux-comparison)
for that revision. All 38 linked suites matched Linux on **1,802 verified
items, 1,399 deliberately rejected changes and 951 passing tests**.
The standalone checks matched too. [Arm ran the entire command in a
single boot](compat/results/bootstrap-20270101/cold/README.md#the-arm-run-in-one-boot)
in about 9 hours and 23 minutes. The x86-64 run used seven batches.

Both test executables matched Linux byte for byte on each architecture.
The default runs passed 569 tests on Arm and 577 on x86-64. We supplied
ten filesystem images and ran the remaining 15 tests on each. All
eleven output images matched across the four runs. Across both
architectures we counted 599 distinct test names, with 577 shared.
The [14 recovery boots](compat/results/bootstrap-20270101/cold/x86_64/recovery/README.md)
on x86-64 passed, including a handoff from Linux to Keruba and back.

We also changed the kernel version inside each guest and booted the
result. Both [Arm](compat/results/bootstrap-20270101/cold/aarch64/edit/restore.serial.txt)
and [x86-64](compat/results/bootstrap-20270101/cold/x86_64/edit/restore.serial.txt)
printed the new label through `uname -v`. Git restored the original
file and another offline build reproduced every byte of the starting
kernel. Both restored kernels booted with a clean checkout.

We also tested a [full Git clone inside Keruba](compat/results/bootstrap-20270101/history/README.md).
Each guest checked all 822 commits reachable at `e1bfe32`, rebuilt
the same kernel and booted it offline. Both ran the project’s evidence
checker on their own checkout. Every line of output matched Linux.

[Replay the VMs](compat/bootstrap/README.md) or
[check the evidence offline](compat/results/bootstrap-20270101/README.md#check-the-evidence-offline).
From a full clone, this checks the original source trees, lockfiles,
edits and recorded results without downloads or a VM.

```sh
python3 -B compat/results/bootstrap-20270101/check.py --git
```

The [earlier cached runs](compat/results/bootstrap-20270101/README.md)
and the [first bootstraps](compat/results/bootstrap-20270101/README.md#earlier-runs)
remain available. The host supplies QEMU, a Linux control kernel
and prepared ext4 disks with Git, Rust 1.100.1, Verus and Z3.
The guest downloads the source and builds the kernel.

Once you have the build disk, you can [open a shell on the rebuilt
kernel](compat/bootstrap/README.md#work-in-the-rebuilt-kernel). It
boots a private copy with the checkout and compiler ready. Type
`exit` to save it and add `--resume` to continue after a reboot.

Build the developer kernel with `bash scripts/linux_build.sh --x86_64 --bootstrap`
for q35 or `bash scripts/linux_build.sh --bootstrap` for AArch64 virt.
Both use 3 GiB of RAM, a larger mmap area and an expanded file cache.
Only this profile enables outbound TCP over the QEMU user network.
It also supports [guest DNS](compat/bootstrap/DNS.md). In an x86-64
trial with an empty Cargo cache, Keruba resolved GitHub and crates.io,
downloaded all eight locked dependencies and reproduced the Linux build.
Use [`--cold`](compat/bootstrap/README.md#start-with-an-empty-cargo-home)
to start with DNS and an empty Cargo home on either architecture.
The VM needs explicit permission for outbound connections. The standard
test launchers keep their network restrictions.

## What works with threads

The [320-boot comparison](compat/results/README.md#combined-thread-comparisons)
at `b216ca6` passed on Arm and x86-64. Each architecture ran 164 glibc
cases and six musl cases on one and four CPUs, plus 32 Server boots.
The latest tests caught a difference in how Linux handles a signal
while one thread waits for another. With a deadline and `SA_RESTART`,
the [older wait](compat/thread-interrupt/README.md) returns `EINTR`.
The [newer wait](compat/thread-futex2/README.md) checks the value again.
Keruba now matches both behaviors. We also checked all three timed
waits [without the restart flag](compat/thread-interrupt/README.md#timed-waits-with-an-ordinary-signal-handler)
in eight extra boots. Both kernels returned `EINTR` each time.

- [Ubuntu and Alpine](compat/threads/README.md) run native pthread
  programs. Workers can join, block, time out, handle signals and
  create child processes. A worker can also replace the program
  with `exec`, which retires its siblings.
- A [Rust program](compat/thread-rust/README.md) sent jobs through
  bounded channels and checked all 2,304 results. Each of its nine
  workers ran its thread-local destructor exactly once.
- [Python on Ubuntu Server](compat/threads/README.md#ubuntu-server-python)
  started four workers at a time for eight batches. All ten measured
  resource counts matched the control boot before teardown.
- [SQLite](compat/threads/README.md#threaded-sqlite-service) ran with
  four connections. In a separate recovery test the other kernel read
  all four committed rows and none of the 32 pending rows after the
  writer process exited.
- In a [longer test](compat/results/thread-steady-20270101/README.md#disk-backed-comparisons),
  each writer started and joined 256 Python workers, four at a time.
  After every batch, one thread and the original three descriptors
  remained. After a clean shutdown, the other kernel read all 256
  committed rows and 66 journal entries in the first 16 disk handoffs.

During [eight more service runs](compat/results/thread-steady-20270101/interval.md),
the guest disk completed **20,055 flushes on Keruba and 3,538 on
Linux**. These counts include all programs running while systemd waited
for the service. We still need to measure which filesystem operations
account for the difference. Each writer's data and journal passed the
same checks on the next boot, bringing the total to **24 successful
disk handoffs in 48 boots**.

We excluded [one earlier Arm comparison](compat/results/thread-steady-20270101/monitor/README.md).
Both writers checked their data, but QEMU stayed open after guest
shutdown. The monitor now waits for QEMU to confirm its quit request.
All four boots passed on fresh copies with the same timeout.

How do we know two threads actually ran together? In the
[image filter](compat/thread-phase/README.md), the recorded CPU intervals
for the two worker IDs overlapped by about 2 ms inside the calculation.
The [Python compression test](compat/results/thread-compression-20270101/README.md)
caught a case where both workers returned correct data while taking
turns. The timing checks establish overlap. They do not measure speedup.

[Threading guide](docs/threading.md) ·
[Run the tests](compat/threads/README.md) ·
[Recorded comparisons and failures](compat/results/README.md#combined-thread-comparisons)

## Storage and service limits

**The dynamic disk build grows its inode and directory tables on demand.**
On both architectures, [Linux and Keruba took turns writing inode
135,146](compat/ext4/README.md#high-inode-numbers-on-real-ext4-media).
We tested 192 MiB, 64 GiB and 128 GiB disks. Each boot left a clean
filesystem. Keruba now sizes the group tables from the superblock.
The volume supplies its own inode count. Available memory and the
[supported ext4 formats](docs/linux-storage.md#formats-and-limits)
still matter. The older fixed builds keep smaller tables.

The disk and service tests below run in QEMU. A
[Python service under systemd](compat/ubuntu/service.md) runs five
times per boot. It handles a signal during a pipe read, recovers from
running out of file descriptors and saves a row to SQLite on each start.
Linux and Keruba each read the other's five rows and previous journal
after a clean shutdown.

[A disk handoff test](compat/results/ext4-shared-2ed9379/README.md)
caught a stack overflow while saving a directory. Keruba now writes
one directory block at a time. Linux and Keruba took turns writing
a memory-mapped file and checking all 12,325 bytes and 513 hard
links after reboot. Both directions passed on both architectures
with one and four CPUs. The [dynamic disk build](compat/ubuntu/README.md#hand-off-a-file-with-shared-ext4-mappings)
also passed the four-CPU handoffs on both architectures.

**Disk activity can still stall other programs.** Grouping ext4 reads
reduced the number of requests on one workload from 18,138 reads to
1,334 for the same bytes. In [paired four-CPU x86 KVM runs](compat/results/README.md#comparing-ext4-reads-in-groups),
the 99th percentile for a pipe round trip during large `fsync` calls
fell from 484 ms to 134 ms. The [test](compat/latency/README.md) also
measures timers, fork/exec and shared writes on both architectures.
An optional [diagnostic build](compat/diagnostics/README.md) records the
last calls, waits and disk errors without putting them on the console.

**The host matters.** We found two different kinds of disk failure.
The original Ubuntu Server disk on the laptop still matched its hash.
The three interrupted boots and the four failed mounts remain excluded.
When the checkout is on a removable drive, [choose a local directory
for the Arm console's writable copy](compat/ubuntu/cloud.md#choose-where-the-writable-copy-lives).

| Where the guest disk lived | What happened | What we checked next |
| --- | --- | --- |
| Laptop, external USB drive | [macOS lost the volume](compat/results/thread-mount-rejected-20270101/README.md#when-the-volume-disappeared) while two Keruba guests and one Linux guest were using it. All three reported I/O errors. | On [private copies](compat/results/thread-mount-rejected-20270101/README.md#what-survived-on-the-external-drive), journal recovery was enough for both Keruba disks. The Linux copy needed an additional repair. |
| Laptop, internal SSD | [All three workloads](compat/results/thread-mount-rejected-20270101/README.md#repeating-the-workloads-on-the-internal-ssd) completed without disk errors. One older Keruba build failed when a cleanup service stopped during shutdown. | A repeat passed. Its journal ended before the timer was due. We kept both results. |
| Separate Linux host, local RAID10 | [Four boots timed out mounting ext4](compat/results/thread-mount-rejected-20270101/README.md#where-the-four-boots-stopped). Each disk changed in the same five places. | [All four workloads passed](compat/results/thread-mount-rejected-20270101/README.md#four-repeats-on-the-same-array) when run individually on new copies. We still don't know what delayed the original requests. |

The [Server test runner](compat/ubuntu/cloud.md) now waits for the host
to finish writing each private disk copy before it launches QEMU.
The [first guest flush](compat/results/thread-mount-rejected-20270101/README.md#measuring-the-first-flush)
took about 32–47 milliseconds after that change, down from 2.94–4.18
seconds in eight comparison boots. The guest deadlines are unchanged.

<details>
<summary>How we measured the delay and checked the stopped disks</summary>

In [four boots with disk timings](compat/results/thread-mount-rejected-20270101/README.md#timing-the-virtual-disk),
one flush per boot took 2–5 seconds. In [five pairs of boots](compat/results/thread-mount-rejected-20270101/README.md#preparing-the-private-disk-before-launch),
calling `fsync` on the new copy kept all 1,174 guest flushes under a
second. When we paused for about the same time instead, each boot
still had a slow flush. The eight comparison boots isolated the first
flush. All 1,947 later flushes took less than a second.

[Delaying individual disk replies](compat/results/thread-mount-rejected-20270101/delay/README.md)
showed why the five changed bytes are ambiguous. A late write reply
and a late flush reply produced identical 2 GiB disks. Only one of
the four original guests recorded the operation by name. It was
waiting for a flush. The three older kernels reported only a timeout.

</details>

The [offline service tests](compat/ubuntu/service.md#offline-thread-comparisons)
turn off Ubuntu's firmware refresh timer. In a [separate Arm boot](compat/results/thread-mount-rejected-20270101/README.md#the-same-service-with-and-without-the-offline-setting)
with that timer enabled, the Python checks passed but systemd could
not set up the firmware service's keyring. That boot failed the test.

[![Four-CPU Alpine boot showing Linux 6.12.121-keruba in OpenRC and uname](docs/images/alpine-aarch64.png)](docs/images/alpine-aarch64.png)

[See the SSH session and package install](docs/images/alpine-aarch64-ssh.png)
· [Read the test results](compat/results/README.md)
· [Follow development](docs/progress.md)

## Linux Test Project

Keruba now passes every command that Linux 6.12.121 passes in our
[82-command profile](compat/ltp/README.md). We run each command in
a fresh Ubuntu Base VM.

| Commands passed | [First run](compat/results/ltp-20260930/first/cases.csv) | [With memory reporting](compat/results/ltp-20260930/meminfo/cases.csv) | [After syscall changes](compat/results/ltp-20260930/after/cases.csv) | [Repeat](compat/results/ltp-20260930/repeat/cases.csv) | Linux |
| --- | ---: | ---: | ---: | ---: | ---: |
| AArch64 | 6 | 74 | 81 | 81 | 81 |
| x86-64 | 7 | 75 | 82 | 82 | 82 |

Initially, 75 commands on each architecture stopped in setup because
`/proc/meminfo` was missing. Once they could run, seven needed more
work on vector I/O, pipes, clocks and shared memory. Both Arm kernels
skip `futimesat01` because the test has no syscall number for that ABI.
We rebuilt the guest images and repeated all four runs. Every command
gave the same verdict and pass count. [Compare the 82 commands](compat/results/ltp-20260930/history.csv)
or [inspect the original logs](compat/results/ltp-20260930/README.md).
We also [rebuilt the original kernels](compat/results/ltp-20260930/README.md#rebuilding-the-first-kernels)
and reproduced the first results, including the setup errors.
The [thread membership](compat/results/ltp-20260930/README.md#thread-membership-regression),
[heap mapping](compat/results/ltp-20260930/README.md#heap-mapping-regression),
[paired Server](compat/results/ltp-20260930/README.md#paired-server-revision),
[typed futex](compat/results/ltp-20260930/README.md#typed-futex-regression),
and [interrupted call](compat/results/ltp-20260930/README.md#interrupted-calls-regression)
revisions still matched Linux on every comparable command. These numbers
cover only the selected commands on one CPU.

## Boot Alpine Linux on AArch64

Keruba starts Alpine's `/sbin/init` directly from writable ext4.
BusyBox runs as process 1. It asks OpenRC to set the hostname and start
services, then opens a shell.

On an Apple Silicon Mac, install [rustup](https://rustup.rs/), Python 3.10+,
QEMU 11.1.4 (`qemu-system-aarch64`) and Docker Desktop. The
[toolchain file](rust-toolchain.toml) selects Rust 1.100.1 and the Arm
target. Run these commands from the checkout.

**For a new disk**, cache the inputs and build a 64 MiB image.
Docker prepares the disk. The guest runs in QEMU.

```sh
docker pull --platform linux/arm64 debian@sha256:2c7d65beae867ab7d97e2dac88cd42dc17224fe1bc8e763c350bc2ce34962a1f
python3 -B compat/alpine/base.py fetch
python3 -B compat/alpine/base.py create ~/keruba-oracle/alpine/aarch64/root.img
```

**To boot an existing disk**, run just this command. It builds Keruba
and opens a serial console. Only one VM should write to the image at a time.

```sh
python3 -B scripts/linux_disk.py --root --cpus 4 ~/keruba-oracle/alpine/aarch64/root.img
```

At the `alpine:~#` prompt, try the following.

```sh
uname -a
cat /etc/alpine-release
rc-status
apk --no-network --repositories-file /dev/null add /opt/apks/*.apk
echo '[2,3,5]' | jq add
exit
```

You should see `10`. The image includes four signed packages for offline
installation. `exit` shuts the guest down cleanly. Boot the same disk
again and `jq --version` will still work. Files under `/root` survive.
Files under `/run` disappear. The serial guest has no network interface.

For a **temporary SSH session**, follow the [Dropbear setup](compat/alpine/README.md#local-ssh-console)
and run `python3 -B compat/alpine/console.py --cpus 4`. It forwards a port
on localhost and throws away its private disk when you exit.

## Boot Ubuntu Server on AArch64

Use the [Arm prerequisites](#boot-alpine-linux-on-aarch64) and `xz`.
These commands download the Ubuntu Server root archive, create a 2 GiB
disk and boot a private copy on four virtual CPUs. Allow several minutes
for startup. The formatter needs 1.5 GiB of temporary RAM in Docker.

```sh
python3 -B compat/ubuntu/server.py fetch
python3 -B compat/ubuntu/systemd_console.py create --cloud target/ubuntu-server.img
python3 -B compat/ubuntu/systemd_console.py run --cloud --disk target/ubuntu-server.img
```

The temporary disk goes under `target/integration` by default. If the
checkout is on a removable drive, add [`--disk-dir` and an existing
directory on the internal drive](compat/ubuntu/cloud.md#choose-where-the-writable-copy-lives)
to the `run` command. The `--disk` option selects the starting image.

Here's what the four-CPU guest reported.

```text
ubuntu# uname -a
Linux ubuntu 6.12.121-keruba Keruba Linux personality aarch64 GNU/Linux
ubuntu# cat /proc/1/comm
systemd
ubuntu# systemctl is-system-running --wait
running
ubuntu# systemctl is-active systemd-journald
active
ubuntu# python3 -V
Python 3.14.4
ubuntu# dpkg-query -W -f='${db:Status-Status}\n' | grep -c '^installed$'
614
```

You can also [start a Python service](compat/ubuntu/cloud.md#run-a-python-service)
with `systemctl` and read its output in `journalctl`. Use `exit 0` to
shut down. [The Server guide](compat/ubuntu/cloud.md) explains how to
keep changes.

**Ubuntu can switch kernels between boots.** In the
[one- and four-CPU tests](compat/results/README.md#rebooting-the-same-ubuntu-installation),
Keruba booted Ubuntu disks last used by Linux, and Linux booted disks
last used by Keruba. Both could read the previous boot's journal.
A Python service logged the release of the kernel it was running on.
Linux verified the journals on read-only copies of all eight disks.
On both kernels, `dpkg` identifies the architecture as `arm64` and
Python selects the `linux-aarch64` platform for binary packages.

The 614 packages are what's installed on the image. Only some have
been tested. The VM boots to a local console with cloud-init and SSH
disabled. It skips the installer and multi-user login. Expect warnings
about unsupported features such as netlink and core dumps. D-Bus services
that need a separate user or group ID cannot start yet.

## Boot Ubuntu with systemd on AArch64

Use the [Arm build tools and formatter](#boot-alpine-linux-on-aarch64)
above. The first two commands fetch Ubuntu's archives. The last one
builds a disposable ext4 disk and starts a local root shell on four
virtual CPUs. Allow a few minutes for the first boot.

```sh
python3 -B compat/ubuntu/base.py fetch
python3 -B compat/ubuntu/server.py fetch
python3 -B compat/ubuntu/systemd_console.py run
```

At `ubuntu# ` try `uname -a`, `cat /proc/1/comm` and
`systemctl is-active systemd-journald`. Type `exit` to power off.
[The console image](compat/ubuntu/README.md#start-a-systemd-console)
combines Ubuntu Base with selected Ubuntu Server files. It keeps
Ubuntu Base's package database and uses no BusyBox. The full cloud
installation and multi-user login are outside this image.

[![Ubuntu Bash on four Keruba CPUs showing systemd as PID 1 and journald active](docs/images/ubuntu-aarch64.png)](docs/images/ubuntu-aarch64.png)

## Boot Ubuntu Base on AArch64

Ubuntu Base provides the command-line programs. A small BusyBox init
starts the console. For Ubuntu's own init and services, see
[the Server boot](#boot-ubuntu-server-on-aarch64).

With the [pinned Arm BusyBox](compat/m4/README.md#reproduce) and the
formatter container above cached, run these commands from the checkout.

```sh
python3 -B compat/ubuntu/base.py fetch
python3 -B compat/ubuntu/console.py
```

At `ubuntu# ` try `uname -a`, `cat /etc/os-release` and
`dpkg-query -W bash dash libc6`. Type `exit` to shut down.
The launcher discards this disk on exit. The [Ubuntu guide](compat/ubuntu/README.md)
shows how to keep a disk and repeat the eight-boot shell comparison.

We also [tested package installs](compat/ubuntu/README.md#install-a-local-package)
by moving the same disk between Keruba and Linux. Each kernel could build
and install a `.deb`, verify a package installed by the other kernel and
remove it. All 12 boots passed with one or four CPUs. This test uses a
small local package without dependencies or install scripts.

## Boot Ubuntu Server's systemd on AArch64

The [Server test](compat/ubuntu/server.md) boots a selection of files from
Ubuntu's Arm cloud image. Systemd mounts `/tmp`, starts the journal and
runs a service that checks PID 1, the active journal service and glibc.
Then it remounts the root disk read-only and powers off. This image has
no BusyBox, installer, cloud-init or login prompt.

```sh
python3 -B compat/ubuntu/server.py fetch
python3 -B compat/ubuntu/server.py run --cpus 4
```

Look for the service's message on the serial console.

```text
KERUBA-UBUNTU-SERVER: Ubuntu 26.04.1 LTS | PID 1: systemd | aarch64 | glibc 2.43
```

After shutdown we booted Linux with a read-only copy of each test disk.
Ubuntu's own [journal checker](compat/ubuntu/server.md#read-the-journal-after-shutdown)
accepted all four logs from Keruba and Linux with one and four CPUs.
Each log contained the service's message and the final shutdown entry.

## How much is verified?

We check Keruba in two different ways.

- **Run the same programs on both kernels.** In one [12-boot comparison](compat/results/README.md#alpine-on-aarch64),
  Keruba installed four Alpine packages. Linux ran them and removed them.
  Then the two kernels traded places. The filesystem passed its check
  after every boot.
  The [compatibility matrix](compat/linux-matrix.json) records exactly
  which behaviors have a comparison. A [separate check](compat/known-differences/README.md)
  tracks differences in the default build. All three original probes
  now match Linux, including the stack-limit change and a shared
  anonymous page across fork. The original failures stay available.
- **Prove individual rules in the kernel.** For example, [Verus checks](verification/elf-load/README.md)
  that an accepted program segment fits in its address range and doesn't
  overlap an earlier segment. Whether the kernel reads the file correctly
  and installs those pages is a separate question.

The [proof inventory](docs/progress.md#proof-status) records **69 verified
claims, 6 conditional claims and 18 specified without proof**. There are
36 open proof obligations. The kernel as a whole remains unverified.
Run `python3 -B verification/verify.py --status` to read the inventory
or follow the [verification guide](docs/verification.md) to rerun the proofs.
The [DRM handle proof](verification/drm-syncobj-handles/README.md)
checks the table Sway uses for GPU synchronization. Deleting a handle preserves the
other objects, and a new allocation cannot reuse the deleted handle on
that file. The [framebuffer proof](verification/drm-closefb/README.md)
checks that when a program closes the ID of the picture on screen,
Keruba keeps its backing until it can release it successfully.
Both proofs assume serialized access. The HDMI tests check what the
GPU and display actually did.

When a caught signal interrupts a blocked call, the
[register check](verification/futex-wake/README.md#restoring-registers-on-interruption)
covers exactly which saved words change on each architecture. Building
a signal frame and returning from it still need separate proofs.

The developer kernel uses [a checked UDP loop](verification/datagram-batch/README.md)
for batched DNS queries. If the second send fails, it reports that the
first completed. The proof covers the address calculation and the
count it returns. It assumes the result of each individual send.

<details>
<summary>What the thread, CPU and memory proofs assume</summary>

For example, the [futex proof](verification/futex-wake/README.md) checks
which arguments the kernel reads and in what order. A failed request
check leaves the queue and counter alone. Retrying a wait cannot
extend its timeout. A wake already recorded
for a thread survives even if the thread resumes after the deadline.
The proof also checks which threads move to a second queue and that
each keeps its original timeout and wake mask. For a robust mutex,
[another check](verification/futex-wake/README.md#robust-mutex-ownership)
shows that only the departing owner can mark its word abandoned and
that this preserves the waiter bit. When a store is needed, the kernel
must get a successful result before requesting a wake. The
[list proof](verification/futex-wake/README.md#walking-a-robust-list)
also checks when to stop, even if the list loops back on itself, and
when to handle a pending lock. These checks assume accurate memory
access results and the right thread identity.

A worker can hand registers back only after it sees its idle page table
again. The [mailbox proof](verification/exchange/README.md#returning-a-saved-frame)
checks which registers go in, which come out and which thread gets
named on the reply. It assumes the processor reports the active table
correctly. Clearing stale translations still needs a hardware argument.

[CPU 0 checks its own table](verification/handoff/README.md#checking-the-local-page-table)
before user entry, on return and after switching back to idle. If
the hardware observation and the selected slot disagree, neither
thread can release the shared address space.

The [worker return proof](verification/handoff/README.md#returning-to-a-live-thread)
checks a worker's reply against the saved thread and address space.
On a mismatch the reservation stays intact. If two threads used the
same page tables together, CPU 0 has to stop using them before it can
accept the returned registers. The [paired dispatcher](verification/handoff/README.md#collecting-a-paired-reply)
leaves even an early worker reply unread if the local check fails.
A separate check restores the result
only to the same live owner. The proof relies on accurate identities
and on the platform saving the right registers.

Once both threads return, CPU 0
[accounts for both intervals](verification/selection/README.md#serving-the-two-traps)
before handling either trap. If one thread replaces the program, the
other thread’s old syscall must never run in the new program. Verus
checks that decision for any task table left by the first handler.
The proof assumes accurate task identities and trap classification.

A process tracks the exact slots occupied by its threads. When a worker
replaces the program with `exec`, it takes the leader's slot and releases
its old one. The [membership proof](verification/thread-members/README.md)
checks this move and shows that only the last live thread can leave the
group empty. It checks that the kernel asks to cancel every futex wait
in the group before retiring a sibling. A [test with a waiting child](kernel/linux/src/process/tests/siblings.rs)
shows why this matters. The child receives a wakeup that a departing
thread could have taken. At shutdown the kernel compares each set with the live task
table, catching wrong slots even when the count is right.

A separate [proof](verification/resource-lifetime/README.md#counting-owners-before-a-handoff)
checks how the kernel reads each task's address space and file table.
It shows when a second task holds the same resource, even if that task
is asleep or running on a worker CPU. The proof assumes that creating or
retiring a task has finished before the count starts. At shutdown the
kernel checks that all waits, open files and address spaces are gone.

One permission check now covers a buffer even if it crosses from
private memory into a shared mapping. Its [proof](verification/space/README.md#user-copies)
assumes the kernel reports the right pages and permissions and keeps
them stable through the copy.

</details>

The [full verification run](verification/results/e98c618.json) at
`e98c618` recorded 1,802 Verus checks across 38 linked suites.
These counts include repeated configurations of the same rules.
The [proof inventory by build](verification/profiles.md) links each
claim to its callers. The [guide to running code](docs/running-providers.md)
explains which parts each build uses and where the proofs stop. The pthread results above
come from running programs in guests.

## Find your way around

In Keruba's [framekernel design](docs/architecture.md), privileged
components call each other directly and pass explicit permission to use
resources. A separate layer implements the system calls Linux programs
expect. The compatibility goal is to run Linux applications. Linux
drivers and kernel modules are outside that goal.

- [Run BusyBox on Arm](docs/running.md#run-busybox-on-aarch64) or [x86-64](docs/running.md#run-busybox-on-x86-64)
- [Install a disk, save files and test recovery](docs/running.md#save-files-on-an-ext4-disk)
- [Reproduce the comparisons](docs/running.md#check-the-userspace-image) or [try the small boot probes](docs/running.md#independent-boot-and-architecture-probes)
- [Architecture contracts](docs/contracts.md) · [Design decisions](docs/adr/0001-core-authority-boundaries.md) · [Linux compatibility](docs/linux-compatibility.md)

[MIT license](LICENSE)
