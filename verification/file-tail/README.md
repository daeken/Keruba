# Private file mapping reservations

The memory service reserves whole pages beyond a mapped file's end in a
software table. These reservations have no backing frame. Each region covers
512 pages of 4096 bytes in eight reservation words. A word stores three bit
planes for 64 pages: presence, low permission, and high permission. Absent
entries ignore the permission bits.

| Present | Low | High | Permission | Accesses whose file fault is beyond EOF |
| --- | --- | --- | --- | --- |
| 0 | any | any | Absent | None |
| 1 | 0 | 0 | None | None |
| 1 | 1 | 0 | Read | Read |
| 1 | 0 | 1 | Write | Read or write |
| 1 | 1 | 1 | Execute | Read or execute |

[The linked source](../../kernel/linux/src/file_tail.rs) contains the code
used by both the kernel and the [Verus harness](proof.rs). The specification
reads each bit by shifting it to the low position and lists which accesses
each permission accepts. The proof covers every input address and every
initial word, including absent entries with stale permission bits. It
establishes the exact index and bounds, selected-page encoding and decoding,
and preservation of all three bits for every other page in the same word.
Set publishes the requested permission. Clear removes presence, clears both
permission bits, and reports whether the page was previously present. The
composed checks show that set classifies the selected page according to its
new permission and clear removes its file-fault classification.

The classifier reports absence for an unreserved page, a permission fault for
a denied access, and a beyond-EOF fault for a permitted access to a reserved
page. The kernel's trap adapter translates the last classification to
`SIGBUS` with `BUS_ADRERR`. This suite covers the word operations and
classifier. The surrounding region stores, selection of a live space,
mmap and fork lifetime, trap decoding and signal delivery remain outside its
scope. The host tests exercise the surrounding region array across every page
and the paired [mapper probe](../../compat/alpine/mapper/run.py) exercises
signal delivery through the real AArch64 exception path.

Run with the [pinned Verus and Rust versions](../../docs/verification.md).

```sh
VERUS=/absolute/path/to/verus python3 -B verification/file-tail/verify.py
```

The runner uses `--no-cheating`, checks nine rejected source mutations in
private copies, and tests the native production source for all 512 page
positions and all permission and access combinations.
