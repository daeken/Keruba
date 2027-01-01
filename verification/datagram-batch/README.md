# UDP send batches in the developer kernel

The [Linux resolver path](../../compat/bootstrap/DNS.md) can ask for two
addresses in a single `sendmmsg` call. If one send completes and the
next would block, Keruba reports one completed message. Retrying
the whole batch could send the first query twice.

The [proof](proof.rs) and [kernel](../../kernel/linux/src/socket/datagram.rs)
use [the same loop and address calculation](../../kernel/linux/src/socket/datagram/batch.rs).

- An LP64 `mmsghdr` occupies 64 bytes. The result field starts 56
  bytes into the record. Both addresses agree with the mathematical
  calculation when they fit in a machine word. Overflow returns `EFAULT`.
- The low 32 bits of the requested count select up to 1,024 operations.
  The loop attempts them in order, once each, stopping on the first error.
- If the first operation fails, the result is its error. If a later
  operation fails, the result is the number of completed operations.
  Finishing the batch returns the bounded count, including zero.

The callback contract records the index and an arbitrary result for
each attempt. It makes no claim about user memory, UDP delivery, DNS
answers or the effects of a send followed by a failed length write.

With the [pinned Rust and Verus toolchains](../../docs/verification.md)
and the network workspace's crates cached, run the following from
the repository root.

```sh
VERUS=/path/to/pinned/verus python3 -B verification/datagram-batch/verify.py
```

The runner requires a contract failure for each of ten altered versions,
then runs five native Rust tests offline with the `bootstrap` feature.
