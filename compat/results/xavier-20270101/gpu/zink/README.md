# Xavier's first OpenGL ES 3 hardware pass · January 2, 2027

On physical [boot 110](board-110.txt), Debian arm64 Mesa
`26.1.6-1~bpo13+1` rendered the [lighthouse test](../../../../xavier/zink/README.md)
through surfaceless EGL 1.5, OpenGL ES 3.2, Zink and the NVK driver on the
integrated GV11B. Both executions produced the same PNG and RGBA CRC32
`6127a990`. The CPU oracle reported zero pixel errors and zero scissor
guard errors. The PNG below is a 4× nearest-neighbor view of the
[192 × 128 GPU readback](light-110.png).

![Lighthouse, moon and water rendered on Xavier through OpenGL ES and Zink](first-gles3.png)

| Boot | Kernel | Observed results |
| --- | --- | --- |
| [109](board-109.txt) | `97ff3a9` | Mesa 25.0.7 passed the Vulkan triangle and returned `EGL_BAD_ALLOC` during GLES context creation. Mesa 26.1.6's Vulkan and GLES probes exited with `SIGILL`. The standalone cache geometry and synchronization probes also exited with `SIGILL`. |
| [110](board-110.txt) | `b5a7b6e` | The kernel enabled standard EL0 cache-type reads and user cache maintenance on the homogeneous Xavier cores. The same probes passed, reporting 64-byte cache geometry and checking 4,096 bytes through the cache synchronization test. Both Mesa versions then produced byte-identical Vulkan triangle PPMs. Mesa 26.1.6 passed both GLES runs. |

The test C source and launcher were at `17afc5b`. The GLES executable
digest matched across both Mesa bundles. The triangle used the same
executable on both boots. NVK warned that this configuration is
non-conformant.

## Cross-driver orbit comparison

[Boot 109 on Mesa 25.0.7](cycle-109.log.gz) and
[boot 110 on Mesa 26.1.6](cycle-110.log.gz) matched 119 of 121 RGBA frame
hashes in the [Orbital Dawn scene](../orbit/README.md). Both returned
the same final PPM. Isolated rerenders of the two differing poses on
boot 110 reproduced each driver's cycle hash. Pose 6 differed at 14
pixels in the blue channel and pose 77 at three pixels in the red
channel. Every changed value decreased by one in Mesa 26.1.6.
The [sparse differences](pose-differences.tsv) use zero-based coordinates
from the upper-left of the 960 × 540 image. The four original PPM
digests are in the serial excerpt.

```sh
python3 -B compat/results/xavier-20270101/gpu/zink/check.py --git
```

Add `--raw "$X109" "$X110"` to match the serial excerpts and GLES
milestone to the original recordings and verify the sparse differences
against all four original PPMs.
