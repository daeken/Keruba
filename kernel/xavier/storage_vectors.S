// Any synchronous error during the opt-in EL2 inventory ends this boot.
// No instruction skips, retries or return to partially initialized devices.
.section .text.storage_vectors, "ax"
.balign 2048
.global storage_vectors
storage_vectors:
.rept 16
    b .Lstorage_stop
    .balign 128
.endr
.Lstorage_stop:
    msr daifset, #15
    mrs x0, esr_el2
    mrs x1, far_el2
    mrs x2, elr_el2
    bl storage_stop
    b reset_board
