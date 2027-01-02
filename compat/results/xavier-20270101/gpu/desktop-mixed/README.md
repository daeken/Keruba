# Mixed windowed graphics on Xavier

Boot 146 used kernel `fdec8626`, the same physical Jetson AGX Xavier, and Weston desktop shell. The [windowed Tide client](../../../../xavier/cuda/tide/README.md#open-a-desktop-window) used registered CUDA buffers exported to Weston as linear DMA-BUF planes. Weston and the stock `weston-simple-egl` program used Mesa Zink and NVK. This extends [Boot 144](../desktop/README.md), where the first overlapping EGL launch failed after Nouveau `EXEC` returned `EBUSY`.

| Launch order | Tide commits, callbacks and releases | Render loop | Wayland elapsed | Distinct HDMI samples |
| --- | ---: | ---: | ---: | ---: |
| EGL first | 240 each | 27.844 s | 28.237 s | 62 of 64 |
| Tide first | 240 each | 28.502 s | 29.141 s | 62 of 64 |

EGL reported frame progress in both runs and all four application exits were successful. Both Tide runs verified their guards and alpha, compared all 120 phases byte for byte across the two loops, and reported the same stream hash. The logs show the compositor and first client occupying logical slot pairs 0 and 1, with the second client in pair 2. The CUDA path also used pairs 4 and 5 for copy and graphics work. These are logical allocations. GPU batches ran serially.

[Play the Tide-first HDMI recording](keruba-desktop-3d.mp4) or [view the terminal still](sunrise-146.png). In that recording the luma patch inside the EGL window had 41 distinct samples and 45 changes between adjacent samples. The disjoint Tide patch had 54 distinct samples and 53 adjacent changes. These are capture-sample counts at a nominal 8 Hz.

The first larger launch attempt failed to start Tide when `vfork` returned `EAGAIN`, and the second EGL process exited with status 130. After closing the terminal PTY and setting `mesa_glthread=false`, two EGL clients and a 120-frame Tide run completed. EXEC traces show activity in all six logical pairs. Weston and the two EGL clients used pairs 0 through 2, and the Tegra path used 3 through 5, including the copy runlist in pair 4.

The [selected receipt](board-146.txt) and [Tide excerpts](tide-146.txt) are independently replayable. `--raw` accepts the private archive or its capture directory. `--media` checks the published MP4 and PNG fingerprints.

```sh
python3 check.py
python3 check.py --git REPO --raw BOOT146 --media
```
