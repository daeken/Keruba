# Xavier Tegra timeslices, mediated submits and compute setup

These [R32 userspace probes](../../../../xavier/cuda/user-submit/README.md) ran on the same Jetson AGX Xavier under Jetson Linux R32.6.1 and Keruba. Each passing Keruba case was repeated and matched the Linux application output byte for byte.

- **Boot 134, kernel `6f9de931`.** The [timeslice and initial submit record](board-134.txt) shows a default of 1024 µs and exact readback at 1000, 12345 and 50000 µs. Requests for 999 and 50001 µs returned `EINVAL` and preserved the last value. Compute WFI was accepted and the same queue completed three guarded HOST releases. The legacy probe completed both unfenced `0x34` submissions at main and subroutine level. The zero-entry `0x36` raw fence request returned `EOPNOTSUPP`.
- **Boot 135, kernel `988d7b9b`.** The [mediated submit and compute setup record](board-135.txt) covers the same legacy executable. The `0x36` fence request and `0x37` wait-and-submit request both passed. Host1x wait and read verified both thresholds, and the final GPU release also passed its guard checks. The C3C0 setup probe completed three `SET_SKEDCHECK` requests and two `SET_SHADER_CUT_COLLECTOR` requests, each followed by a checked HOST release.

The timeslice probe checks set/get behavior and queue progress. The compute setup probe checks completion across method handling. Actual scheduling duration and resulting internal register values are outside the measurements.

Run the public checker from this directory. The optional checks verify Git revisions, compare local application receipts, and check the staged static executable fingerprints. `BASELINE_ROOT` contains `native134`, `native135` and `cuda`.

```sh
python3 check.py
python3 check.py --git REPO --raw BOOT134 BOOT135 BASELINE_ROOT
```
