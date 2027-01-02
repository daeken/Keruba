# Xavier's first NVK hardware triangle · January 2, 2027

Physical [boot 109](board-109.txt) ran the same Debian arm64 Mesa NVK
`25.0.7-2+deb13u1` package used on [boot 108](board-108.txt). NVK selected
the integrated GV11B and graphics queue family 0. The Vulkan program ran
its vertex and fragment shaders, completed the submission and copied the
offscreen image back to the CPU. All three runs on boot 109 passed and
produced byte-identical PPM files.

![The first NVK hardware triangle, scaled 8× with nearest-neighbor sampling](first-nvk-triangle.png)

The [original PPM](triangle-109.ppm) is 64 × 64. The triangle's vertices are
(8, 8), (56, 8) and (8, 44). Alternating 8 × 8 warm and cool squares cover the
864 pixels in the triangle. The other 3,232 pixels retain the clear color.
Each run reported zero pixel mismatches and zero changes to the 1,152
guard bytes in its Vulkan readback buffer. The PNG is a 512 × 512
nearest-neighbor preview of the first output.

| Boot | Kernel | Result |
| --- | --- | --- |
| [108](board-108.txt) | `962c61d` | The NVK initialization push set the GR FECS aggregate bit. FECS host status `0x20000` and method low word `0x419ea8` identified the failing firmware method request. Vulkan returned `VK_ERROR_DEVICE_LOST` from `vkCreateDevice`. The standalone 2/1/2 graphics channel switch passed afterward. |
| [109](board-109.txt) | `97ff3a9` | The render context bitmap gained one dword entry for the SM warp exception report mask at `0x419ea8`, which NVK programs through a Volta MME macro during queue initialization. Device creation, draw, fence wait and pixel readback passed in all three runs. |

[NVIDIA's GV11B register definitions](https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/include/nvgpu/hw/gv11b/hw_gr_gv11b.h) ·
[Mesa 25.0.7 queue initialization](https://gitlab.freedesktop.org/mesa/mesa/-/blob/mesa-25.0.7/src/nouveau/vulkan/nvk_cmd_draw.c) ·
[Keruba's render context bitmap](../../../../../kernel/xavier/gv11b/gr_buffers.rs)

The driver reported that this NVK configuration is non-conformant. The
result covers the [offscreen triangle probe](../../../../xavier/nvk/README.md)
on this hardware and driver build.

## Verify the record

```sh
python3 -B compat/results/xavier-20270101/gpu/nvk/check.py --git
```

The checker verifies the selected events and committed source trees,
regenerates all 4,096 expected RGB values, checks the PNG against the
eightfold expansion of the PPM and compares the three recorded image
digests to the original PPM. With access to the boot directories, append
`--raw "$X108" "$X109"` to check the serial excerpts and their digests.
Boot 109's three-run recording is checked against the live receive log.
The first-pass recording is an exact prefix of that three-run recording.
