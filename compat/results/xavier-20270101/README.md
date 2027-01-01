# The first bytes from a physical Jetson

On 1 January 2027 at 20:02:04 UTC we chose the Keruba entry for
the first time on an NVIDIA Jetson AGX Xavier development kit.
CBoot loaded our [8,192-byte image](https://github.com/daeken/Keruba/tree/077d4d937015c13e27d1ac4d0ced118f47742c21/kernel/xavier)
from eMMC. This is what the boot CPU sent through the serial mailbox.

```text
Keruba / AArch64
Jetson AGX Xavier / Tegra194 / TCU
EL2  MIDR 0x000000004e0f0040  MPIDR 0x0000000080000000
Image 0x0000000080080000  FDT bytes 0x00000000000475f1
Counter Hz 0x0000000001dcd650
Keruba serial OK
PSCI SYSTEM_RESET
```

That last line was a request to restart the board. The firmware
accepted it. CBoot came back, offered both entries again, and the
original Linux kernel booted from option 1. Its digest was unchanged.
We confirmed that Linux mounted both the eMMC root and the NVMe home
partition after the reset.

This was the small, standalone [serial probe](../../../kernel/xavier/README.md).
The kernel that runs Linux applications has a different entry point,
memory layout and device requirements. This run does not test those
paths, the other seven cores, video, networking or filesystem drivers.

Sixteen minutes later the [full kernel reached a BusyBox shell](kernel/README.md)
on its first attempt. That boot has its own recording and checker mode.

We also saved the [first four-CPU runs](smp/README.md) and
[Alpine on the same board](alpine/README.md). The
[capacity run](memory/README.md) reached 30 GiB in one process
and one million live files in one directory.

## How to check the capture

The [boot excerpt](first-attempt.txt) includes the menu, load path,
entry address, all of the probe output and the return to CBoot.
The [236 original bytes](first-serial.bin) include an initial CRLF
and all seven line endings. In the full 81,964-byte recording
they occupy offsets 43,951 through 44,186 inclusive. Both host copies
matched. The full recording stays private because it contains board
identifiers. The excerpt uses LF and trims trailing spaces. Its gaps
are marked. The [record](record.json) gives the source commit,
SHA-256 values and half-open byte ranges in the original.

From a current checkout run

```sh
python3 -B compat/results/xavier-20270101/check.py
```

To check a reproduction, build at `077d4d9` using
`python3 -B scripts/xavier.py --smoke` in a separate checkout.
Pass that checkout’s `target/xavier/Image` to the checker with
`--image`. With the private recording, add `--raw first-attempt.rx`
to compare every published byte range.
