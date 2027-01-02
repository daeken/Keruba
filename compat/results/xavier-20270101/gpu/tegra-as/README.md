# Tegra address-space modes on Xavier

On physical Jetson AGX Xavier, the [public address-space probe](../../../../xavier/cuda/as-modes/README.md) from `5451f3ae` passed on Jetson Linux R32.6.1 and Keruba Boot 124 at `c44d668d`. The complete probe outputs matched byte for byte. Both systems advertised userspace-managed address spaces and sparse allocation.

- **Ordinary mappings.** Both drivers remapped fixed addresses. The kernel-managed test reserved the address before mapping. The userspace-managed test mapped and unmapped the address before reserving it.
- **Sparse reservations.** The default run tested a four-page automatic reservation in a kernel-managed space and a four-page fixed reservation in a userspace-managed space. Both passed remapping, freeing the reservation with live mappings and reusing the addresses.
- **Independent modes.** The narrower `--managed` and `--sparse` invocations also exited 0 on both systems.

These are address-space ioctl checks. Separate Boot 124 probes verified the guarded 257-element NVK Vulkan compute dispatch and one GPU user-syncpoint release, which advanced the live counter from 0 to 1. The stock CUDA info and vector probes both timed out during initialization and exited 143. [Public receipts](board-124.txt)

## Reproduce and verify

Build the probe using the linked public header instructions. Run the default, `--managed` and `--sparse` modes on each system. The checker compares the original mode logs, verifies bounded functional receipts for the supporting probes and checks the local Git revisions.

```sh
python3 check.py
python3 check.py --git --raw BOOT124_ARCHIVE LINUX_BASELINE_ROOT
```
