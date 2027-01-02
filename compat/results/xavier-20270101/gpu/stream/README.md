# A reusable GPU queue on Jetson AGX Xavier

Keruba kept the GV11B copy engine open across frames on January 2, 2027.
On this boot the engine completed **1,011 copies** in eight sessions.
The two long sessions each passed the end of the 128-entry ring twice.
On every close the driver checked the last semaphore, the copied control
words, both guard regions and the return to the original power state.

[Boot 90](board-90.txt) used `07a2c1e`. [Boot 91](board-91.txt) used
`6964daa`. Both used the same physical eight-core board with Alpine on
the guarded eMMC extent, the same boot display and the same static
[libdrm client](../../../../../compat/xavier/kms-demo.c) for `--fast`.
Its SHA-256 was `9a163e9c2f207d9601d679917a5587a0671188ac53c3dd55a4f7bb4a7c2c1311`.
The new `--reuse` option used a separate build
(`e5ac9b35c0b247b234be62f53237cdbb5ce9f57843c5721cc5819d22a16047e5`).

| Work per open | First pass, events/s | Second pass, events/s |
| --- | ---: | ---: |
| [Repaint 120 frames, power-cycle per copy](fast-90.txt) | 9.16 | 10.62 |
| [Repaint 120 frames, keep the queue](fast-91.txt) | 32.24 | 39.64 |
| [Alternate two prepainted frames 260 times](reuse-91.txt) | 49.79 | 50.10 |

Each number uses the intervals between the first and last flip
callbacks of one open. Repainting also exercises the CPU. These are
individual observations. CPU frequency and other work varied. Boot 91
also changed how shared pages reach the GPU. Both changes contribute
to the difference. Sampled submit times went from about 32 ms to
2.6 ms, including the wait for the GPU. On boot 91 the staging time
includes the separately reported shared-memory snapshot.

The first copy on each boot matched all 8,294,400 bytes on readback.
All seven pictures captured on boot 91 through `/dev/video0` matched
[the original HDMI frames](../kms/README.md) byte for byte. The lifetime
test passed. Stock Debian `modetest -v` reported 20.77, 24.42 and
20.63 Hz. A concurrent capture took 2.71 seconds, so capture latency
under load still needs work.

The inherited 2200 × 1125 raster has a 1920 × 1080 picture. BPMP
reported a 148,350,937 Hz pixel clock. Four measured hardware VSYNC
intervals were each 16,683,424 ns, about 59.94 Hz. These builds still
advertised the nominal 60 Hz mode. The events above record completion
of a copy into the live framebuffer. They do not count distinct pictures
seen by the monitor. Tearing remains possible.

Both boots parked seven secondary CPUs, shut down and passed the
subsequent offline filesystem and guard checks. On the first return
from boot 90, the Ubuntu 4.9.253-tegra-virt kernel reported a SquashFS
error followed by a watchdog panic. The primary Ubuntu entry succeeded
on retry and on the first return from boot 91. The cause is unresolved.

Run `python3 -B check.py` here to validate the three event logs, the
recorded ring positions, sampled fences, periods and seven HDMI digests.
Use the [build instructions](../kms/README.md#run-the-applications) for
the clients. The board logs here are selections of the original serial
streams. The full private archives include firmware-bearing executables.

| Private archive | SHA-256 |
| --- | --- |
| First head clock reading | `ca445c5b636c84fb07e1669a3bf8ff462770b6d0a1e254dc5aee9814a67946a8` |
| First queue wraps | `2c23b19253fa4d5b8cf2590de12f0c985869fc31b606ec62370c0c7894e4cb2f` |
