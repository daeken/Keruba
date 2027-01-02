# Controlled live display sessions on Xavier

Boot 178 exercised the first session controller at `ea6eb272`. The
Alpine shell was ready before the expected Ethernet lease appeared.
Preflight stopped before starting the viewer or serial keyboard, and
the controller shut down Keruba and returned to Ubuntu. Boot 179 at
`ccac000f` prepared the desktop, waited for the lease and completed
the live session. The sender averaged 2 × 2 samples in each I420 plane
to transmit 960 × 540 from the 1080p HDMI loopback over SSH.

| Boot | Received resolution | Complete frames | Distinct frames | Median receive gap | Longest receive gap | Kernel late HDMI frames |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| 179 | 960 × 540 | 911 | 496 | 147.044 ms | 3.259435 s | 9 |
| 180 | 1920 × 1080 | 603 | 311 | 153.550 ms | 2.125914 s | 4 |

Both recordings decode through the final Zstandard checksum. Each
delivered frame matches the receiver's original SHA-256 over the
Y4M marker and I420 pixels. The timing is measured at the receiver.
The capture format declares a nominal 8 Hz.

The [Boot 177 motion test](../live-display/README.md) supplied the four
luma regions. Boot 179 halves their coordinates and dimensions and
uses sample stride four. Its three application regions move in the
same 54 of 910 adjacent sample pairs with identical terminal samples.
Those pairs end at indices 291 through 352. The archived client-result
still matches frame 701, and the two-terminal still matches frame 858.

Boot 180 exercised the native AppKit application at `ff7a6535` in an
instrumented offscreen test build. The test clicked Boot, GPU Demo,
New Terminal, Fullscreen and Stop, and recorded the actual app window
and state changes. The app reported **Live** at 91.013 s and
**Stopped** at 248.520 s after the return to Ubuntu. The archived
`display-9.png` shows the app with all three clients running. The
full-resolution stream had 20 of 602 adjacent pairs with motion in all
three application regions and identical terminal samples. Those pairs
end at indices 182 through 203. The results and second-terminal stills
match frames 496 and 540. The console and viewer both exited zero.

All three boots used the same guarded NVMe root and kernel `e32acf1c`.
The lab kept Keruba at menu entry 8 and returned to Ubuntu at entry 1.
The Ubuntu checks matched all 31,746 mapped pages including both guards,
the four installed desktop payloads and the ext4 check.

[Selected receipt](receipt.txt)

```sh
p=compat/results/xavier-20270101/gpu/display-session
python3 "$p/check.py"
python3 "$p/check.py" --raw "$BOOT_178_ZIP" "$BOOT_179_ZIP" "$BOOT_180_ZIP"
```

Replay accepts individual capture directories or the corresponding
sealed ZIPs. It uses the checked-in display decoder and Python 3.14
or newer for its standard-library Zstandard support.

| Boot | Sealed ZIP SHA-256 |
| --- | --- |
| 178 | `fb8d310baef02d429ed13625eaa775dc1b9a3a9c330ae52a6d1963c442e3471d` |
| 179 | `49a5ad62da041eadfe787adacebdd25f74e159c59eec99ba96e02203564a6556` |
| 180 | `a32ca7552fa1733465d131f6ee6cba99ee229211c383d65bd76bf800a8b197d0` |
