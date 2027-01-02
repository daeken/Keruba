# Xavier uinput and evdev fixture

Build with stock Linux input headers. Run the default test only in the disposable guest with its compositor stopped. The caller needs the guest's existing access to `/dev/uinput` and the new `/dev/input` nodes.

```sh
gcc -std=c11 -O2 -Wall -Wextra -Werror -Wpedantic -Wformat=2 -static \
  uinput-check.c -o uinput-check
./uinput-check
```

The fixture creates a `BUS_VIRTUAL` keyboard and mouse under vendor `0x4b52`, products 1 and 2, version 1. It discovers each kernel-assigned `inputN` through `UI_GET_SYSNAME`, finds its `eventN` child in sysfs, and checks the matching device name, IDs, device numbers, capabilities and `uevent` device name. The test uses the nodes assigned by the guest.

The keyboard sends a fixed `KEY_A` press and release. The mouse sends `REL_X=7`, `REL_Y=-4`, and a `BTN_LEFT` press and release. Each of the four reports ends in `SYN_REPORT`. The fixture verifies their event types, values and monotonic timestamps. It uses an epoll watch on each duplicate, verifies that draining the original leaves the duplicate at `EAGAIN`, then reads both release reports through the duplicates after closing the originals. The monotonic timestamp check allows 50 ms of tolerance around the report.

Run `./uinput-check --hold` to register the keyboard and mouse for discovery, close the fixture's own evdev readers and wait after printing `READY`. The keyboard advertises common US keys, including letters, digits and modifiers. The mouse advertises three buttons and a relative wheel. This mode emits zero events. SIGINT, SIGTERM or SIGHUP destroys both devices.

## Weston desktop cue

Run `./uinput-check --desktop` in the isolated Keruba guest harness. After the fixture prints `READY uinput devices=2 desktop=1 waiting=SIGUSR1`, [publish the two seat records](coldplug.md), start Weston and open a fresh stock `weston-terminal` and focus its empty Keruba shell prompt using the US keyboard layout. Manually send `SIGUSR1` to the fixture PID from the harness.

The fixture sends two relative mouse reports without buttons, then types the fixed `uname -a` command followed by Return. Each key has separate press and release reports. After `COMPLETED`, the harness can check the terminal output or capture it while both devices remain registered. Send `SIGTERM` to destroy the devices. An interrupted cue run returns failure if it stops before `COMPLETED`.

## Kernel API expected

- `/dev/uinput` implements `UI_GET_VERSION` with version 5 or later, `UI_SET_EVBIT`, `UI_SET_KEYBIT`, `UI_SET_RELBIT`, `UI_DEV_SETUP`, `UI_DEV_CREATE`, `UI_GET_SYSNAME` and `UI_DEV_DESTROY`. Each write accepts whole `struct input_event` records and delivers completed reports to the evdev node.
- `/sys/class/input/inputN` exposes its `eventN` child, `id` and `capabilities` files. `/sys/class/input/eventN` exposes `dev`, `uevent` with `DEVNAME=input/eventN`, and `device/name`.
- `/dev/input/eventN` implements character-device metadata, `EVIOCGNAME`, `EVIOCGID`, `EVIOCGBIT` and `EVIOCSCLOCKID` with `CLOCK_MONOTONIC`. Nonblocking reads on the empty event queue return `EAGAIN`. Duplicate descriptors share the queue and nonblocking state. Epoll reports `EPOLLIN` for completed unread reports.
