/*
 * Keruba x86-64 boot entry - single core, QEMU `pc-q35-10.0`, TCG.
 *
 * Handoff guaranteed by the pinned launch profile (docs/x86-boot-contract.md):
 *
 *   - QEMU's `-kernel` direct loader for a 64-bit ELF requires the PVH
 *     (x86/HVM direct boot) ELF note and refuses the image without it
 *     (`Error loading uncompressed kernel without PVH ELF Note`). The note
 *     below carries the 32-bit physical entry address.
 *   - The loader is QEMU's own (`load_elf` in `hw/i386/x86-common.c`): it
 *     loads the PT_LOAD segments at their physical addresses. The `pvh.bin`
 *     option ROM (built from `pvh.S` and `pvh_main.c`) then performs the
 *     handoff, entering `_start` at physical 0x0010_0000 in **32-bit
 *     protected mode with paging off** and `%ebx` = the PVH `start_info`
 *     physical address. The ROM also leaves the entry address in `%ecx`;
 *     that is an implementation detail, never read here and not ABI.
 *   - Long mode is NOT enabled: this file enables PAE, EFER.LME and CR0.PG, then
 *     far-jumps into the 64-bit entry.
 *   - Entry state guaranteed by the PVH ABI (`docs/misc/pvh.pandoc` in the Xen
 *     tree): `CR0.PE` set with every other writeable `CR0` bit clear (so paging
 *     is off), `CR4` all clear, `EFLAGS` with VM, IF and TF clear (other bits
 *     unspecified), `%ebx` = the `start_info` physical address. The cached
 *     `CS`/`DS`/`ES`/`SS` descriptors are 32-bit flat - base 0, limit
 *     0xFFFF_FFFF - while their *selector values* are unspecified, as is the
 *     `TR` selector (its descriptor is an active 32-bit TSS, base 0, limit
 *     0x67). All other registers and flag bits, and `.bss` contents, are
 *     unspecified.
 *   - Until the far jump below and the segment reloads that follow it,
 *     execution uses the cached `CS`, `rep stosb` uses `ES`, and `lgdt` reads
 *     through `DS`. The stub therefore relies on the ABI's flat cached segment
 *     state, never on a particular selector value. The page tables are
 *     preloaded in `.data` and their physical address is loaded into `CR3` as
 *     an immediate: the stub performs no page-table stores.
 *   - The pinned QEMU ROM (`pvh.S`) happens to load selectors 0x08/0x10 and to
 *     execute `CLI`; both are implementation details this image does not rely
 *     on (it issues its own `cli`).
 *   - QEMU keeps the loaded segments as ROM blobs that are re-applied at
 *     reset, and it models no cache attributes at all. Both are properties of
 *     the pinned emulator: trusted for this slice, neither relied on nor
 *     tested.
 *
 * Everything here is 32-bit until the far jump, because the PVH handoff enters
 * in 32-bit protected mode; the Rust code it eventually calls is 64-bit.
 * Nothing here uses floating point or SIMD.
 */

    /* This file is written in AT&T syntax (operand order, `%` registers, `$
     * immediates), which `boot.rs` selects with `options(att_syntax)`; the
     * toolchain's default for x86 inline assembly is Intel syntax. */
    .section .text.boot, "ax", @progbits
    .balign 16
    .code32
    .global _start
    .type _start, @function
