# Tegra control and NvMap on Xavier

Keruba Boot 118 at `bdea1b4` ran the public [Tegra discovery probe](../../../../xavier/cuda/discovery/README.md) and [address-space and NvMap probes](../../../../xavier/cuda/memory/README.md) on the physical Jetson AGX Xavier. The comparison uses the same probes on the board's Jetson Linux R32.6.1 baseline.

| Probe | Jetson Linux | Keruba Boot 118 |
| --- | --- | --- |
| GPU discovery | Reported GV11B, one GPC, four TPCs, eight virtual SMs, 40-bit virtual addresses and four engine records. | Matched the sampled topology, classes, ZCULL, engine and clock records. Reported capability flags `0x900002` versus Linux's `0x17fdd03df`, with smaller ioctl ranges. |
| Host and heap discovery | Host ABI version 2, 32 mutexes and 704 syncpoints. The heap query listed carveout bits 25 and 28. | Host ABI version 2 with mutex and syncpoint counts zero. The heap query listed the system heap bit 30. |
| Address-space reservation | Reserved and freed two 4 KiB pages at `0x1efc000000`. The optional read-only syncpoint mapping was reported. | Advertised the same VA region and reserved and freed two 4 KiB pages at `0x4000000`. The optional syncpoint query returned `EINVAL`. |
| NvMap allocation, aliases and VA mapping | Passed 64 KiB CPU alias and lifetime checks. The extended probe mapped and unmapped 16 GPU pages. | Passed the same allocation, alias, lifetime and map/unmap checks, using a different reserved VA within the advertised range. |

The separate [PRIME probe](../../../../xavier/prime/README.md) passed both cross-process DMA-BUF transfers and two completed sync-file round trips on Keruba with zero byte mismatches. These runs establish control requests, CPU-visible aliasing and address-space operations.

Both Keruba [CUDA probe](../../../../xavier/cuda/README.md) invocations exited 139 during `cuInit`, before device information or the vector operation ran. In both cases, the last traced Tegra ioctl was a successful `NVGPU_GPU_IOCTL_GET_CHARACTERISTICS`. CUDA enumeration and execution remain unverified on Keruba.

## Reproduce and verify

Build the discovery and memory probes using the linked public UAPI header instructions. Run the same binaries on both systems.

```sh
./nvgpu-discovery
./as-smoke
./nvmap-smoke
./nvmap-smoke --as-map
```

[The board record](board-118.txt) includes selected probe output, file fingerprints and the CUDA termination trace. From this directory, `--raw` verifies the originals and bounded serial. Pass the Linux baseline directory containing `cuda111/query.log` and `native118/memory118.txt` as the second argument. `--git` verifies the local kernel tree.

```sh
python3 check.py
python3 check.py --git --raw /path/to/boot-118 /path/to/linux-probe-logs
```
