# Orbital Dawn on Xavier · January 2, 2027

On physical [boot 109](board-109.txt), Debian Mesa NVK rendered an original
3D scene on the Jetson AGX Xavier's integrated GV11B. The Vulkan scene
shows a rotating spacecraft above five mountain ridges at sunrise. The
sky, indexed terrain and spacecraft meshes used shaders and a depth
attachment. The GPU rendered each pose offscreen at 960 × 540 and copied
the image into a host-visible readback buffer. The CPU checked every
pixel and the buffer guards after waiting on the Vulkan fence.

![Orbital Dawn GPU readback at 960 by 540](first-orbit.png)

The [241-frame log](double-109.log) records 120 distinct frame hashes.
The next 120 matched the first cycle in order, and frame 240 returned to
frame zero. All frames were opaque and all copy guards passed. The kernel
reported 244 consecutive completed EXEC submissions during that run. The
last PPM from both the 121-frame and 241-frame runs matched the original
single-frame PPM byte for byte. The PNG above preserves that PPM's RGB
pixels exactly.

The kernel was at `97ff3a9` and the [scene client](../../../../xavier/orbit/README.md)
was built from `aa32d96`. The serial records the SHA-256 digests of the
arm64 `orbit109` and `kms-present` executables. NVK reported its
non-conformant configuration warning.

## HDMI loopback

Once the render app exited, the CPU-side [KMS presenter](../../../../xavier/present/README.md)
read the original PPMs into XRGB8888 dumb buffers on `/dev/dri/card0`.
It scaled the 64 × 64 [triangle](../nvk/triangle-109.ppm) 16× and centered
it at (448, 28). It scaled the 960 × 540 dawn still 2× to fill 1920 × 1080.
Keruba's CE2 path copied each frame to scanout. The HDMI capture device
recorded one BT.709 limited-range I420 frame of each still. HDMI
presentation used saved images after rendering. After the second
presentation the HDMI frame again matched the boot capture byte for byte.

![Orbital Dawn HDMI capture downscaled to 960 by 540](dawn-hdmi.png)

[Triangle HDMI capture](tri-109.y4m.gz) · [Orbital Dawn HDMI capture](dawn-109.y4m.gz)

The HDMI preview is a 960 × 540 FFmpeg area downscale of the original
capture with BT.709 limited-to-full RGB conversion.

```sh
gzip -dc dawn-109.y4m.gz | ffmpeg -i - \
  -vf 'scale=960:540:flags=area:in_color_matrix=bt709:in_range=limited:out_range=full,format=rgb24' \
  -frames:v 1 dawn-preview.png
```

The checker samples luma and chroma at the center of every scaled source
pixel. Against BT.709 predictions, the observed peak Y, Cb and Cr errors
were (4, 3, 3) codes for dawn and (3, 1, 3) for the triangle. The respective
mean errors were (0.87, 0.53, 1.09) and (2.37, 0.79, 2.47) codes. The
checks allow a six-code peak and three-code mean. Sampled triangle borders
were within one code of nominal black, with a two-code limit. Independently,
the area-converted HDMI preview averaged at most 2.45 RGB codes from a
reference YUV-to-RGB conversion, with a 3.5-code mean limit. The archived
capture digests also match exactly.

```sh
python3 -B compat/results/xavier-20270101/gpu/orbit/check.py --git
```

Add `--raw "$X109"` with access to the original boot directory to match
the selected lines, both milestone prefixes and every EXEC completion to
the preserved serial and live receive log.
