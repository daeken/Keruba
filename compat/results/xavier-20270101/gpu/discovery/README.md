# First native GV11B identification and TOP discovery

On January 2, 2027 UTC, Keruba queried the integrated GPU on the
physical Jetson AGX Xavier in two read-only boot probes. Both probes
reported `BOOT0=0x15b000a1`, chipset `0x15b` and revision `0xa1`.
BPMP reported domain 27 powered during the read and returned to
the initial power and clock state after the probe.

| Run | Kernel | Source tree | Observed milestone |
| --- | --- | --- | --- |
| 82 | `8175bd1` | `e520122c9c408eddc316c26d7db97fab61a184d1` | [First GPU identification](first-gpu.txt) using the first read-only GPU register page |
| 83 | `93c22c3` | `69da5f7d8ab3dd3c3687ba4030fcda5bce56bd51` | [First hardware TOP enumeration](first-top.txt) using three read-only GPU register pages |

During run 82, the firmware frequency monitor reported clock 41 at
rate 0. Keruba then read 114,750,000 Hz on clock 41, 38,400,000 Hz
on clock 40 and 204,000,000 Hz on clock 42. Run 83 reported the same
rates and reached GPU identification without that warning. The
excerpt preserves both warning lines and removes their TCU tags.

Run 83 read `MC_ENABLE=0x40000000`, with one GPC, four TPCs per GPC,
one FBP and three copy engines. Its twelve nonzero TOP words resolve
to these four engine records.

| Engine | Engine ID | Runlist | Interrupt | Reset bit | Register offset | Fault ID |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| GR | 0 | 0 | 12 | 12 | `0x400000` | 64 |
| CE0 | 2 | 0 | 5 | 6 | `0x104000` | 15 |
| CE1 | 3 | 0 | 6 | 7 | `0x104000` | 16 |
| **CE2** | **1** | **1** | **7** | **21** | `0x104000` | **17** |

The evidence establishes the register response and CE2's distinct
runlist. Both builds stopped at GPU discovery before any command
submission.

The [record](record.json) pins the raw serial slice and RX SHA-256s,
the source trees and the source tarballs. From the repository root,
run `python3 -B compat/results/xavier-20270101/gpu/discovery/check.py`
to decode the public TOP words again. Supply `--first-archive` and
`--top-archive` with the corresponding unpacked private archives
to verify each serial slice and recreate its public excerpt.
