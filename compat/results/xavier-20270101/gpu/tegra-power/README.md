# Xavier deterministic queues on Boot 125

On the Jetson AGX Xavier, both deterministic user-queue probes on Keruba kernel `82db82d8` produced byte-identical output to Jetson Linux R32.6.1. The original probe (`787103d3`) submitted one GPU HOST semaphore release. The power-policy probe (`87047274`) successfully allowed and then disallowed railgating for one channel before making the same submission. Both observed the expected semaphore value, a consumed queue entry, and unchanged guard words.

Keruba tracks deterministic queue power holds and honors the allow/disallow requests. The probe checks the policy calls and the subsequent submission. Physical rail state was unmeasured.

A separate Mesa 25.0.7 NVK compute run checked all 257 vector-add results and two guard words. The [address-space probe](../tegra-as/README.md) again passed automatic and fixed sparse reservation, remap, free with live mappings, and reuse. In both stock CUDA attempts the `mmap` call for the control notification page succeeded. Each process then reached a futex wait with one active thread. Both commands timed out with exit 143 before `cuInit` returned.

[Receipts](board-125.txt) contain the two complete queue outputs and selected supporting results. Run `python3 check.py` to check the public record, or `python3 check.py --git --raw BOOT125 BASELINE_ROOT` to verify the local sources and private capture. For just the byte comparisons, substitute your capture and baseline directories below.

```sh
cmp BASELINE_ROOT/native125/power125.txt BOOT125/power-125.log
cmp BASELINE_ROOT/native122/user122b.txt BOOT125/user-125.log
```
