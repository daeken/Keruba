# Keruba Display

On the development Jetson AGX Xavier, Sway renders to the HDMI port.
The board's PCIe capture card sees that output over a real HDMI cable.
The [camera reader](capture.c) opens `/dev/video0`, checks the V4L2
format and sends the picture through a single authenticated SSH session.
A Mac can show that feed in a native AppKit window. Its keyboard and mouse events go
through the carrier serial adapter and [the existing Sway seat](../sway/README.md#control-sway-over-serial).
The board needs neither a desktop sharing server nor a USB keyboard.

## Using the lab app

Opening the app leaves the board alone. A **Previous capture** badge
identifies the optional static preview. The app uses a private relay
bound to a specific serial host. A stock build has no board address.

1. Choose **540p** for motion or **1080p** for text. HDMI stays at 1080p.
2. **Boot Xavier** restarts the dedicated test board. Save work on it first.
   The controller checks the boot files and storage, selects the alternate
   Keruba entry and starts Alpine, Sway and the terminal. Ubuntu remains
   the default. This took about 90 seconds in our native app test.
3. Wait for **Live**. Before typing or clicking in the video, choose one
   of the launchers or work at the shell.
   - **GPU demo** runs `/opt/sway/showcase --cuda`. CUDA draws Tide,
     Vulkan draws a cube, and glmark2 renders the jellyfish with OpenGL ES.
     Allow about two minutes for the report.
   - **Explore Tide** opens an [interactive CUDA scene](../cuda/tide/README.md#explore-tide-on-the-xavier).
     Drag the knot, scroll to zoom, press Space to pause, R to reset or
     Escape to exit. The button appears on equipped stations. To run it
     again from a terminal, type `sh /run/board/play-tide`.
4. **Stop** closes the applications, restores the serial terminal and
   HDMI output and selects Ubuntu on reboot. Wait for **Stopped**.
   Stop or close before putting either Mac to sleep. Sessions end after
   about 30 minutes. Files in `/opt` and `/run` disappear at shutdown.

The guest shell is root on an experimental writable system. The app
accepts US ASCII and navigation keys. Use **Shortcuts** for the full list.

When **Shortcuts** shows **Mouse / trackpad**, move over the
picture to point, click in a window to focus it, drag to select
text or scroll vertically. Left, middle and right buttons work.
A click in the video goes to the guest and disables the demo launchers
for this session. Opening a sheet, switching to another app or
losing the feed releases held buttons. A drag past the edge stops
at the last display pixel. The letterbox bars ignore new clicks.

| Keys | What happens |
| --- | --- |
| ⌘ Return | Open a terminal |
| ⌘ arrows | Focus another window |
| ⌘ F | Toggle fullscreen for the current Wayland window |
| ⌘ S | Save the current video frame on the Mac as a PNG |
| Ctrl+] then h or v | Split horizontally or vertically |
| Ctrl+] then q | Close the focused Wayland window |
| Ctrl+] then i, j, k or l | Move the guest pointer up, left, down or right |
| Ctrl+] then Space or r | Click left or right |
| Ctrl+] then p | Request a full-size HDMI still in guest RAM |
| Ctrl+] then x | End the session |

If no new frame arrives for three seconds the app labels the last frame
and suspends keyboard and mouse input. It also gates input on the current boot,
the console's ready signal and a live video connection. Check the
physical serial console if a session fails to return to Ubuntu.
Only one operator should use the board at a time.

## Wire format

The Jetson reads complete 1920 × 1080 planar I420 frames with BT.709
limited-range color. The optional 960 × 540 mode averages each 2 × 2
group of samples independently in Y, U and V with round-to-nearest.
The AArch64 version uses NEON. Full size preserves every camera byte.
Both modes cap acquisition at eight frames per second. The Y4M rate
is a target. Actual arrival times vary with the workload.

