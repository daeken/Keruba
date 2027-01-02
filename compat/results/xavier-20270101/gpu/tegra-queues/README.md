# First Tegra GPU command submission on Xavier

On January 2, 2027, physical Jetson AGX Xavier Boot 119 at Keruba kernel `497149f1` submitted a Volta HOST semaphore release through the Tegra `SUBMIT_GPFIFO` interface. The two setup probes from `f812ce2c` and the submission probe from `8ff8d4a9` passed on Jetson Linux R32.6.1 and Keruba. The corresponding Linux and Keruba probe outputs match byte for byte. [Selected results and fingerprints](board-119.txt)

| Probe | Observed result on both systems |
| --- | --- |
| Default | Bound VEID 0 to a TSG and kernel-managed address space on the primary graphics runlist, set up a 64-entry kernel-owned GPFIFO, then unbound. |
| `--notifier` | Cleared the 16-byte error notifier record at offset 128 in a 4 KiB NvMap buffer. The surrounding bytes stayed unchanged. |
| `--submit` | Allocated Volta context class `0xc3c0` and submitted one entry for the six-word HOST release. The returned `sync_file` became readable, the shared report word read back as `0x93d4087b`, and all 1,023 other words in the 4 KiB report page retained their guard pattern. |

The probe invalidates the report page's CPU cache before checking the word and guards. Keruba executes the batch synchronously and returns a completed `sync_file` on success. This verifies a HOST command and its memory write. Shader dispatch and CUDA execution require separate tests.

On Keruba, three further submissions passed with the same release word, poll and guard checks. The subsequent NVK Vulkan triangle passed with 864 triangle pixels, 3,232 clear pixels, zero mismatches and 1,152 unchanged guard bytes. The discovery, NvMap and cross-process PRIME control probes also passed.

The CUDA info and vector invocations timed out after 16 seconds in `cuInit` and exited 143. The last traced Tegra ioctl in each attempt was a successful `GET_ENGINE_INFO`. A third info invocation was observed sleeping after the same ioctl and was terminated. No device enumeration or vector result was recorded. [Boot 118 comparison](../tegra-control/README.md)

## Reproduce and verify

Build the [open channel probe](../../../../xavier/cuda/channel/README.md) from the indicated revisions against the public Jetson Linux headers. The first two invocations use the setup revision and the last uses the submission revision. Run all three on both systems.

```sh
./channel-smoke119
./channel-smoke119 --notifier
./channel-submit119 --submit
```

The checker accepts the Boot 119 archive directory and the Linux baseline root containing `native119/channel119.txt` and `native119/submit119.txt`. It verifies the bounded serial, both sets of probe results, the later NVK run, and the local kernel and probe revisions.

```sh
python3 check.py
python3 check.py --git --raw /path/to/boot-119 /path/to/linux-probe-logs
```
