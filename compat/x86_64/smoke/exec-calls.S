/* SPDX-License-Identifier: MIT */
.text
.global vfork_exec
.type vfork_exec, @function
vfork_exec:
    /* The child uses the original execve arguments without writing the stack. */
    mov $58, %eax                /* vfork */
    syscall
    test %rax, %rax
    jne 1f
    mov $59, %eax                /* execve */
    syscall
    mov $1, %edi
    mov $60, %eax                /* exit */
    syscall
    ud2
1:  ret
.size vfork_exec, . - vfork_exec
.section .note.GNU-stack,"",@progbits