_start:
    cli
    cld

    /* Record the loader's handoff *before* touching any control register, so
     * composition can check the documented entry state instead of assuming it:
     * CR0.PE = 1 (protected mode) and CR0.PG = 0 (paging off) is what the PVH
     * entry promises, and the start_info pointer is in %ebx. (Segment state is
     * the ABI's flat cached descriptors; the selector values are not read.)
     *   %esi <- CR0 at entry, %ebp <- start_info, across the mode switch. */
    movl    %cr0, %eax
    movl    %eax, %esi
    movl    %ebx, %ebp

    /* Zero .bss with 32-bit stores. The page tables live in .data, so they are
     * loaded from the file and this loop cannot erase them. */
    movl    $__bss_start, %edi
    movl    $__bss_end, %ecx
    subl    %edi, %ecx
    xorl    %eax, %eax
    rep     stosb

    /* Page tables: identity map of the first 2 MiB only, one 2 MiB large page
     * (PML4[0] -> PDPT[0] -> PD[0] with PS=1). That is exactly the window that
     * contains the image (0x0010_0000..0x0020_0000) and the boot stack; nothing
     * else is mapped. COM1 is port I/O in a separate address space and needs no
     * mapping at all. */
    movl    $boot_pml4, %eax
    movl    %eax, %cr3

    /* CR4.PAE is required before EFER.LME. */
    movl    %cr4, %eax
    orl     $0x00000020, %eax
    movl    %eax, %cr4

    /* EFER.LME = 1 (bit 8). */
    movl    $0xc0000080, %ecx
    rdmsr
    orl     $0x00000100, %eax
    wrmsr

    /* GDT with a flat 64-bit code segment at selector 0x08 and a flat data
     * segment at 0x10. Loaded before paging is enabled so the far jump below
     * has a valid target descriptor. */
    lgdt    boot_gdtr

    /* Now that PAE and LME are set, setting CR0.PG enters IA-32e mode. */
    movl    %cr0, %eax
    orl     $0x80000000, %eax
    movl    %eax, %cr0

    /* Far jump: selector 0x08 with L=1 puts the CPU in 64-bit mode. */
    ljmp    $0x08, $.Llong_mode

    .code64
.Llong_mode:
    /* Flat data segments. The loader's selectors are not reused. */
    movw    $0x10, %ax
    movw    %ax, %ds
    movw    %ax, %es
    movw    %ax, %ss
    movw    %ax, %fs
    movw    %ax, %gs

    /* Boot stack: 64 KiB, reserved by the linker script (NOLOAD) and inside
     * the mapped 2 MiB page. Setting SP last means no earlier instruction can
     * push to an undefined stack. */
    movl    $__stack_top, %esp

    /* extern "C" fn keruba_arch_entry(start_info: u32, entry_cr0: u32) -> !
     * System V: %edi = start_info, %esi = entry_cr0; 16-byte stack alignment is
     * preserved because __stack_top is 16-byte aligned and `call` pushes 8. */
    movl    %ebp, %edi
    call    keruba_arch_entry

    /* `keruba_arch_entry` diverges. Falling through is a bug, so fail-stop. */
.Lhalt:
    cli
    hlt
    jmp     .Lhalt

    .size _start, . - _start

/* PVH note: the only thing that makes a 64-bit ELF bootable with QEMU's
 * `-kernel`. Format is the ELF note format (namesz, descsz, type, name, desc),
 * with name "Xen" padded to 4 bytes and type XEN_ELFNOTE_PHYS32_ENTRY (18)
 * carrying the 32-bit physical entry address. QEMU scans PT_NOTE program
 * headers for it; the linker script keeps this section in its own PT_NOTE. */
    .section .note.pvh, "a", @note
    .balign 4
    .long 4                       /* namesz: "Xen\0" */
    .long 4                       /* descsz: one 32-bit address */
    .long 18                      /* XEN_ELFNOTE_PHYS32_ENTRY */
    .asciz "Xen"
    .balign 4
    .long _start
    .balign 4

/* GDT: null, 64-bit code (L=1, P=1, DPL=0), flat data. */
    .section .data.boot, "aw", @progbits
    .balign 8
boot_gdt:
    .quad 0x0000000000000000      /* null descriptor */
    .quad 0x00209a0000000000      /* 0x08: code, L=1, present */
    .quad 0x0000920000000000      /* 0x10: data, present */
boot_gdt_end:

    .balign 8
boot_gdtr:
    .word boot_gdt_end - boot_gdt - 1
    .long boot_gdt

/* Page tables for the identity map described above:
 *   PML4[0] -> boot_pdpt (P|RW)
 *   PDPT[0] -> boot_pd   (P|RW)
 *   PD[0]   = 0x0000000000000083 (P|RW|PS) = 0..2 MiB
 * All other entries are zero (not present). */
    .balign 4096
boot_pml4:
    .quad boot_pdpt + 0x003
    .fill 511, 8, 0
    .balign 4096
boot_pdpt:
    .quad boot_pd + 0x003
    .fill 511, 8, 0
    .balign 4096
boot_pd:
    .quad 0x0000000000000083
    .fill 511, 8, 0
