/* QEMU PVH / Xen HVM start info, EBX = start_info. */
.section .note.pvh,"a",@note
.balign 4
.long 4, 4, 18
.asciz "Xen"
.long pvh_entry

.section .pvh.boot,"ax"
.code32
.global pvh_entry
pvh_entry:
    cli
    cld
    movl %ebx, %ebp
    xorl %esi, %esi
    movl $__bss_start - 0x40000000, %edi
    movl $__bss_end - 0x40000000, %ecx
    subl %edi, %ecx
    xorl %eax, %eax
    rep stosb
    lgdt boot_gdtr
    jmp enable_long

ap32:
    movw $0x18, %ax
    movw %ax, %ds
    movw %ax, %es
    movw %ax, %ss
    movl $1, %eax
    cpuid
    shrl $24, %ebx
    movl %ebx, %ebp
    movl $1, %esi
enable_long:
    /* PAE, OSFXSR and OSXMMEXCPT. No AVX state is exposed. */
    movl $0x620, %eax
    movl %eax, %cr4
    movl $boot_root, %eax
    movl %eax, %cr3
    movl $0xc0000080, %ecx
    rdmsr
    orl $0x901, %eax
    wrmsr
    movl %cr0, %eax
    andl $0x9ffffff3, %eax
    orl $0x80010023, %eax
    movl %eax, %cr0
    ljmp $0x10, $long_entry

.code64
long_entry:
    movw $0x18, %ax
    movw %ax, %ds
    movw %ax, %es
    movw %ax, %ss
    xor %eax,%eax
    movw %ax,%fs
    movw %ax,%gs
    movl %ebp,%edi
    xorl %ebp,%ebp
    movq $__stack_top, %rsp
    testl %esi,%esi
    jz 2f
    cmpl $1,%edi
    jb 1f
    cmpl $3,%edi
    ja 1f
    imull $0x21000,%edi,%eax
    addq %rax,%rsp
2:
    call x86_boot
1:  cli
    hlt
    jmp 1b

.balign 8
boot_gdt:
    .quad 0, 0x00cf9b000000ffff, 0x00af9b000000ffff, 0x00cf93000000ffff
boot_gdtr:
    .word 31
    .long boot_gdt

/* Initially map the first 512 MiB at both zero and 1 GiB. The larger
 * disk-root profile extends the directory only after PVH RAM admission.
 * Each CPU installs its own final tables before any user entry. */
.balign 4096
boot_root:
    .quad boot_pdp + 3
    .zero 511*8
boot_pdp:
    .quad boot_pd + 3, boot_pd + 3
    .zero 510*8
.global boot_pd
boot_pd:
    .set addr,0
    .rept 256
    .quad addr + 0x83
    .set addr,addr+0x200000
    .endr
    .zero 256*8

/* Copied to the single low-memory startup page before the first SIPI. */
.section .rodata.ap,"a"
.code16
.global ap_start, ap_end
ap_start:
    cli
    cld
    xorw %ax,%ax
    movw %ax,%ds
    /* Real-mode DS still has a 64 KiB limit. Keep the descriptor
     * in this SIPI page even though its GDT lives above 1 MiB. */
    .byte 0x66,0x0f,0x01,0x16
    .word 0x8000 + ap_gdtr - ap_start
    movl %cr0,%eax
    orl $1,%eax
    movl %eax,%cr0
    ljmpl $0x08,$ap32
ap_gdtr:
    .word 31
    .long boot_gdt
ap_end:
.code64
