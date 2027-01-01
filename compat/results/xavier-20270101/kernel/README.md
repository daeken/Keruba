# A BusyBox shell on the first kernel boot

**1 January 2027, 20:18:39 UTC.** We selected “Keruba BusyBox”
on the Jetson AGX Xavier for the very first time. CBoot loaded
[Keruba at 07b5e16](https://github.com/daeken/Keruba/tree/07b5e16b7530459f96db6e9467eb970ae1f6984f/kernel/linux)
from eMMC. This was the same board that ran the
[serial probe](../README.md) 16 minutes earlier.

The first attempt reached this prompt. The following lines come
from the serial port, before we sent a single character to the shell.

```text
Keruba / Jetson AGX Xavier / Tegra194
Keruba EL2 -> EL1  MIDR 0x4e0f0040  counter 31250000 Hz
Keruba MMU on / 512 MiB / 1 CPU
Keruba GICv2 / physical timer PPI 30 acknowledged
Keruba arm64 / FDT 0x91000000
Keruba initrd 0x93000000..0x93143400, 16384 frames
Keruba MMU A=0 B=1 reissued=0 stale=denied zero=4096
Keruba EL0 /init entry=0x4044c4 sp=0x3feffea0

Keruba / BusyBox on AArch64
Linux keruba 6.12.121-keruba Keruba Linux personality aarch64 GNU/Linux
uid=0(root) gid=0(root)
Type exit to return to the boot menu.
keruba$
```

## What worked

The kernel left EL2, enabled translation at EL1 and acknowledged
the physical timer through the GICv2 interface. It loaded the
unmodified BusyBox 1.37.0 from a newc archive at EL0. Its login
profile ran `uname -a` and `id`. We then typed `uname -a` ourselves.
That is why the [recording](first-attempt.txt) shows the same
version twice. Linux is the name that the Keruba kernel reports
to applications for compatibility.

We listed processes and files, wrote to `/tmp`, piped text through
`tr`, slept for one second and ran a 4,096-iteration shell loop.
The shell reported one CPU. On exit Keruba printed its frame reuse
and zeroing check, reported 79 timer preemptions and asked PSCI to
reset the board. CBoot showed the menu again. We chose the original
Ubuntu kernel and verified both of its filesystems mounted. The
installed Linux kernel and initrd retained their original hashes.

The bootloader read the files from eMMC. Keruba itself used a
RAM filesystem and a 512 MiB RAM window on one CPU. This run says
nothing about physical SMP, persistent storage, networking, video
capture, graphics or running a distribution on the board.

## Preserve and check the evidence

The [printable record](../../../../output/pdf/keruba-xavier-first-boot-2027-01-01.pdf)
includes the exact serial probe, first prompt and interactive session as
three plain-text attachments.

* The [1,359 serial bytes](first-serial.bin) contain the complete
  Keruba session including CRLFs and command echoes. The initial
  prompt ends after the first 542 bytes, including its trailing space.
* The [readable excerpt](first-attempt.txt) includes the firmware
  menu, load addresses and return to CBoot. It uses LF and trims
  trailing spaces. Omitted firmware output is marked.
* The [record](record.json) pins the source, image, ELF, initrd,
  first prompt, session and 83,685-byte raw capture. The hardware
  identifiers in the raw capture stay private. We matched the
  recording on the serial host against the copy streamed to another
  Mac. All byte ranges are half-open. The 223 input bytes are
  reconstructed from the menu selection and the ten echoed commands.
  The record makes no claim about the exact timing of those keystrokes.

Run the offline check from a current checkout.

```sh
python3 -B compat/results/xavier-20270101/check.py --kernel
```

To match a rebuild, use the [board instructions](../../../../kernel/xavier/README.md#linux-userspace-kernel)
in a separate checkout of `07b5e16`. Then run the current checker
with `--kernel --image PATH/Image --elf PATH/keruba-linux.elf --initrd
PATH/initrd.cpio`. Add `--raw PATH/first-kernel.rx` to check the
published ranges against the private recording. We rebuilt all three
files from the archived source with Rust 1.100.1 and the archived
BusyBox, and compared them byte for byte.
