# Xavier Tegra queue, copy and event probes

The [R32 userspace probes](../../../../xavier/cuda/user-submit/README.md) ran on a physical Jetson AGX Xavier. Each receipt below matched its Jetson Linux R32.6.1 baseline byte for byte on two Keruba runs. The receipts contain the application output and exit status.

- **Boot 132, kernel `8cfbdab3`.** The [five-channel receipt](board-132.txt) covers one address space and two TSGs on the GR runlist. The probe checked 12 guarded HOST releases, distinct queue cursors and unchanged sibling state after closing and reopening one channel. The tested probe source is in `fb067f7e`.
- **Boot 133, kernel `18b25efc`.** The [copy and event receipt](board-133.txt) covers two 128-byte copies on CE2 runlist 1, followed by a separate run interleaving the same copies with GR releases in a shared address space. Both modes checked the rewritten destination, CE and HOST completion words, GP_GET and guards. The C397 awaken experiment observed ID 5 with ID 2 clear. The idle subscription test checked all six event IDs, duplicate subscription handling, and subscription lifetime. The tested probe source is in `2215c324`.

CUDA 10.2 device discovery passed on both boots. On 132, `NVGPU_GPU_IOCTL_OPEN_CHANNEL` returned `EOPNOTSUPP` for runlist 1. On 133, the CE2 channel opened and its GPFIFO and C3B5 object context were allocated. On the earlier GR channel, `NVGPU_IOCTL_CHANNEL_SUBMIT_GPFIFO` returned `EOPNOTSUPP` for one entry with flags `0x34`, then for zero entries with flags `0x36`. Both CUDA attempts ended with `CUDA_ERROR_UNKNOWN` from `cuCtxCreate_v2` before vector addition.

Run the public checker from this directory. The optional checks compare the Git trees, probe source and local recorded logs and binaries. `BASELINE_ROOT` contains `native132`, `native133` and `cuda`.

```sh
python3 check.py
python3 check.py --git REPO --raw BOOT132 BOOT133 BASELINE_ROOT
```
