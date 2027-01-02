# Xavier Tegra atomic, cache and watchdog probes

These [userspace submission probes](../../../../xavier/cuda/user-submit/README.md) ran on the same Jetson AGX Xavier under Jetson Linux R32.6.1 and Keruba. Each successful Keruba test printed exactly the same output as its Linux counterpart. For the cache and watchdog reruns we kept the original binaries.

| Boot | Kernel | Probe result | CUDA context creation |
| --- | --- | --- | --- |
| 128 | `494fbf74` | `--platform-atomic` (`ca77c749`) passed. HOST IADD added `0x29` to `0x12345670` and produced `0x12345699`. The separate HOST release completed and guards stayed intact. | `NVGPU_AS_IOCTL_MAP_BUFFER_EX` returned `EOPNOTSUPP` on a GPU-cacheable mapping. `cuCtxCreate_v2` returned `CUDA_ERROR_UNKNOWN`. |
| 129 | `da5c7ad7` | `--cached` (`1982dc99`) got `ENOTTY` from `NVGPU_GPU_IOCTL_FLUSH_L2` before submitting either push. | `NVMAP_IOC_CREATE` returned `EMFILE`. `cuCtxCreate_v2` returned `CUDA_ERROR_OUT_OF_MEMORY`. |
| 130 | `0103184e` | The cached rewrite passed. `--watchdog` (`edc53334`) got `EOPNOTSUPP` from `NVGPU_IOCTL_CHANNEL_WDT`. | `NVGPU_IOCTL_CHANNEL_WDT` returned `EOPNOTSUPP`. `cuCtxCreate_v2` returned `CUDA_ERROR_UNKNOWN`. |
| 131 | `83c83ff7` | The cached rewrite passed again. The watchdog probe configured the channel and completed its HOST release. | Two `NVGPU_IOCTL_CHANNEL_ALLOC_GPFIFO_EX` calls succeeded and the third returned `ENOSPC`. `NVGPU_IOCTL_CHANNEL_ALLOC_OBJ_CTX` then returned `EINVAL`, and `cuCtxCreate_v2` returned `CUDA_ERROR_UNKNOWN`. |

The cached test rewrote the payload at the same GPU command address. With explicit cache maintenance, GP_GET advanced from 1 to 2, and the report changed from `0x93d4087b` to `0x64b19ea3` with guards intact. The watchdog test checked disable, a 500 ms setting with dumps disabled, `EINVAL` for invalid status bits, and ordinary job completion. The tests measure neither concurrent atomic access nor watchdog expiry. CUDA stopped before vector addition on all four boots.

[Probe output](receipts.txt) include exit status. The checker verifies the published output. With the original captures it can also check the executables and the CUDA calls that failed on each boot. `BASELINE_ROOT` is the directory containing the `native128`, `native129`, `native130`, and `cuda` folders.

```sh
python3 check.py
python3 check.py --git REPO --raw BOOT128 BOOT129 BOOT130 BOOT131 BASELINE_ROOT
```
