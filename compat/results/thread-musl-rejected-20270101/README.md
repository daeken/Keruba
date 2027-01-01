# Rejected AArch64 musl thread control

The `g12-a` thread gate at Keruba `48db0b5` accepted the one-CPU Linux
and Keruba musl captures. The four-CPU Linux 6.12.121 guest reported six
passing pthread cases, powered down with QEMU status 0, and produced
empty QEMU stderr. The strict reviewer rejected its framed output
because `[    8.046920] hrtimer: interrupt took 32068992 ns` appeared
between the two `repeat-join` steps in case 06. The gate stopped before
the four-CPU Keruba boot, leaving the four-CPU pair skipped.

The three `*.serial.bin` files preserve complete serial streams and
original line endings. The shared serial redactor replaced only the
Linux build banner's `user@host` field with `build identity redacted`.
The Keruba stream is byte-identical to the capture. The launch commands
use the shared portable argument format, which replaces the host QEMU,
kernel and disk paths with `$QEMU`, `$KERNEL` and `$ROOT`. The gate log
retains the complete musl tail from the first musl launch to the end of
`g12-a.all.log`. Its three output directory prefixes were replaced with
`$RUN_ROOT`. The manifest records original and retained SHA-256 hashes,
the byte offset of the retained log tail, and the QEMU exit status and
empty stderr digest for each boot.

```sh
python3 -B -m unittest compat.threads.test_musl_negative
```
