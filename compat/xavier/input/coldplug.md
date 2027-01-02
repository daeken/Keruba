# Coldplug the Xavier test keyboard and mouse

Run this with the disposable Keruba guest's Weston desktop bundle and
its writable `/run` tmpfs. Keep the [uinput fixture](README.md) running
with `--hold`. That mode publishes two devices and sends no input.

In the guest, start `./uinput-check --hold` and wait for its `READY`
line. In a second guest shell, publish the records before starting
Weston.

```sh
sh ./coldplug.sh publish /
export XDG_RUNTIME_DIR=/opt/xdg WAYLAND_DISPLAY=wayland-0
/opt/weston/run seatd &
seatd_pid=$!
/opt/weston/run desktop
```

Use an existing seatd if one is already listening. The helper prints
each discovered event name, device number and classification. Look
for both file paths in Weston's libinput log to verify discovery.
Weston's `--continue-without-input` mode can start even if no events
were discovered. An open desktop alone is insufficient evidence.

After stopping Weston and the fixture, run `sh ./coldplug.sh clean /`
to remove these records. Stop the seatd you started for the test with
`kill -TERM "$seatd_pid"`. Publication and cleanup each take an
explicit absolute root. The fixture test uses a fresh temporary tree.

## What the helper provides

The helper confines its scan to the fixture's virtual input IDs and
names. It checks their advertised key and relative-axis capability
bits, then matches the event's sysfs path, device number, subsystem
and uevent. It writes initialized libudev records named
`/run/udev/data/c13:<minor>` with `ID_INPUT=1`, the keyboard or mouse
classification, and `ID_SEAT=seat0`. The ownership property limits
cleanup to these records. Existing unrelated records stay intact.
Each record is installed atomically and may be published again.

This provides coldplug for a fresh libinput context. It relies on the
fixture keeping both devices alive throughout discovery. Starting a
fixture after Weston is already running requires restarting Weston
for this test. The helper creates neither kernel objects nor uevents.
There is no hotplug, device permission, hwdb or input event injection
logic. Run it in the isolated guest without a separate udev daemon
managing the same devices.

The kernel must supply the canonical
`/sys/devices/virtual/input/inputN/eventM` path and the
`/sys/class/input/eventM` and `/sys/dev/char/13:<minor>` aliases.
The event needs `dev`, `uevent` with `MAJOR`, `MINOR` and `DEVNAME`,
and links named `subsystem` and `device`. Its parent needs
`id/{bustype,vendor,product,version}`, `name` and
`capabilities/{ev,key,rel}`. Libinput still opens the real
`/dev/input/eventM` through Weston's seatd backend and queries its
evdev ioctls. Its udev monitor requires the kernel's receive-side
`NETLINK_KOBJECT_UEVENT` support even in this coldplug flow.

## Fixture test

```sh
sh ./coldplug-test.sh
```

The test checks a keyboard, a relative mouse, unrelated records,
publication twice, malformed capabilities, missing or inconsistent
sysfs data and cleanup. It needs only shell utilities and uses no
live devices or system directories.
