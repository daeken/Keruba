# el0-sync-capture

The M3 lower-AArch64 synchronous capture fragment: one non-bootable AArch64
`ET_REL` object that saves the interrupted context on the protected EL1 stack
and branches once to a private composition continuation.

`docs/m3-el0-sync-capture.md` is the normative contract. This README only says
how to run the gate.

    bash crates/el0-sync-capture/check.sh

The gate assembles `src/capture.S` with the pinned toolchain, audits the
assembled object - ELF identity, the full section table, the global and function
symbols, all three relocations bound to the words they patch, every saved
register and frame offset, the capture-before-clobber order, the LR replacement,
the single unresolved `R_AARCH64_JUMP26` and the terminal park - and then
rebuilds eighteen deliberately broken sources and four deliberately broken
objects to show each check is load-bearing.

There is no image, no linker script, no vector table and no launcher here, and
nothing in this directory runs: the object is not loadable and is never
executed. The component is `no_std`, dependency-free, and contains no Rust
beyond the `global_asm!` invocation that includes the assembly, which the gate
audits as instructions rather than trusting as source.

The inventory row is `M3-EL0-SYNC-CAPTURE = specified_unverified`. Nothing here
is a proof, and a pairing of this fragment with the real entry gate needs a
review of the exact source and the generated instructions first.