The sender keeps an 8 MiB Zstandard window and a 1 MiB match table
(`hashLog = 18`). The larger table helps it find detailed pictures in
the window when the scene pauses. The sender flushes on every picture
and ends the stream with a checksum.
[decode.py](decode.py) checks the format, size and stream ending. The
first complete frame can be displayed before the final checksum arrives.
A partial frame is never passed to the window. The decoder requires
Python 3.14 or later with `compression.zstd`. For replay, the optional
`--metrics` writes the zero-based frame number, elapsed microseconds and
SHA-256 of the six-byte `FRAME\n` marker plus planar pixels to stderr.

```sh
python3 -B decode.py --metrics < desktop.y4m.zst > desktop.y4m 2> frames.txt
python3 -B decode.py --half < preview.y4m.zst > preview.y4m
```

The original [two-minute recording](../../results/xavier-20270101/gpu/live-display/README.md)
documents the first interrupted stream. The display launcher now has an
explicit `--display` option with a 35-minute upper bound. The ordinary
SSH smoke test still uses its two-minute limit.

## Building for a dedicated lab

The app needs Apple Silicon, macOS 14 or later, Swift command-line tools
and Homebrew Python. The serial host used here is another Mac on the same
lab network with Homebrew Python, OpenSSH and a private, pinned connection
to the Ubuntu recovery installation on the Xavier. Keep the fixture out of
Git. Only the person operating the kit should be able to modify the files
or use the relay.

### Board and serial host

