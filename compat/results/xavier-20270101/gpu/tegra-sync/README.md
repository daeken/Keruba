# Tegra channel syncpoints on Xavier

## Boot 123

The [user-syncpoint probe](../../../../xavier/cuda/user-sync/README.md) from `b21a2acb` ran on physical Jetson AGX Xavier under Jetson Linux R32.6.1 and Keruba Boot 123 at `d0512e61`. The allocation-only run and all GPU release runs passed.

Duplicating the channel descriptor and closing the original preserved the syncpoint ID, writable GPU address and software maximum. Each submission used a ten-word Volta HOST WFI semaphore release to increment the channel's syncpoint in hardware. The guest's `WAITEX` and `SYNCPT_READ` calls observed the resulting live counter. The software maximum returned by `GET_USER_SYNCPOINT` and `SYNCPT_READ_MAX` stayed at its opening value throughout that channel's lifetime.

| System | Allocation-only counter | Live counter on reopen → after one GPU release | Software maximum during each submission |
| --- | ---: | --- | --- |
| Jetson Linux R32.6.1, ID 22 | 0 | 131,072 → 131,073 | 131,072 |
| Keruba Boot 123, ID 1 | 0 | 0 → 1, then 1 → 2, 2 → 3, 3 → 4 and 4 → 5 | 0, 1, 2, 3 and 4, respectively |

The Linux probe observed a higher starting counter when it reopened after the allocation-only run. Keruba retired the channel's writable alias at teardown without adding a reset increment. Each fresh Keruba channel began at the preceding live value. The serial trace records five separate hardware push completions and teardowns, one for each increment. [Boot 123 receipts](board-123.txt)

A separate NVK Vulkan compute check passed all 257 elements and both guards. The CUDA info and vector probes entered a private futex wait during `cuInit`, with one thread reported by the diagnostic, and timed out with exit 143. A shorter info run with immediate dynamic binding (`LD_BIND_NOW=1`) showed the same sequence.

## Reproduce and verify

Build the linked probe from `b21a2acb` with the public R32 headers. Run the first two commands on both systems. On Keruba, repeat the submission in four fresh processes to check counter continuity across channel lifetimes.

```sh
./user-sync123
./user-sync123 --submit
for i in 1 2 3 4; do ./user-sync123 --submit; done
```

The checker validates the public receipts by default. For raw verification, pass the Boot 123 archive and the baseline root containing `native123/sync123.txt`. The Git check verifies the kernel tree and probe source.

```sh
python3 check.py
python3 check.py --git --raw /path/to/boot-123 /path/to/linux-probe-logs
```
