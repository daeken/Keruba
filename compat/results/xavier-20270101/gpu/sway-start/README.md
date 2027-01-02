# Starting and stopping Sway on the Xavier

On boot 156, the [session launcher](../../../../xavier/sway/README.md)
opened a terminal under Sway on HDMI. The second `uname -a` came from
our virtual keyboard. The first came from the terminal startup script.
The picture is a frame from the board's PCIe capture card.

![Alpine on Keruba under Sway at 1920 × 1080](sway-login-156.png)

## What ran

* The input-required check saw both virtual devices, the HDMI output,
  NVK GV11B, DMA-BUF and a terminal buffer release. It exited successfully.
* The next launch stayed up. A duplicate launch failed without disturbing
  it. A second terminal appeared in the Sway tree with its own PTY. We
  closed it and sent SIGTERM to the launcher. The launcher returned 143.
* After removing both devices, wlroots first rejected the empty seat and
  left stale sockets. We allowed an empty seat for serial operation and
  used a fresh runtime directory. With the updated script, strict input
  returned 69 and the default graphics check passed on the same empty seat.
* The final HDMI frame matched the original boot picture. wlroots still
  reported an unsupported `CLOSEFB` ioctl on shutdown.

The board ran `8d3bd547`. A separate test reproduced the
[previous stall's resource limit](../sway-duo/README.md). The 65th
synchronization object on one render file returned `ENOSPC`. No further
rendering test in this boot tried to exceed that limit.

## Record

The Debian Sway binaries, configuration and wrapper were installed first.
We supplied `start-desktop` separately for these tests. The new combined
archive includes the revised launcher. The amd64 reference test also ran
that version, using Sway's headless Pixman renderer.

| Boot 156 artifact | SHA-256 |
| --- | --- |
| Kernel image | `40e246ae126071f6c723e95b3bc1f0c4ae1396ffba8b2640496cec7a2bb620ae` |
| Initial launcher | `2762ee6c86cd7e6503e2216cd9494fe8ac320b99677d0599fa331ebf9f02a4fa` |
| Revised launcher | `16a3bbe126409e566e7161f8a0c811d779626559b8ffd536b96dd092f2b767a5` |
| HDMI frame with terminal, Y4M | `2dbf42f90246586ac69cb63f5c8dd5cb1242acabf6083a5fa65d78d3eccf406b` |
| Public PNG | `8a5e3bcc0a3824d73479871cc274fd58f55fd7a1ae979825ed9a86036a068973` |
| HDMI after shutdown, Y4M | `eff26bbde1ce9c26abf1721db8d5c1cc740e4316b111dd85065c333bc22f0e32` |
| Private boot archive | `b48a973c0fd82ac25968446e3850ac8fcc9d2d9ab186b9e2367c792fab81c322` |
