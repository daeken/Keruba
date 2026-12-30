/* SPDX-License-Identifier: MIT */
/* Invoked after exec: original pipe fds must close, dup must survive. */
.text
.global _start
_start:
    mov x0, #3
    mov x1, #1               /* F_GETFD */
    mov x8, #25
    svc #0
    cmn x0, #9
    b.ne fail
    mov x0, #4
    mov x1, #1
    mov x8, #25
    svc #0
    cmn x0, #9
    b.ne fail
    mov x0, #10
    mov x1, #1
    mov x8, #25
    svc #0
    cbnz x0, fail
    mov x0, #0
    b done
fail:
    mov x0, #1
done:
    mov x8, #93
    svc #0
1:  b 1b