Start with the [desktop image](../sway/README.md#boot-with-the-desktop-files-already-installed)
built with the serial seat, the single-connection Dropbear tools, the
CUDA packages and the V4L2 loopback. Build the launcher in the checkout.
Build the capture reader on AArch64 Linux with a glibc and Zstandard
version compatible with the libraries in the Mesa bundle.

```sh
python3 -B scripts/xavier_alpine.py --ssh-launcher ssh-once
cc -std=c11 -O3 -Wall -Wextra -Werror -Wpedantic -s \
  compat/xavier/display/capture.c -lzstd -o display-capture
```

For a timing run only, compile with `-DKERUBA_CAPTURE_TIMINGS`. The
reader buffers one record per picture in memory and prints it to stderr
after closing the video stream. Each `display-timing` record gives the
zero-based index, start offset, acquisition, scaling, compression and
output times in microseconds, then compressed bytes and write calls.
Times include scheduling delays and time blocked in a system call.
The header and final checksum are outside the per-frame totals.

Place the launcher, capture reader, [SSH peer](../ssh_peer.py),
[station program](station.py), local board check and fixture on the serial
host. The serial monitor must already own the carrier UART at 115200 baud.
It supplies the following files for the duration of the session.

| File or program | Contract |
| --- | --- |
| Recording | Append-only raw bytes from the carrier UART |
| Control directory | `pid` contains the monitor PID. `tx` is a private FIFO taking `tx ` followed by hex bytes and a newline, one atomic record at a time. |
| Operator preflight program | An executable called with `check` or `reboot`. It must exit successfully and print `OK check` or `OK reboot` on its last line. |

The preflight is specific to the installed hardware. In our fixture it
verifies the pinned Ubuntu boot files and Keruba image, the exact boot
menu, the default entry, the [NVMe extent and its guards](../../../kernel/xavier/README.md#alpine-on-a-writable-nvme-extent),
direct readback, a read-only ext4 check of a temporary copy and the
installed desktop bundle checksums. Only `reboot` restarts the board.
An incorrect extent can direct writes into the host filesystem. If the
mapping has changed, stop and provision a new guarded image before
booting Keruba. This software never edits the boot menu.

The fixture is private JSON. Use relative paths from its directory for
the following keys. Set `host` and `board` to the serial host's and the
Xavier's expected lab IPv4 addresses. The SHA-256 values cover the exact
bytes of the local programs and the three installed guest programs.

```json
{
  "host": "192.0.2.1",
  "board": "192.0.2.2",
  "control": "monitor",
  "recording": "uart.rx",
  "monitor_pid": 12345,
  "preflight": "check-board",
  "peer": "ssh_peer.py",
  "launcher": "ssh-once",
  "capture": "display-capture",
  "sha256": {
    "preflight": "...",
    "peer": "...",
    "launcher": "...",
    "capture": "...",
    "keruba-desktop": "...",
    "dropbear": "...",
    "dropbearkey": "..."
  }
}
```

For direct mouse input, also build the [optional pixel controller](../input/README.md#absolute-pointer-for-the-mac-viewer)
and place it on the serial host. Add `"pointer": "keruba-seat-pixel"`
to the fixture. In the `sha256` object, add `pointer` with the digest
of that binary and `coldplug` with the digest of the installed
`/usr/local/share/keruba-desktop/coldplug.sh`. Pin the matching version
of the SSH peer. Omit these three new fields for keyboard-only sessions.

The controller is unpacked under `/run/board` and runs with the Mesa
bundle's dynamic loader. It leaves the NVMe installation unchanged.
After the Sway connection succeeds, the station reports `POINTER`
followed by `READY`. The viewer maps both resolutions to 1920 × 1080
using the same rectangle it draws on screen. It sends absolute
pointing events at most once per display refresh in the viewer (24 Hz).
Buttons and scroll steps travel separately with their own positions.

To offer **Explore Tide**, also place three files on the serial host
and pin each SHA-256 digest in the fixture. Use all three keys below
at the top level for filenames and inside `sha256` for their digests.

| Key | File to stage |
| --- | --- |
| `tide` | [Interactive ARM64 Tide executable](../cuda/tide/README.md#build-and-run-the-interactive-client) with DMA-BUF support |
| `shader` | PTX built from the matching `tide.cu` with both entry points |
| `play` | [play-tide](../cuda/tide/play-tide) |

Use this option with a pointer-enabled configuration and a CUDA-capable
desktop image. The relay reports `TIDE` before `READY` only after the
new files verify on the board and the Wayland pointer is active.
The relay carries none of NVIDIA's driver libraries.

The station waits for one fresh CBoot menu with Ubuntu primary at 1 and
Keruba desktop at 8. It checks for the expected hardware, storage marker,
programs and DHCP lease. It exchanges the public keys and capture program
using the [single-connection protocol](../../../kernel/xavier/README.md#one-ssh-session-on-the-xavier),
verifying the public digests over the separate serial link. The server
closes its listening socket before handling the connection. Video travels
through SSH. Only the serial host submits keyboard input. The session
ends on Stop, stdin EOF, a timeout or the end of video. The controller
attempts to restore Ubuntu even if the client disconnects.

### Mac application

Copy the serial host's exact station source and private JSON to the build
machine, retaining their names. The following commands create a local,
ad-hoc signed application. Replace the example host and directory. The
normal SSH client must already recognize the serial host and support
noninteractive access. A relay built for one fixture checks both file
digests before starting the controller.

```sh
cd compat/xavier/display
python3 -B make-relay.py serial-host /absolute/fixture/directory station.py fixture.json relay
./build-mac.sh "Keruba Display.app" ./relay
"Keruba Display.app/Contents/Resources/relay" --check
open "Keruba Display.app"
```

Pass a third argument to `build-mac.sh` for an optional previous PNG
capture. The build runs an offline self-test of color conversion, input
and session control. The relay's `--check` contacts the lab and runs
only the board check. The SSH relay and site configuration stay private.
The source tree contains no board keys, firmware, CUDA libraries or site
preflight program for this viewer.

## Offline tests

```sh
cd compat/xavier/display
python3 -B test-station.py
python3 -B test-display.py
# Also exercise both C capture formats on Linux using generated pixels.
python3 -B test-display.py /path/to/display-capture
"Keruba Display.app/Contents/MacOS/KerubaDisplay" --self-test
```
