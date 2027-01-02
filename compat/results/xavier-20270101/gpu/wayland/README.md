# First headless Wayland tests on Xavier

Both tests ran on the physical Jetson AGX Xavier in Keruba Boot 111 on January 2, 2027. The kernel revision was `1044dd4` and the userspace source revision was `c0641c8`. Weston 14.0.2 used a 640×480 headless output with the kiosk shell and the socket `/opt/xdg/wayland-0`.

| Weston renderer | Client | Observed result |
| --- | --- | --- |
| GL via Zink and GV11B NVK, Mesa 26.1.6 | `wayland-info`, then `weston-simple-shm` | Global enumeration exited 0. The five-second SHM run logged 128 surface commits, including the initial empty commit, 127 attaches and frame requests, and 126 frame callbacks and buffer releases. |
| GL via Zink and GV11B NVK, same server | `weston-simple-egl` | `wl_shm_pool` resize failed at `mremap`. EGL initialization ended with `EGL_NOT_INITIALIZED`, exit 134 and zero surface commits. Weston stayed alive. |
| GL via Zink and GV11B NVK, same server | Orbital Dawn with NVK 25 | The xdg-shell surface configured, but the client's Nouveau channel allocation returned `EBUSY` while Weston held the shared channels. Vulkan enumeration failed and the client exited 2 with zero frame commits. |
| Pixman, separate server | Orbital Dawn with GV11B NVK Mesa 25.0.7-2+deb13u1 | The client rendered 12 frames at 960×540 in Vulkan and submitted them as 640×480 `wl_shm` buffers. It recorded 12 commits, 12 frame callbacks, 11 buffer releases and exit 0. |

The GL server continued past an allocator initialization warning and reported the GV11B-backed GL renderer. `wayland-info` listed the DMA-BUF global. DMA-BUF import, Wayland EGL, simultaneous GPU clients and HDMI output remain outside the successful results recorded here. The 128 commits count Wayland protocol requests. All 12 Vulkan readback hashes from the Pixman test match the same poses in the [Boot 109 offscreen sequence](../orbit/double-109.log). These hashes cover the client's source frames before SHM presentation.

## Reproduce

Use the Boot 111 kernel and its Debian arm64 runtime bundles under `/opt`. The GL test used the original unmodified `weston-addon.tgz` launcher before the GBM additions. The Pixman test used `weston-gbm.tgz` after the GL server stopped. Use the `wl-client-arm64.tgz` bundle and NVK 25 runtime for the [Orbital Dawn client](../../../../xavier/wayland-client/). Bundle SHA-256s are recorded in [board-111.txt](board-111.txt).

With the original Weston bundle extracted, run these commands in the Keruba guest. Wait for the socket before starting the clients.

```sh
cd /opt
mkdir -p /opt/xdg
chmod 700 /opt/xdg
export XDG_RUNTIME_DIR=/opt/xdg WAYLAND_DISPLAY=wayland-0 ORBIT_VULKAN=25
w=/opt/weston/run
wcg=/opt/wl-client/run
"$w" headless >wh2.log 2>&1 &
wp=$!
timeout 15 sh -c 'until [ -S "$XDG_RUNTIME_DIR/$WAYLAND_DISPLAY" ]; do sleep 1; done'
timeout 9 "$w" info >info.log 2>&1
WAYLAND_DEBUG=1 timeout -s INT -k 3 5 "$w" shm >wh2shm.log 2>&1
WAYLAND_DEBUG=1 EGL_LOG_LEVEL=debug timeout -s INT -k 3 10 "$w" egl >wh2egl.log 2>&1
timeout -k 3 65 "$wcg" --frames 5 --hold-ms 200 >firstwl.log 2>&1
kill -TERM "$wp"
wait "$wp"
```

After stopping the GL server, extract the updated Weston bundle and run the separate Pixman instance. The launcher substitution changes the renderer while keeping the other headless arguments.

```sh
tar -xzf /opt/weston-gbm.tgz -C /
sed 's/--renderer=gl/--renderer=pixman/g' /opt/weston/run >/opt/weston/pix
chmod 755 /opt/weston/pix
/opt/weston/pix headless >pix.log 2>&1 &
wp=$!
timeout 15 sh -c 'until [ -S "$XDG_RUNTIME_DIR/$WAYLAND_DISPLAY" ]; do sleep 1; done'
timeout -k 3 65 "$wcg" --frames 12 --hold-ms 200 >wl25pix.log 2>&1
kill -TERM "$wp"
wait "$wp"
```

## Verify

Run from this directory with Python 3. The default check validates the excerpts and the 12 matching hashes against Boot 109. Pass `--raw` to verify the original file fingerprints, ordered log excerpts, launch and exit boundaries in the serial capture, and SHM protocol counts. Use `--git` with local history to verify the kernel tree and the userspace source revision.

```sh
python3 check.py
python3 check.py --raw /path/to/original/boot-111-captures
python3 check.py --git
```
