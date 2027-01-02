# Pointing into the Xavier desktop

On 2 January 2027 the Mac viewer sent absolute pointer positions over the
carrier serial cable to Keruba. A [Wayland client](../../../../xavier/input/calibration/README.md)
on the physical Jetson logged every coordinate it received from Sway.
Its grid covered the whole 1920 × 1080 output. The Mac showed a 960 × 540
feed from the Jetson's HDMI capture card.

| What the viewer sent | What the client received |
| --- | --- |
| The four corners and the center pixel | All five pixel centers exactly, including (0.5, 0.5) and (1919.5, 1079.5) |
| Drag from (240, 270) via (780, 522) to (1500, 800) | Two motion events with the left button held and a release at (1500.5, 800.5) |
| Right and middle clicks | Separate press and release for buttons 273 and 274 |
| Wheel up and down | Discrete −1 and +1, continuous values −15 and +15 |
| Drag and release outside the video | Release at the bottom-right pixel |
| Lose keyboard focus during a drag | Release at the last position, (1200.5, 400.5) |

The amber ring shows the held button. The green ring shows the pointer
after the simulated focus loss. Both pictures came back over physical HDMI.

| Frame 237 during the drag | Frame 298 after release |
| --- | --- |
| ![Amber ring near the lower right](drag-1500-800.png) | ![Green ring above and right of center](released-1200-400.png) |

## What was tested

Boot 181 used the same kernel and persistent desktop as the
[earlier viewer tests](../display-session/README.md). The optional seat
controller and calibration program were built on Ubuntu on the Jetson
and delivered to RAM. Source revisions were `22455c67` and `141f64e3`.
The test version of the station also copied the calibration program and
returned its log and SHA-256 digest after the desktop closed.

The Mac test window stayed offscreen. The harness simulated focus and
sent AppKit mouse events to the preview for hover, left and right click,
drag and release. It exercised the middle button and wheel through the
preview's pointer callback. It simulated loss of focus through the window
delegate. This tests the viewer, serial transport, compositor and guest
application. Physical mouse hardware, trackpad gesture delivery and a
USB input driver on the Jetson remain outside this test.

The controller sent 21 position reports. Sway delivered 16 distinct
motions, five pairs of button events and both wheel ticks. Escape
closed the canvas with all 24 submitted buffers released. The session
reached Live in 104.149 seconds. The receiver checked 361 complete
frames, 34 distinct, over 61.692 seconds. Stop took 39.366 seconds to
return to Ubuntu. Both programs exited successfully, the tty was
restored and the filesystem and extent checks passed.

## Replay

Run `python3 -B check.py` here to compare [Mac actions](actions.txt)
with [the exact guest output](wayland.txt). The test accounts for
clamping and repeated coordinates and checks the fixed-point values,
button ordering and scroll events. The original guest log has SHA-256
`ff32d293713e676777eedb09ac648978cb988c004f2c521d519ae046c2be2287`.

With Python 3.14 and the extracted private boot record, run
`python3 -B check.py /path/to/extracted-record` for the complete
stream, both original Y4M frames, UI event sequence and serial receipts.
The private archive has SHA-256
`fa9ef0c61475f270fccea88d8465f30563d96fa2dce7f145c54b79d5874089ac`.
