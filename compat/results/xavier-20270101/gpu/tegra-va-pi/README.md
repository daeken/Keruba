# Xavier virtual reservations and PI mutexes

Boot 126 ran Keruba kernel `0aa77d93` and Boot 127 ran kernel `2e7caf3d` on the same Jetson AGX Xavier. The [virtual reservation probe](../../../../xavier/cuda/va-reserve/README.md) (`344c54f1`) produced byte-identical output on both Keruba boots and Jetson Linux. It checked three untouched private `PROT_NONE` ranges, including a roughly 31 GiB reservation at its available address hint. It verified that a partial unmap left a hole followed by the reserved suffix, then verified that all three original intervals were empty after cleanup. This exercises virtual reservations and `/proc/self/maps` coverage.

The [PI mutex probe](../../../../xavier/cuda/pi-mutex/README.md) (`74a4e177`) used Jetson Ubuntu glibc 2.33. On Boot 126, mutex attribute setup succeeded in all three modes, but `pthread_mutex_init` returned 95 (`ENOTSUP`) before any locking test could run. The native Jetson Ubuntu baseline passed recursive lock/unlock, contended handoff after release, and timeout while the owner held the lock. In the two contended cases, `pthread_mutex_trylock` returned `EBUSY` as expected.

With the PI futex implementation in Boot 127, all three modes passed. Its full PI receipt matched the Jetson Ubuntu baseline byte for byte. The probe checks mutex behavior, including handoff and deadline expiry. It does not measure scheduling priority changes.

The [Boot 126 receipts](board-126.txt) and [Boot 127 receipts](board-127.txt) include the fingerprints and results. Run `python3 check.py` to verify the public record or `python3 check.py --git --raw BOOT126 BOOT127 BASELINE_ROOT` to compare the local revisions and captured logs. The latter also checks the log fingerprints recorded in Boot 126’s serial capture.

```sh
cmp BASELINE_ROOT/native126/va126.txt BOOT126/va-126.log
cmp BASELINE_ROOT/native126/va126.txt BOOT127/va-127.log
cmp BASELINE_ROOT/native126/pi126.txt BOOT127/pi-127.log
```
