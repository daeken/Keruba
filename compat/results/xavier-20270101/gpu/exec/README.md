# Xavier's first userspace graphics execution · January 2, 2027

On physical [boot 107](board-107.txt), Keruba at `10a3206` completed its first
userspace `NOUVEAU_EXEC` graphics submission on the integrated GV11B GPU.
[render-check](../../../../xavier/render/README.md) submitted fixed-function
Volta A (C397) clears through `/dev/dri/renderD128`. The 64 × 64 XR24 image
was offscreen. The command buffer and target used GPU virtual addresses
above 4 GiB. Each submission passed the completion syncobj check, the
pixel check and both guard-page checks.

| Run | Client source | Outcome |
| --- | --- | --- |
| `render107` | `13443a7` | Channel 1 completed both clears. The first pass found 1,702 changed pixels and 2,394 untouched. The second found 2,214 changed and 1,882 untouched. |
| `context107 --switch` | `962c61d` | After the first NVK fault, channels 2, 1 and 2 completed in order. The third submission used a 32-byte push to reuse channel 2's saved render target, scissor and color. It restored the first color in the 672-pixel overlap and left the total changed-pixel count at 2,214. |

The second run checked context state through its effect on the full image.
For each draw the test checked RGB on pixels covered by a clear and all
four bytes on the untouched pixels.

## NVK and display on the same boot

The [same Debian Mesa NVK build](../render-node/README.md) enumerated GV11B
in both attempts. During `vkCreateDevice`, its 7,436-byte graphics push
raised the GR FECS error aggregate bit (`0x80000`). The kernel returned
`EIO` for the submission and NVK reported `VK_ERROR_DEVICE_LOST` (`-4`).
The aggregate bit identifies the reporting block. The cause of its error
remains undetermined from this capture. The Vulkan triangle was never
submitted. [NVIDIA's GV11B GR interrupt definitions](https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/include/nvgpu/hw/gv11b/hw_gr_gv11b.h)

After the second NVK failure, `modetest` displayed 1920 × 1080 at 59.94 Hz
and the first display copy matched all 8,294,400 bytes. HDMI capture
recorded the test bars and then matched the initial frame exactly after
the test exited.

## Verify the record

```sh
python3 -B compat/results/xavier-20270101/gpu/exec/check.py --git
```

The checker verifies the order of the selected events and the committed
kernel source tree. With the original boot directory, append
`--raw "$X107"` to verify the three serial digests and match the excerpt
against the full recording. The two shorter recordings end at the first
two-draw result and the three-draw channel-switch result respectively.
