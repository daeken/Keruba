# First HDMI frame on the Jetson AGX Xavier

On January 2, 2027 UTC, Keruba received a 1920 × 1080 progressive HDMI
frame on the first DMA attempt with the Elgato HD60 Pro in C5. The
board's HDMI output looped back to the capture card. CBoot had
initialized and driven the display. The decoded frame showed NVIDIA's
firmware boot logo. The original Y4M and its decoded view are private.

## Physical milestones

| Run | CBoot selection UTC | First serial capture | Result |
| --- | --- | --- | --- |
| 73 | 03:46:09.997 | [Outbound window](first-window.bin) | Enumerated the card. The C5 probe refused the outbound iATU limit after register readback. |
| 74 | 03:48:11.430 | [Firmware reply](first-version.bin) | C5 reached Gen1 ×1. Firmware reported version 1.11 with provisional `0xbbbbbbbb` and the receiver probe stopped. |
| 75 | 03:50:35.338 | [Receiver lock](first-lock.bin) | Firmware reached ready `0xaaaaaaaa`. The receiver locked to 1920 × 1080 progressive RGB with DMA off. |
| 76 | 03:55:21.394 | [First DMA frame](first-frame-prompt.bin) | Firmware progressed from provisional to ready. C5 DMA delivered slot 0 and Keruba exported one Y4M frame in RAM. |

The card has a 1 MiB BAR0 and a 4 KiB BAR5. Run 73 tried to end
the outbound translation at the last byte of BAR5. Run 74 used the
bridge's 2 MiB aperture. The first two failures were confined to the
optional capture probe. All four runs reached Alpine 3.25.1 from the
guarded eMMC root with eight CPUs.

The first DMA kernel was built from the archived development tree
`3ee0b0d99f125c8324048d08f7b3cea3ce716455`, now preserved exactly in
[commit 1f04723](https://github.com/daeken/Keruba/commit/1f047238cbc1d571448bf2dcd977031c0b78ac30). The [record](record.json) pins
the exact source tar, kernel image, ELF and serial captures.

## The captured frame

The HD60 Pro reported a completed preview in slot 0. Keruba sent
STOP, checked that PCI bus mastering was disabled on the card and
bridge, and invalidated the CPU cache before reading the slot.
The copy checked every one of the 388,800 64-bit pixel words.
The original canary `0xcf269da74530b118` was absent from all of them.

The read-only RAM file `/dev/hdmi-boot.y4m` contained a 72-byte header
and 3,110,400 bytes of limited-range I420. The guest, Studio receiver
and archived copy on the Air agreed on 3,110,472 total bytes and
SHA-256 `eff26bbde1ce9c26abf1721db8d5c1cc740e4316b111dd85065c333bc22f0e32`.

The receiver's independent timing counters agreed on the nominal
60 Hz mode. The driver rounds nearby rates, including 59.94 Hz, to
that mode. The Y4M header's `F60:1` declares the nominal rate.
The evidence covers a single frame.

The RAM file listed January 1, 1970 because it was installed before
the filesystem clock started. The boot RTC read 03:55:39 UTC, and
Alpine first printed 03:55:53 UTC. The two readings came from
different initialization stages.

## Boot and filesystem checks

Ubuntu's original boot entry remained the default and resumed after
every run. Ubuntu checked its kernel and initrd, matched direct eMMC
reads to all 16,386 pages of the backing file, and found the same
guard SHA-256 throughout. All four shutdowns flushed and stopped
eMMC cleanly. All four ext4 images passed `e2fsck -fn` and preserved
the earlier test payload.

Each kernel also ran two local QEMU boots from a copy of the Alpine
fixture. The second boot recovered the marker written by the first.
The physical serial and original frame provide the C5 and HDMI evidence.

## Replay

Run `python3 -B compat/results/xavier-20270101/hdmi/check.py` from the
repository root to verify the public record and the four prompt files.
Use `--window-archive`, `--version-archive`, `--lock-archive` and
`--frame-archive` with the corresponding unpacked private directories.
The optional `--frame` argument checks a supplied original Y4M's
header, pixel count, canary scan and SHA-256.
