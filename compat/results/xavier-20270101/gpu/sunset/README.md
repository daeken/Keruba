# Keruba’s first GPU-drawn screen

![A pixel-art sunset with the words Keruba, Xavier, GV11B and CE2](first-sunset.png)

On January 2, 2027 UTC, the integrated Volta GPU on an AGX Xavier drew
this picture directly into the active 1920×1080 framebuffer. This is
the **first live HDMI capture** from Alpine’s `/dev/video0`, decoded
from limited-range BT.709. The board’s own HDMI cable runs back into
its Elgato HD60 Pro on PCIe C5.

## What ran

Boot 87 used [`548a89e`](https://github.com/daeken/Keruba/commit/548a89e)
with `--gpu --capture --hdmi-loopback --cpus 8`. The board first passed
the [offscreen check](../copy/README.md), shut down the GPU, saved the
active CBoot picture and compared a grid with the capture card’s first
frame. Keruba powered up the GPU again for the screen test.

The CPU sent 2,181 rectangle fills followed by a guarded copy and a
fence. The [landscape](../../../../../kernel/linux/src/xavier/loopback/sunset.rs)
fits in a single 26,189-word command stream. **CE2 supplied the color of
every pixel.** CBoot’s display controller kept scanning the original
buffer. This exercise used neither shaders nor a mode change.

```text
Keruba GPU surface=1920x1080 fills=2181 words=26189
Keruba GPU GET=0 PUT=0 fence=0x00000000
Keruba GPU GET=1 PUT=1 fence=0x09e34427
Keruba GPU CE2 copy=64 token=0x09e34427 data_and_guards=true
Keruba loopback GPU sunset fills=2181 pixels=2073600 mismatch=0 duration_s=120 setup_us=319369 check_us=809684
Keruba loopback changes=1 original restored=true
```

Keruba used an in-memory CPU rendering only for comparison. All
2,073,600 words matched after the GPU powered down. Three live captures
taken 73 seconds apart from first to last matched byte for byte. After
two minutes Keruba restored the original picture and a fresh capture
matched the pre-test picture. The timing above includes setup, reference
generation and logging. It does not measure raw GPU throughput.

## Replay the cable check

From this directory, run the following commands with Rust and gzip.

```sh
rustc --edition 2024 -O check.rs -o /tmp/keruba-check-sunset
gzip -cd first-sunset.y4m.gz | /tmp/keruba-check-sunset
```

The [checker](check.rs) rebuilds the same rectangles and compares
every sample of the [original I420 frame](first-sunset.y4m.gz).
A linear-to-sRGB transfer followed by limited-range BT.709 fits the
observed output to within one code value on all 3,110,400 samples.
This is an empirical model of this board’s display and capture path.
It does not identify which component performs each conversion.

| Artifact | SHA-256 |
| --- | --- |
| Uncompressed first live Y4M frame | `454577446cbc0e1e65e85559d8b270d23bb3646e7ac9c903c1360bcadb9b7baa` |
| Pre-test and restored Y4M frame | `eff26bbde1ce9c26abf1721db8d5c1cc740e4316b111dd85065c333bc22f0e32` |
| First GPU screen serial excerpt, with TCU framing | `e439510380fa311fbcfd64d522877c33b2557096dbbb88a549da9191b9e2e5e3` |
| Full run from Keruba’s first line through power down | `1e8d5c6e752ba6c2a629cf9eedba0719ea8a66d3e197d0bba812ff4b911e2089` |
| Boot Image | `d1c1e8858195ff7e8ef5df46060032e30b296515532e1cbfdd406d2e02bcbf1a` |
