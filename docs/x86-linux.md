# Linux userspace on x86-64

Keruba runs native x86-64 Linux programs in ring 3. The [launch
commands](running.md#run-busybox-on-x86-64) and [reproducible inputs](../compat/x86_64/README.md)
cover BusyBox, Dropbear, writable ext4, Alpine and Ubuntu. This is the same Linux
personality that runs on AArch64. The older [one-line serial
probe](x86-boot-contract.md) has its own build and acceptance criteria.

The [ELF loader](../kernel/linux/src/elf.rs) supports native static
and dynamic executables. A position-independent main program and its
ELF interpreter receive separate address windows. On one and four
virtual CPUs, Alpine 3.25.1 reached a serial shell through OpenRC.
On four CPUs, `apk` installed ed, jq, oniguruma and tree offline. The
new `jq` evaluated `[2,3,5] | add` to `10` on both Linux and Keruba.

[Ubuntu Server 26.04.1 LTS](../compat/x86_64/ubuntu/README.md)
boots the complete amd64 cloud root. Ubuntu's own systemd reaches
the local console target. On both CPU counts, Linux and Keruba could
each start from the other's shutdown disk, read the previous journal
and launch a Python oneshot through systemd.

## Measured machine

The native runs used QEMU 9.2.1 with KVM on an AMD Ryzen 7 3700X.
The host ran Linux. Keruba ran as a guest. The development Mac also
ran a four-CPU smoke suite using QEMU 11.1.4 and TCG.

| Component | Assumption |
| --- | --- |
| Machine | `pc-q35-9.2`, 512 MiB, SeaBIOS, one to four vCPUs numbered from zero |
| CPUs | `host,-x2apic` on KVM or `qemu64` on TCG, xAPIC IDs equal to CPU numbers |
| Time | Synchronized TSCs, PIT channel 2 for calibration, local APIC one-shot timer, UTC CMOS clock |
| Console | COM1 at 0x3f8, 115200 8N1, `/dev/ttyS0` (4, 64) |
| Network | Optional modern VirtIO PCI net and RNG, restricted QEMU user networking, ephemeral SSH port on 127.0.0.1 |
| Storage | Optional modern VirtIO PCI block, one unpartitioned raw image exposed as `/dev/vda` |

The [machine builder](../scripts/linux_x86.py) supplies the QEMU arguments.
QEMU with KVM still provides the board, firmware, timers and virtual
devices. These tests do not establish bare-metal boot, arbitrary PCI
topology, other firmware or passthrough support.

## Entry and address spaces

The [kernel linker script](../kernel/linux/linker-x86_64.ld) produces an
ELF64 with a Xen PVH entry note. The 32-bit bootstrap starts at 1 MiB.
It builds temporary mappings and enables long mode, NX and write
protection. The main image starts at physical 2 MiB with a 1 GiB virtual
offset. The [start-info reader](../kernel/linux/src/pvh.rs) reads
little-endian firmware fields bytewise. It checks the entire memory
interval used by the selected profile before installing the final page
tables. A page-aligned initrd of at most 16 MiB can start at 128 MiB in
the default profile and 240 MiB on a large root. Server requires a disk
root with `init=/sbin/init` and leaves the top 2 MiB to firmware.

The [final page tables](../kernel/linux/src/x86/platform.rs) separate
read-only executable code, read-only data and writable non-executable
data. The dispatcher and every worker have guarded stacks. The low
1 GiB is reserved for the active process. The supervisor map omits
private banks. The kernel uses one temporary page at 0x60000000 for
access. The PCI window at 3–4 GiB is supervisor-only and uncached.

| Profile | Private physical ranges in MiB | Private pages | Shared file cache |
| --- | --- | --- | --- |
| Default | 64–128 | 16,384 | None |
| Large root | 64–128 and 160–224 | 32,768 | 16 MiB |
| Server | 64–128, 160–224 and 348–476 | 65,536 | 46 MiB |

Server also has 4,095 immutable text pages. The final 2 MiB window
uses the physical space at 128 MiB that an Arm boot reserves for the
device tree. The [bank proofs](../verification/x86-banks/README.md)
check the private descriptors and text encodings.

CR3 loads invalidate local translations with PCID and global mappings
disabled. A worker switches back to its idle root before publishing a
returned context. CPU 0 must obtain that return before editing the
address space or recycling frames. The [shared mapping
code](../kernel/linux/src/platform_common.rs) handles table lifetime and
the [x86 leaf codec](../verification/x86-leaf/README.md) handles exact
user permission words.

## Syscalls, signals and scheduling

Each CPU installs its own GDT, TSS, IDT, kernel stacks and syscall
registers. [SYSCALL and interrupt entry](../kernel/linux/src/x86/entry.S)
save a native context. IRETQ restores it. The context includes FS and
GS bases and the legacy x87 and SSE state saved by FXSAVE64. This
profile makes no AVX or XSAVE promise.

The [ABI adapter](../kernel/linux/src/x86_abi.rs) translates native syscall
numbers and arguments, including legacy pathname calls, open flags,
clone register order and `arch_prctl`. Pending operations keep their
native request. The [signal frame](../kernel/linux/src/signal/x86.rs)
uses the x86-64 stack layout and red zone. The signal probes exercise
handler masks, alternate stacks, `SS_AUTODISARM`, general registers,
floating-point state and return to the saved instruction.

CPU 0 reads the boot CPU count from QEMU fw_cfg and starts the other
processors via INIT and SIPI using the page at 0x8000. It owns all
kernel services. Workers independently execute processes using the
[shared scheduler and mailbox](smp.md#ownership-and-ordering). After a
short poll, an idle worker announces that it may sleep, rechecks its
mailbox with interrupts masked, then uses STI and HLT. A dispatch or
stop request consumes the announcement and sends vector 33 if needed.
An IPI that arrives after user entry is acknowledged without counting
a timer tick. Vector 32 ends a user quantum. When a worker borrows a
shared root, CPU 0 stops its own one-shot timer before waiting. A pending
interrupt could otherwise consume each turn of a [busy sibling](../compat/thread-affinity/README.md#a-timer-can-consume-a-turn).
Local entry and idle each arm a fresh timer on SMP. Shutdown collects outstanding
contexts, parks each worker, drains COM1 and requests ACPI poweroff.

## Shared services and limits

The [PCI transport](../kernel/linux/src/virtio/pci.rs) uses configuration
mechanism 1 on the q35 root bus. It reads the firmware-assigned BARs and
modern VirtIO capability windows. CPU 0 polls the same split queues and
runs the same network, VFS and [storage services](linux-storage.md) as
the ARM image. The guest owns its DMA buffers. The platform assumes
coherent memory, trusted devices, correct DMA completion and no IOMMU.
Use private disk images and one writer at a time.

The [compatibility matrix](../compat/linux-matrix.json) limits claims
to observed Linux behavior. Shared-memory threads,
general Linux networking, arbitrary ext4 images, i386 and x32 remain
outside this profile. The [proof inventory](verification.md) distinguishes
source-linked software proofs from tests. The PVH bootstrap, assembly,
CPU and device behavior, page walks, TLB invalidation, interrupt delivery,
cache coherence and complete Linux personality remain outside those proofs.
