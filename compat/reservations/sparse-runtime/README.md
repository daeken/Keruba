# Sparse runtime anonymous reservations

This smoke covers the 64 GiB runtime arena, a reservation crossing a
128 MiB bitmap boundary, partial protection and fixed replacement, and
independent fork copies. It checks that unmap and process exit restore
the same free-RAM counts. The x86-64 run additionally checks MAP_32BIT
and exhausts RAM to test rollback for MAP_FIXED, mprotect, and fork.

Build an x86-64 runtime initrd kernel, then run the probe from the checkout.

```sh
cargo build --offline --locked --release -p keruba-linux \
  --features dynamic-ram --target x86_64-unknown-none
python3 compat/reservations/sparse-runtime/smoke.py \
  --kernel target/x86_64-unknown-none/release/keruba-linux
```

For AArch64 build with `--features dynamic-disk,server-root` and
`--target aarch64-unknown-none-softfloat`. Pass `--arch aarch64` and the
corresponding kernel ELF. The runner builds a temporary read-only ext4 root.

The runner needs Clang, LLD and QEMU. AArch64 also needs llvm-objcopy and
mke2fs. Pass tool paths through the runner options if they are outside PATH.
Success prints `GUARD-BOUNDARY-FORK-OK`, `GUARD-64G-OK`, and on x86-64
`GUARD-ROLLBACK-OK`, followed by a clean init exit.
