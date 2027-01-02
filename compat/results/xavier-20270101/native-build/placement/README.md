# Time spent placing new memory mappings

The [first physical build](../README.md) spent most of its time in
the kernel. To measure the cost of placing mappings beside a large
region, we ran the same [standalone test](../../../../xavier/mmap-placement.c)
as PID 1 in six fresh QEMU 11.1.4 guests. Each used TCG, four Cortex-A72
CPUs and 2 GiB of RAM. The serial files are numbered in execution order.
We alternated which image ran first in each pair.

Median time in milliseconds for 256 one-page allocations and their
initial byte checks, from `allocate_ns` in the [six logs](SHA256SUMS).

| Mapping already present | Original search | Reuse the occupied prefix |
| --- | ---: | ---: |
| No extra mapping | 23.261 | 6.966 |
| 64 MiB reserved with no access | 809.042 | 7.848 |
| 64 MiB read/write | 2,258.746 | 13.824 |

The test touches each new page. It times the large mapping and the
subsequent reuse and cleanup separately. Every boot also checked data
retention and reuse at explicit, available addresses before exiting with
status zero. These timings cover this loop under emulation. They cannot
predict the duration of a compiler run on the Xavier.

The original Image (`pre`) came from `0ee557a`. The updated Image
(`post`) came from `08b8c47`. The proof changes in `b727ba4` produced
the same updated Image. All hashes below use SHA-256.

| Input | Digest |
| --- | --- |
| Original Image | `d97be3a0cfb7c6d74ea37845aeb0b91b5b004c4bb4bda788c705ca2e988dba04` |
| Updated Image | `2be5426f782557c49b7e7d8295cb0411fbbafcc3a62710ef1d4b74818b247511` |
| AArch64 test program | `01fffb8abb4dc8f8d963ea8064fda06bde9ef0231e3b767416e15d34545a9904` |
| Initramfs | `817f3e1d7677d913c201868ff1543666e00bd12a1c3c1c16e61af933dc9bdecf` |

Use the [standalone test instructions](../../../../../kernel/xavier/README.md#timing-the-allocator-and-scheduler)
with each Image. To check the saved logs, run `sha256sum -c SHA256SUMS`
in this directory.
