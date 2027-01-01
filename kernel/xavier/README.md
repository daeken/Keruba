# First serial probe for Jetson AGX Xavier

This is a small freestanding Keruba image for the Tegra194 development
kit. It starts on CPU 0 at EL2, reads the firmware device tree, prints
a serial banner with the CPU and timer registers, waits a second and
requests a reset through PSCI. It does not start the Linux personality,
mount a filesystem, access PCIe or change the firmware.

## Build and test

With the repository toolchain and QEMU, from the repository root run

```sh
python3 -B scripts/xavier.py --smoke
```

The compiler uses the existing soft-float target. The build checks the
[arm64 Image header](https://docs.kernel.org/arch/arm64/booting.html)
and compares two links at the respective load addresses. The resulting
`target/xavier/Image` must be identical for both. The smoke test runs
that same file on QEMU virt at EL2, using a PL011 UART and the SMC
conduit. This checks the common path. QEMU does not emulate the
Xavier's mailbox or the resident system firmware.

## Hardware assumptions

The hardware path targets the P2888 module and P2822 development carrier
running L4T R32 CBoot. The entry assumes a single boot CPU, MMU off,
a 16-byte aligned private stack at the top of the image reservation and
a trusted, readable FDT in x0. The entry builds the stack itself. CBoot
must keep the image and FDT disjoint. No general RAM allocator is active.

The FDT must identify the Jetson Xavier and Tegra194, the enabled
combined UART and PSCI 1.0 through SMC. The [board check](board.rs)
uses the second register range in the combined UART node. The probe
checks the CPU part and image address before touching that register.

The [Tegra Combined UART](https://github.com/NVIDIA/python-jetson)
routes the boot CPU's messages through an SPE mailbox at `0x0c168000`.
The [driver interface](https://github.com/OE4T/linux-tegra-4.9/blob/oe4t-patches-l4t-r32.7.4/nvidia/drivers/tty/serial/tegra-combined-uart.c)
uses bit 31 for a pending message and bits 25–24 for the byte count.
This probe sends one byte at a time with bounded waits. The development
kit exposes the console through its [micro-USB FTDI interface](https://docs.nvidia.com/jetson/archives/r35.6.1/DeveloperGuide/AT/BoardAutomation.html).

An unexpected entry state or an unrecognized device tree parks the CPU.
Be ready to reset the board. Use a separate boot menu entry and retain
the working Linux option. Neither the build nor the smoke test writes
to the board.
