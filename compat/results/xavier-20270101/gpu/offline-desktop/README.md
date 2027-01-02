# Offline Alpine desktop on Xavier

The first offline desktop boot used CBoot entry 8 and a guarded 124 MiB
Alpine ext4 root on NVMe. Boot 173 ran kernel `e32acf1c`, also used for
[Boot 171](../sway-showcase/README.md), with the desktop image and launcher
from `b341e9d2`. The shell's desktop hint appeared after boot. The
launcher checked the bundles against their on-image manifest and
prepared the session from the image. Network access was used later to
export evidence.

On Boot 173, `keruba-desktop demo --cuda --capture` started Sway 1.10.1
on an empty input seat and exited successfully. Mesa Zink and NVK
rendered the OpenGL ES jellyfish and Vulkan cube on the integrated GPU.
The cube attached 420 buffers and glmark2 reported 10 fps for its
configured 60-second scene. CUDA Tide completed 240 frames, commits,
callbacks and buffer releases. All 120 repeated phases matched byte for
byte and the stream hash was `4cdf3a10ab90e3d9`.

The HDMI capture had 64 distinct frames in 64 samples at nominal 8 Hz.
The same four luma regions as [Boot 157](../sway-trio/README.md) showed
motion in all three application windows in 26 of 63 adjacent sample
pairs while the terminal region stayed fixed. Sway recorded seven
layout transaction timeouts, two primary-node diagnostics, two EGL
query errors and one EDID diagnostic. The run recorded zero
framebuffer-close errors.

On Boot 174, `keruba-desktop check`, `keruba-desktop weston --check`
and the default `keruba-desktop demo` each exited successfully from the
same guarded desktop image. Both compositor checks verified terminal
buffer releases on an empty input seat. The default duo attached 420
Vulkan buffers and glmark2 reported 13 fps for its configured
60-second jellyfish scene. The base-only staging check passed twice.
CUDA and the timed HDMI recorder stayed unstaged. Sway logged one
layout transaction timeout during its desktop check and six during
the duo. The three sessions each reported two primary-node diagnostics.
A separate HDMI read after the tests matched the boot image.

CUDA and HDMI capture are optional parts of the
[desktop kit](../../../../xavier/sway/README.md). CUDA requires the
matching NVIDIA libraries, Tide binary and PTX. HDMI capture requires
the separate loopback recorder. The public receipt contains no image
or driver packages.

Both boots restored the boot image byte for byte, stopped NVMe cleanly
and parked their seven secondary CPUs. After returning to Ubuntu
through entry 1, FIEMAP matched all 31,746 mapped pages including both
guards, and the ext4 filesystem check completed.

[Receipt](receipt.txt)

```sh
p=compat/results/xavier-20270101/gpu/offline-desktop
python3 "$p/check.py" --git .
python3 "$p/check.py" --raw "$BOOT_173_ARCHIVE" "$BOOT_174_ARCHIVE"
```

Raw replay accepts either boot's unpacked capture directory or its
sealed ZIP. Pass one or both captures. The sealed ZIP fingerprints
are listed below.

| Boot | SHA-256 |
| --- | --- |
| 173 | `7907c150affce27e83f8cbdc857ca3dbb6b276cb81274cdf2dd6412049109a85` |
| 174 | `1277e3576dc5146de78d2e17d3eee33497493ed7af0b18e2c88c00c5352b943c` |
