# First GPU copy on Xavier

On January 2, 2027 UTC, the physical Jetson AGX Xavier completed
Keruba's first native GPU command on the first submission boot.
This followed the [GV11B identity and TOP reads](../discovery/README.md).

| Run | Kernel | Source tree | Hardware milestone |
| --- | --- | --- | --- |
| 84 | `d3663a1` | `be14e78a03147f9bab082c20f987e78463fedac7` | [First PFIFO and CE2 enable](first-fabric.txt). The PBDMA masks `[1, 1, 2]` routed CE2 on runlist 1 through PBDMA2. Readbacks showed 512 channels, two active LTCs, and PCE mask 1. |
| 85 | `fd343e9` | `51e9cb1d58331067c8fef086e9aae98795ff7165` | [First GPU command](first-copy.txt). CE2 executed a 64-byte virtual-address copy and wrote the semaphore. |

Run 85 bound a queue with two runlist entries and published one GPFIFO
entry. USERD GET and PUT changed from 0/0 to 1/1, PBDMA2 recorded the
fetch, and the hardware fence changed from zero to the expected token
`0x6b72dc13`. Keruba verified the original source, exact destination
bytes, and every guard word around the source, destination and fence.

The stop snapshot showed the instance unbound, the channel disabled,
the runlist empty, and the CE2 and PBDMA2 idle fields clear. BAR2
returned to its original value. In both runs MC_ENABLE moved from
`0x40000000` to `0x40000100` to `0x40200100` and back
to `0x40000000`. BPMP readback matched the initial power and clock
state. The result covers the copy queue and its completion and teardown.

The [record](record.json) pins the exact source trees, kernel, and raw
serial hashes. The public extracts retain the GPU readbacks and replace
transient DMA addresses with state labels. Run
`python3 -B compat/results/xavier-20270101/gpu/copy/check_copy.py`
from the repository root. The optional `--fabric-archive` and
`--copy-archive` arguments take the corresponding unpacked private
archives. Replay verifies the frozen serial suffixes, decodes TOP
again and checks the active pointers against the recorded DMA arena.

## First offscreen colors

The next build `d1b2c70` added two overlapping 32-bit fills before the
copy. These lines come from run 86. The original serial excerpt
`first-gpu.bin` has SHA-256
`5c08d8e48f3a4ab687db2a7fe019429b20bba7a6ddc793d93051b3d41fe36230`.
The checker above covers runs 84 and 85.

```text
Keruba GPU surface=32x32 fills=2 words=41
Keruba GPU GET=0 PUT=0 fence=0x00000000
Keruba GPU GET=1 PUT=1 fence=0x6b72259b
Keruba GPU CE2 checked_pixels=1024 colors_and_border=true
Keruba GPU CE2 copy=64 token=0x6b72259b data_and_guards=true
```
