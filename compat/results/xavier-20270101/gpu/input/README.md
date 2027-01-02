# Weston input on Xavier

On physical Jetson AGX Xavier boot 147, Keruba `748e667c` passed a four-report
uinput and evdev fixture at `9b97f505`. The fixture checked nonblocking reads,
descriptor duplication, epoll, monotonic timestamps and removal of both virtual
devices. Weston then found the virtual keyboard and mouse at startup. The seat
advertised pointer capability before advertising both pointer and keyboard.
The traces show keyboard focus, pointer enter and motion, and all 18 ordered
key events for the fixed US-layout `uname -a` and Return sequence in
weston-terminal. Both typing runs removed the devices cleanly.

The strict launcher at `2cf33f29` reached Weston with an empty seat and exited
with status 139. With both devices present, it delivered the same key
sequence. The packaged XCompose data resolved the first run's warning. Weston
reported one transient 33 ms input-processing lag during strict typing.
Launcher `53c76202` rejected an empty seat before opening DRM, with status 69.
It then found both devices in an idle hold run that emitted no keys. The
underlying status 139 remains open.

This covers virtual input devices already present at Weston startup on a
dedicated guest. Hotplug, physical USB input and a full udev manager were
outside the test.

[Terminal still](first-keys-147.png) · [HDMI video](keruba-input.mp4) ·
[Normalized receipt](board-147.txt)

Run `python3 check.py` to verify the public receipt. Add `--media` to verify
the still and video, `--git REPO` to verify the cited source trees, or
`--raw CAPTURE` to replay the checks against the original evidence folder or
its sealed ZIP.
