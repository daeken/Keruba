# Packaged Sway showcase on Xavier

## Repeating the desktop test with direct PRIME conversion

On [boot 171](board-171.txt), the Jetson ran the same packaged Sway
session with [one-pass color conversion](../scanout/README.md) on
kernel `e32acf1c`. The terminal showed `Linux 6.12.121-keruba`. A
virtual keyboard and pointer provided the input. The cube attached
420 Vulkan buffers and glmark2 reported 10 fps over 60 seconds.
Tide produced 240 CUDA frames in 38.648 seconds. All 120 repeated
views matched byte for byte. Wayland returned all 240 buffers.

The HDMI recorder sampled 64 frames over eight seconds. 61 were
distinct. The [same four regions](../sway-trio/README.md) showed
motion in all three graphics windows at once on 24 of 63 transitions.
The terminal sample stayed fixed. This is a motion check at 8 Hz.
The capture rate does not measure application throughput.

The compositor logged six transaction timeouts while arranging windows,
one input delay of 44 ms, two EGL device query errors and one EDID
parse failure. The Wayland client printed two primary node diagnostics.
The clients finished, the desktop stayed open and the 956 GPU copies
passed the final data and guard checks. Closing Sway restored the
original HDMI image. The [same boot tested a larger write to eMMC](../../emmc-first-write/README.md).

## Original packaged run

Physical Jetson AGX Xavier boot 160 used kernel `25cbeec8` and the
[showcase runner at `4ba8cd11`](../../../../xavier/sway/README.md#run-the-gpu-demo).
Sway 1.10.1 used Mesa 26.1.6 Zink and NVK with the GV11B renderer. The
input-required desktop smoke check passed, including the terminal's
Wayland buffer release. The packaged runner then tiled, checked and
closed the GPU clients from one shell command.

| Run | Vulkan buffer attaches | glmark2 jellyfish | CUDA Tide |
| --- | ---: | ---: | ---: |
| First trio, with the previous Tide library directory present | 420 | 10 fps | 240 commits, callbacks and releases |
| Final packaged trio | 420 | 10 fps | 240 commits, callbacks and releases |
| Default duo on an empty input seat | 420 | 12 fps | Omitted |

The glmark2 values are application-reported frame rates from its
configured 60-second scene. Both CUDA runs verified 120 repeated
views byte for byte and reported the stream hash `4cdf3a10ab90e3d9`
with guards and alpha intact. The final run took 38.305 s in the Tide
application and 39.290 s for its Wayland loop. These are individual
run measurements.

The final arm64 archive was `sway-desk160b.tgz` with the SHA-256 in the
[receipt](board-160.txt). It supplied the matching Debian libc
compatibility DSOs. The final trio ran with the old Tide library
directory and separate Wayland client bundle moved aside. CUDA is an
opt-in via `--cuda`. It requires the caller-supplied NVIDIA R32.6.1
driver libraries, compiled Tide client and PTX. The default Vulkan and
OpenGL ES duo also requires the Wayland demo bundle. After CUDA and
Tide were moved aside, CUDA opt-in failed its missing-client check and
the default duo passed on an empty input seat. HDMI capture is opt-in
via `--capture` and uses the separately installed recorder.

The final HDMI capture had 63 distinct frames among 64 samples at
nominal 8 Hz. In the same four disjoint luma regions used for
[Boot 157](../sway-trio/README.md), all three application regions moved
together in 19 of 63 adjacent pairs with the terminal region fixed.
The private archive includes `sway-keruba-kit.mp4` and
`sway-showcase-on-xavier.png`. [Boot 157's public HDMI video](../sway-trio/sway-keruba-gpu.mp4)
shows the earlier manually arranged version of this scene.

The four sessions recorded zero framebuffer-close errors. The final
packaged session logged six Sway transaction timeouts and two
primary-node diagnostics from Wayland info. After the successful
empty-seat duo, `msg exit` printed one IPC receive warning during
shutdown and the launcher returned zero. The HDMI and eMMC drivers
stopped cleanly, the final HDMI frame matched the boot image, and the
Ubuntu check verified all 16,386 mapped eMMC pages including both
guards and completed the ext4 filesystem check.

```sh
p=compat/results/xavier-20270101/gpu/sway-showcase
python3 "$p/check.py" --git .
python3 "$p/check.py" --raw "$BOOT_160_ARCHIVE" --prime "$BOOT_171_ARCHIVE"
```

The public check needs only the repository. Each optional replay
argument accepts a private capture directory or its original sealed
ZIP. The checker verifies the ZIP digest before reading the logs.
Use either argument on its own to replay one boot.
