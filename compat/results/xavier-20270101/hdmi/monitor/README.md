# Live HDMI preview and moving-frame verification

On January 2, 2027 UTC, the physical AGX Xavier captured its moving
[Keruba loopback chart](../loopback/README.md) through the HD60 Pro.
Run 81 used kernel commit `5af13c6`. The
[monitor client](../../../../xavier/hdmi-view.c) read 1920 × 1080 I420
frames, reduced them to 640 × 360, and sent a paced Y4M preview through
`tee` and `nc` to the Studio. The Studio timed each complete frame and
encoded the original chart footage.

[Watch the 96-frame preview](preview.mp4). The guest finished the capture
in 12.020 s. The Studio received all 96 frames and observed 48 ordered
marker changes across all 16 positions. The frame arrival intervals
ranged from 82.383 to 190.862 ms. The guest copy and the Studio stream
matched by SHA-256. The [Studio timing log](live81.json) contains relative
arrival times in microseconds.

A separate unpaced run read 3,600 full frames of the moving chart in
60.539 s, about 59.47 reads per second. The
[compressed sample log](all81.txt.gz) contains eight YUV color triples,
sixteen gray levels and sixteen marker luma readings per frame. Every
sampled swatch and gray agreed with the earlier loopback reference.
The motion sequence covered all 16 positions with 242 ordered changes.
These observations cover completed reads and sample points. The Studio
timestamps include transfer and receiver time.

After the framebuffer restored, the original and newly read HDMI stills
matched byte for byte. A one-shot SSH session carried a separate
96-frame preview of the restored static splash. That capture remains
private. The clean shutdown reported 3,795 published frames and zero
late candidates. Ubuntu verified the guard digest and all five
`e2fsck -fn` passes.

Run `python3 -B compat/results/xavier-20270101/hdmi/monitor/check_monitor.py`
from the repository root to verify the public media, timings and sample
log against the [record](record.json). Add `--archive` with the unpacked
run 81 directory to replay the Studio Y4M, the separate SSH result,
the [serial excerpts](transcript.txt) and the Ubuntu post-check offline.
