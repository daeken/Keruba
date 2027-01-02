# Xavier graphics controllers

On January 2, 2027, Keruba booted the GPU management processor (PMU)
and both graphics controllers on a Jetson AGX Xavier. The front-end
controller (FECS) answered the watchdog command and returned the sizes
of three buffers. Keruba can now size the graphics context from live
hardware. This run ended before submitting a 3D draw.

| Run | What the board said | What Keruba did |
| --- | --- | --- |
| [95](board-95.txt) | The processor had halted after reset. | Stopped before loading firmware. |
| [96](board-96.txt) · [daab2be](https://github.com/daeken/Keruba/commit/daab2be) | The production loader replaced the mailbox sentinel with success. The PMU sent a 48-byte initialization message. | Stopped at the first queue layout check. |
| [97](board-97.txt) | The first two queues occupied 128 bytes each. The third slot was empty. | Kept the rejection and recorded the offsets. |
| [98](board-98.txt) · [234fc50](https://github.com/daeken/Keruba/commit/234fc50) | The message queue occupied slot five and ended at the firmware-managed area. | Received a successful region initialization reply. |
| [99](board-99.txt) | The PMU replied with command 3 and controller mask 12. | Stopped before starting the controllers. The check expected the single-controller reply. |
| [100](board-100.txt) · [10c5eec](https://github.com/daeken/Keruba/commit/10c5eec) | The PMU confirmed both controllers and FECS signalled ready. | Read the sizes below, released the domain and booted Alpine. |

| FECS reply | Hex | Bytes |
| --- | ---: | ---: |
| Golden context image | 0x37d00 | 228,608 |
| Depth culling (ZCULL) | 0x28200 | 164,352 |
| Performance monitoring | 0x1600 | 5,632 |

After the controller test, Debian's `modetest` displayed bars using
Keruba's existing copy engine path. The CPU checked 8,294,400 bytes of
scanout. The Elgato card captured the expected bars through HDMI,
then captured a byte-for-byte match to the original picture.

Run `python3 -B check.py --git` here with full git history or omit
`--git` for a source archive. The checker verifies the order of the
recorded events, including the stops. Each file contains selected UART
lines with normalized line endings, the git tree used for that boot and
the digest of the complete Keruba serial log. The checker works on these
excerpts. The raw logs and the private firmware-bearing images are
archived separately. The [board guide](../../../../../kernel/xavier/README.md#integrated-gpu)
describes the firmware input.
