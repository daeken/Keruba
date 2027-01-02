# NvMap registration ranges

A 4,097-byte registration occupies two 4 KiB pages. Near the top of the
address space, the last requested byte can fit while the exclusive end of
the second page overflows. The R32 FROM_VA decoder checks the full span.

The [driver](../../kernel/linux/src/nvgpu/nvmap/registration.rs) and
[Verus proof](proof.rs) expand the same executable function body. Over all
64-bit addresses, 32-bit short lengths, 64-bit union lengths and both flag
admission decisions, the proof checks these properties.

- A nonzero short length takes precedence over the union length.
- The base must be nonzero and 4 KiB aligned. An implicit zero length or an
  unsupported flag decision returns an error. Error precedence is explicit.
- A successful result is the smallest page multiple covering the requested
  length. The last requested byte belongs to the final page and the
  exclusive rounded end fits in a 64-bit address.
- For every requested byte offset, the entire containing page lies within
  the admitted range.

Run from the repository root with the [pinned tools](../../docs/verification.md).

```sh
python3 -B verification/nvmap-registration/verify.py
```

The runner checks two Verus functions with `--no-cheating` and requires six
arithmetic mutations to fail verification. It also compiles the actual
NvMap ioctl decoder, runs its host tests and requires three caller
mutations to fail their named tests. Byte extraction and flag decoding
receive native test coverage. VMA ownership, file-page pinning, cache
coherence and hardware execution are outside this arithmetic proof.
