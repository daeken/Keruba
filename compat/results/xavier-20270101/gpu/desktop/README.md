# First windowed Weston desktop on Xavier

Boot 144 ran kernel `659f55e9` on the physical Jetson AGX Xavier. Weston 14.0.2 loaded desktop shell on the native DRM backend. Its OpenGL ES renderer reported Mesa 26.1.6 Zink and NVK on GV11B. The terminal had a live PTY slave and committed its xdg-shell surface with the shell title. The [selected desktop evidence](board-144.txt) records the terminal, compositor and EGL outcomes.

![The terminal on the first desktop, with uname and the DRM nodes on screen](first-terminal-144.png)

The startup script ran `uname`, `uptime` and `ls` on the terminal PTY, then entered the Alpine shell. Applications were launched from the serial console. This boot did not exercise keyboard or mouse input.

The [Tide client](../../../../xavier/cuda/tide/README.md#open-a-desktop-window) from `77d80384` was started from the shell with `--wayland --desktop --dmabuf`. A protocol trace shows the 960 x 540 scene window, its 32-pixel title bar and two imported buffers. In a separate [240-frame run](tide-144.txt), CUDA wrote into both registered buffers, and Weston received 240 commits and returned 240 callbacks and 240 releases. Tide checked the guards and alpha and repeated all 120 phases byte for byte. The physical HDMI capture contained 64 distinct samples out of 64.

![Tide in a separate window over the live terminal](first-windows-144.png)

Boot 143 had already shown the registered DMA-BUF path fullscreen under kiosk shell, with the same sampled frame hashes and stream hash and 240 commits, callbacks and releases. Its [DMA-BUF run](../cuda-tide/dmabuf-143.txt) took 23.476 s in the render loop and 23.630 s in the Wayland timer. Boot 144 took 23.810 s and 24.054 s respectively. These are individual runs under different shell configurations.

During an earlier overlapping Tide and EGL attempt, Nouveau `EXEC` returned `EBUSY` and `weston-simple-egl` failed to initialize. The Tide side finished its 120 frames. A separate `weston-simple-egl` run completed 67 frames in five seconds. Those runs establish separate EGL operation and the first observed overlap failure.

```sh
python3 check.py
python3 check.py --git REPO --raw BOOT144
```

The optional raw check accepts the private archive or its capture directory. It verifies selected protocol and application evidence and streams the capture for frame counts and fingerprints. The two public PNGs are conversions of the original 1080p HDMI samples.
