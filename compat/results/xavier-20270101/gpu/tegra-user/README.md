# Tegra host1x and userspace submission probes on Xavier

On the physical Jetson AGX Xavier, the read-only [host1x probe](../../../../xavier/cuda/host/README.md) from `fc03923f` passed on Jetson Linux R32.6.1 and on Keruba Boot 121 at `059664ac`. Both read syncpoint 1 at zero and reached that same threshold with zero-timeout `WAITEX` and `WAITMEX`. Linux and Keruba both reported clock ID 1 with timestamps from their respective boots. Arming the threshold delivered one ready poll descriptor with `POLLIN | POLLPRI` (`0x3`) on each system.

The probe issued no syncpoint increments. It exercised a threshold already reached when the notification was armed. Keruba's discovery probe reported host ABI version 2 and 704 syncpoints. [Boot 121 receipts](board-121.txt)

## Userspace GPU submission

The [userspace-submit probe](../../../../xavier/cuda/user-submit/README.md) from `787103d3` passed on stock Jetson Linux R32.6.1 and Keruba Boot 122 at `604c7ba4`. It set up a 64-entry userspace GPFIFO, advanced the shared USERD producer index and wrote the notification token for one Volta HOST semaphore release. The two systems both read back `0x93d4087b`, saw the consumer index reach 1 and checked that every other report word stayed unchanged. Linux reported deterministic mode and Keruba reported ordinary mode. [Linux receipt](baseline-122.txt)

On Keruba the kernel mediates the notification, stages checked descriptors for GPU execution and writes `GP_GET` after completion. The probe passed once and then eight more times with fresh setup and teardown. The kernel trace records nine successful submissions of one entry each. [Boot 122 receipts](board-122.txt)

Both Boot 122 CUDA invocations successfully queried voltage/frequency points, mapped the GPU control notification page, then entered a private futex wait during `cuInit`. The timeout terminated both with exit 143 before device enumeration or vector execution.

## Reproduce and verify

Build the two probes from the linked instructions using the published R32 headers. Run `./host-sync121` and `./user-submit122b` on both systems. The checker takes the Boot 121 archive and the baseline root containing `native121/host121.txt` and `native122/user122b.txt`. Pass the Boot 122 archive with `--raw122`.

```sh
python3 check.py
python3 check.py --git --raw /path/to/boot-121 /path/to/linux-probe-logs \
    --raw122 /path/to/boot-122
```
