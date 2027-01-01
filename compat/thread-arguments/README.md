# Futex argument decoding

The glibc probe uses `SYS_futex` directly with process-local 32-bit words.
The Linux 6.12 reference is run on AArch64 and x86-64 through the Ubuntu
Base thread fixture. Each numbered case runs in its own process with a
10-second watchdog. The probe compares return values and `errno` before
emitting each observation marker.

| Case | Expected observation |
| --- | --- |
| 01 `mismatched-words` | Both private waits return `EAGAIN` on a mismatched word with a null timeout or an expired timeout. |
| 02 `malformed-timeouts` | Both wait operations return `EINVAL` for negative seconds, negative nanoseconds or nanoseconds equal to one billion. A malformed timeout also takes precedence over a protected word. A valid timeout on that word returns `EFAULT`. |
| 03 `inaccessible-timeout` | Both waits return `EFAULT` for a timeout in a `PROT_NONE` mapping. The timeout fault takes precedence over a mismatched word, an unaligned word, and a zero bitset mask. |
| 04 `mask-and-alignment` | Both waits return `EINVAL` for an unaligned word with a valid timeout. The bitset wait returns `EINVAL` for a zero mask and `EAGAIN` for a nonzero mask on the same mismatched word. |
| 05 `timeouts-expire` | A matching word with a zero relative timeout or a past absolute bitset deadline returns `ETIMEDOUT`. A positive relative wait measures at least 50 ms on the monotonic clock. Both absolute clock selections are exercised. |
| 06 `wake-ignores-timeout` | Both private wake operations return zero on an empty queue even when the unused fourth and fifth arguments point into a `PROT_NONE` mapping. |

Use the [pinned thread fixtures](../threads/fixtures.md) with
`--probe arguments`. The capture gives each case its own process and
checks the console against [the expected markers](check.py). From the
repository root, run the parser tests and replay the stored results.

```sh
python3 -B -m unittest discover -s compat/thread-arguments
python3 -B -m unittest compat.threads.test_wake
python3 -B compat/threads/record.py review --suite arguments
```
