# Process stack limits and the initial exec mapping

The [kernel](../../kernel/linux/src/exec_stack.rs) and [proof](proof.rs)
expand the same two functions. They are used on both architectures.

* The [limit setter](../../kernel/linux/src/system/limits.rs) checks the
  requested soft and hard sizes before converting them to machine words.
  Reversed limits fail first. A hard limit over 512 KiB is refused. An
  increase up to the cap requires the caller to have permission. Success
  preserves both sizes exactly.
* The [loader](../../kernel/linux/src/exec.rs) gets the new stack pointer
  after staging the argument and environment strings, vectors, auxiliary
  data and optional random bytes. The pointer must be inside the 40 KiB
  staging area. Its entire suffix must fit the unrounded soft limit.
  No candidate root is allocated on rejection.
* The mapping extends down from `0x3ff00000` by exactly the requested
  soft limit rounded up to 4 KiB pages. A 4,097-byte limit allows a
  4,097-byte initial image. It maps two pages. An image of 4,098 bytes
  fails the same limit. Actual initial stack pointers have additional
  alignment requirements in the argument builder.

The proof covers every integer input to those functions. For an accepted
plan the zero-filled prefix and initialized tail partition the mapping.
Every staged byte from the stack pointer up to the exclusive ceiling
selects the same byte in the scratch buffer, with no underflow, missing
bytes or padding before the source. The [hosted tests](../../kernel/linux/src/process/tests/limits.rs)
exercise the syscall paths on both ABIs, including changes made by a
sibling and a failed exec followed by a successful retry. The helper
tests check every soft limit from one byte to the cap and both sides
of the lower boundary. [Guest tests](../../compat/thread-limits/README.md)
use glibc's actual worker stack defaults.

The proof assumes the old hard limit, permission decision and staged
pointer refer to the intended process. It does not derive these from
the current task, decode the ABI, prove the argument builder, install
page tables or prove atomic replacement of a process. Those remain
part of `PO-M4-EXEC` and `PO-M4-THREADS`.

Run with the [pinned toolchain](../../docs/verification.md).

```sh
VERUS=/absolute/path/to/verus python3 -B verification/exec-stack/verify.py
```

The runner verifies the code with `--no-cheating` and requires 15
specific source changes to fail a proof contract. It then runs the
hosted tests for both syscall ABIs.
