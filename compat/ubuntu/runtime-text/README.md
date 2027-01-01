# Runtime Server executable snapshots

This smoke test boots a freestanding init from a temporary 16 MiB ext4
root. It measures free RAM across two 128-page executable mappings,
checks that changing the last byte of a file page leaves the older
snapshot intact, and exercises protection changes, fixed replacement,
fork, exec, and reclamation. A short resident file also checks zero
padding and executable access.

The dynamic Server profile compares the entire file page, including
any zero padding, before reusing a physical frame. The inode and
offset alone cannot tell whether the file has changed. New executable
mappings can see new bytes while old mappings continue to use the
earlier version. After the last alias is removed, the kernel clears
the page and returns it to the managed pool. Other types of mappings
have separate rules. This fixture checks Keruba's snapshot behavior
and its accounting. POSIX guarantees about concurrent updates are outside its scope.

Build the runtime Server kernel and pass its ELF to the runner.

```sh
cargo build --offline --locked --release -p keruba-linux \
  --features dynamic-disk,server-root --target x86_64-unknown-none
python3 compat/ubuntu/runtime-text/smoke.py \
  --kernel target/x86_64-unknown-none/release/keruba-linux
```

For AArch64 use the Cargo target `aarch64-unknown-none-softfloat` and
pass `--arch aarch64` with the corresponding ELF. The runner uses
Clang, LLD, mke2fs and QEMU. AArch64 also needs llvm-objcopy. Use the
runner options to pass tool paths if they are outside your PATH.

Success prints `TEXT-EXEC-OK`, `TEXT-SHARING-OK` and
`TEXT-RESIDENT-OK`, followed by a clean init exit. The guest runs
with 512 MiB and uses no network.
