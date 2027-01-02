# Serial control of the Xavier Wayland desktop

Boot 175 used CBoot entry 8, kernel `e32acf1c` and the guarded NVMe
[offline desktop](../offline-desktop/README.md). The first build of the serial helper
sent typing and shortcuts to Sway windows through Linux uinput. The first session produced the exact greeting
`Hello from Keruba!` and two distinct graphical terminal PTYs. Its
first still was incomplete and rejected. The update in `dc0a3d3f` loops
over short writes to finish each snapshot.

With the updated helper, typing again reached the focused terminal and
**Ctrl+]** followed by **p** saved five complete 1920 × 1080 HDMI
stills. The Vulkan cube used NVK, with 240 frames requested on its
command line. Its log verifies hardware selection and completion.
The OpenGL ES jellyfish completed its 55-second configured scene and
reported 14 fps. The HDMI still shows the Vulkan client during the run.

![Vulkan cube controlled from the serial keyboard](keruba-interactive-vk.png)

Both serial sessions exited successfully and restored the original
terminal settings. Sway recorded two layout transaction timeouts in the
first session and six in the second. The final HDMI frame matched the
boot image.

After the interactive test, Keruba verified the previous launcher and
manifest digests, then installed the console launcher, helper, coldplug
script and updated manifest into the NVMe root. Ubuntu read back all
four payloads byte for byte, verified executable permissions, matched
all 31,746 mapped pages including both guards and completed the ext4
filesystem check. The return to Ubuntu used entry 1.

## Installed console on Boot 176

The next clean boot started `keruba-desktop console` directly from the
updated NVMe root. The launcher verified its installed helper and local
package manifests. The same four payload hashes were also recorded
in a separate QEMU boot of an image built with `--seat`.
The physical run used those files from the SSD. Artifact export followed
the session.

Serial typing edited `Kerubx` to `Keruba` with Backspace and changed
`A3` to `A23` with the left arrow. The terminal returned the expected
`uname -srmo` result. The run verified three graphical terminal PTYs,
left and right focus, horizontal and vertical splits, two fullscreen
toggles and window close. The helper counted 465 keyboard actions,
four pointer movements and eight complete HDMI stills.

![The Vulkan cube and OpenGL ES jellyfish with three terminals](keruba-sway-live.png)

The Vulkan cube ran with 210 frames requested, and both GPU clients
completed. glmark2 reported 12 fps for its configured 42-second
jellyfish scene. The still captured both clients while they were
running. Sway logged ten transaction timeouts and six libinput delays
up to 81 ms. The serial console exited normally and restored terminal
settings. HDMI returned to the original frame, and Ubuntu verified
the installed bytes, executable modes, extent, guards and filesystem
after shutdown.

[Desktop controls](../../../../xavier/sway/README.md#control-sway-over-serial)
· [Selected receipt](receipt.txt)

```sh
p=compat/results/xavier-20270101/gpu/serial-desktop
python3 "$p/check.py" --git .
python3 "$p/check.py" --raw "$BOOT_175_ARCHIVE" "$BOOT_176_ARCHIVE"
```

Raw replay accepts the capture directory or sealed ZIP for either boot.

| Boot | Sealed ZIP SHA-256 |
| --- | --- |
| 175 | `0a999da772c0d07955d616e33b24a4a5ab026fd8c3cd1fda4d02d1e4d4c09b83` |
| 176 | `1fa2ca995e1e980cc2ba160ddd880b8ad62e1e94952b156cd2ff3c898aae9c1e` |
