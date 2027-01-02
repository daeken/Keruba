# Xavier's first hardware 3D clear · January 2, 2027

Keruba sent a 57-word command stream to the integrated Volta GPU's C397
graphics class. The GPU changed exactly 1,702 pixels of a 64 × 64 offscreen
image. After waiting for the completion token and stopping the queue,
[the kernel](../../../../../kernel/xavier/gv11b/gr_draw.rs) checked the RGB
of every pixel inside the rectangle, every bit outside it, the surrounding
memory guards and all other words in the report page. The unused X byte
inside the rectangle has no defined value. This exercises fixed-function
graphics. Vertex and fragment programs are a separate test.

| Boot | Source | What happened |
| --- | --- | --- |
| [101](board-101.txt) | `10371c8` | Hardware initialization and device method tables completed with no reported exception. |
| [102](board-102.txt) | `23fb49e` | FECS saved the first 228,608-byte graphics context. The header reported one GPC and magic `600dc0de`. |
| [103](board-103.txt) | Intermediate tree | The first submission stalled with PBDMA0 reporting engine reset. The GPU never consumed the entry. Preemption timed out. Keruba released power and reached Alpine. |
| [104](board-104.txt) | `f354b44` | Enabling both logical copy engines on the graphics runlist let GET advance to 1. Report and expected token matched at `22616b73`. |

The trace prints hexadecimal numbers in brackets. `1000` is 4,096 pixels,
`6a6` is 46 × 37 and `e46389` is the center RGB. The untouched border
started at `5a18293a`. The kernel separately retested the CE2 copy engine.

## What Mesa saw on the same boot

Debian's arm64 Vulkan loader selected the sole driver manifest for Mesa
25.0.7 NVK. Device enumeration failed with `VkResult -3` before the
application could draw. This build exposed a KMS card and had no render
node. The `mode` line records the application's requested driver. There was
no CPU fallback. Debian's `modetest` displayed a separate test pattern,
and HDMI capture confirmed that the original picture returned afterwards.

Run `python3 -B compat/results/xavier-20270101/gpu/clear/check.py --git`
from the checkout. It checks these selected serial lines and the three
committed source trees. Each excerpt identifies the complete private
serial recording by digest. Boot 103's tree is recorded for provenance
only. Firmware-bearing images stay out of git.
