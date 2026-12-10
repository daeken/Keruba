# Keruba M3 fixture segment: offline read-only byte binding

This document is normative for **one offline packaging artifact**: the frozen M3
decision-case fixture placed in a single read-only ELF load, and the independent
check that the load carries exactly those bytes. It describes one build
(`scripts/m3_fixture_segment_build.sh`), one checker
(`scripts/m3_fixture_segment_check.py`), and nothing else. It is not a contract
for a kernel, an ABI, a runtime path, an address space, or a verification
result.

The artifact is a carrier, not a kernel. It has no code, no entry path, no
callers, no stack and no state. Nothing in this tree links it, maps it, boots it
or depends on it.

## 1. Scope and non-claims

The check establishes exactly one proposition:

> the 400 bytes of the frozen fixture are the whole file extent of exactly one
> `PT_LOAD` that is read-only, non-writable and non-executable, are reached
> through exactly one section into a destination nothing else claims, and no
> other section or segment can claim those bytes either in the file or at that
> destination.

It does **not** establish, and must not be read as establishing:

* a boot, a VM, a device, a mapping in any address space, or a run of any image;
* any frame, stack, ownership, revocation or capability state;
* structural admission of the fixture by the planner's `inspect()`, or any
  agreement with the plan the fixture describes;
* anything about the Linux side of the reference runs, or a paired result;
* any proof, any `verified` inventory entry, or any matrix row.

Unchanged by this work: `kernel/linker.ld`, the root `.cargo/config.toml`, the
M1/M2 entry images and their smoke gates, the x86 probe, `compat/`, the
inventory and the compatibility matrix. The verifier does not read this
artifact.

## 2. The pinned input

| fact | value |
| --- | --- |
| path | the frozen external fixture, e.g. `runs8/keruba-linux-reference-19vniruj/fixture` |
| size | 400 bytes (`0x190`) |
| sha256 | `cd0543b5fcd847bbcb43e55d06c679898c3003b40b05d7680f28418ca677ca34` |

Both facts are pinned inside `m3_fixture_segment_check.py` and are supplied by
nobody. There is no argument for a digest, a size, a plan, a load address or a
destination: a caller cannot widen the check by handing it a digest that matches
whatever bytes it has. The build script carries a second copy of the digest, but
only to fail before assembling; the checker's copy is the authority because the
checker re-opens the fixture path itself.

No fixture bytes are committed anywhere. `.incbin` names a bare file,
`keruba-m3-fixture.bin`, which exists only inside the script's scratch
directory and holds exactly the bytes that were read back from the pinned input.

## 3. The image

`scripts/m3-fixture-segment/segment.s` contributes one allocated section,
`.m3_fixture`, whose content is the read-back file. `segment.ld` places it as
the entire file extent of one `PT_LOAD` at `0x410000` with `FLAGS(4)` (`PF_R`
only) and `ENTRY(0)`.

| property | value |
| --- | --- |
| ELF | ELF64, little-endian, `ET_EXEC`, `EM_AARCH64` |
| entry | `0x0` (no entry path) |
| program headers | exactly one, `PT_LOAD` |
| load file extent | `0x1000..0x1190` (`0x190` bytes) |
| load destination | `0x410000..0x411000` (`p_memsz` `0x1000`, one page) |
| load flags | `0x4`, `PF_R` only |
| load alignment | `0x1000`, page congruent on both offset and address |
| section | `.m3_fixture`, `SHT_PROGBITS`, `SHF_ALLOC` only, addralign 8 |
| section extents | file `0x1000..0x1190` to destination `0x410000..0x410190` |
| file size / sha256 | 5040 bytes / `b4640b7e643e3be768c86b60db5bcd662d80ec6d22b7d0af03fc5c57baed86c9` |

Two assemblies of the source are compared with `cmp` and two links of the same
object are compared with `cmp`, so the script only reports a digest it has
already reproduced. The pinned digest is a function of these sources, Apple
clang 21.0.0 and the `rust-lld` shipped with rustc 1.100.1; the script prints
all three plus the source, script and checker digests on every run.

`.m3_fixture_page` is `SHT_NOBITS` and holds no file bytes. It exists only to
round the destination to a whole page. The byte binding needs nothing from it.

## 4. The projection

The checker states the projection rather than assuming it, so a future image may
put the fixture anywhere inside the load:

* both extents are page congruent and inside the file and memory extents;
* the section's file extent lies inside the load's file extent, and its
  destination lies inside the load's memory extent;
* `sh_offset - p_offset == sh_addr - p_vaddr`, so file offset and destination
  agree;
* the section's file extent ends exactly where the load's file extent ends, and
  in this image both start together, so the load carries the section and
  nothing else;
* for every other section header that has file bytes (`SHT_NOBITS` has none),
  its file extent must not intersect the bound file span;
* for every other program header with a file extent, that extent must not
  intersect the bound file span;
* for every other program header with a memory extent, its destination must not
  intersect the fixture's destination `0x410000..0x410190`;
* for every other allocated section, `SHT_NOBITS` included, its destination must
  not intersect the fixture's destination.

The last four rules are why "the bytes match" is not enough on its own. A second
claim on the same file bytes, a load that no longer declares them, or a second
destination over them — a competing load, a rewritten section, or a zero-fill
page moved back over the bytes — is a failure even when the section's own bytes
hash to the frozen digest. The file extent and the destination extent are both
checked because a runtime mapping is decided by the second, not the first.

## 5. Negative controls

The build script mutates a copy of the candidate in its own scratch directory
and requires each mutation to be refused for the reason it was built to fail
for. A refusal for an unrelated reason does not count as evidence, and none of
these mutations is ever written outside the scratch directory.

| control | mutation | refused because |
| --- | --- | --- |
| `digest` | one fixture byte at `0x18f`, outside the loaded prefix `[0, 0xbb)`, is flipped and a fresh image is built from it | the input is not the frozen fixture. The `[0, 0xbb)` prefix is verified byte-identical first, so prefix equality is demonstrably not enough. |
| `load-size` | the load's `p_filesz` becomes `0x100` | the load stops declaring the section's bytes as its file extent. The section still holds the frozen bytes at `0x1000`; contents alone are not enough. |
| `section-slide` | the section's bytes are copied to `0x800` and `sh_offset` follows | the section's file extent is no longer inside the load's. The bytes at the new offset are re-hashed in the negative itself and still equal the frozen digest. |
| `writable` | `p_flags` becomes `0x6` | the fixture load is writable |
| `executable` | `p_flags` becomes `0x5` | a program header is executable |
| `second-section` | `.m3_fixture_page` becomes a 16-byte `SHT_PROGBITS` section over `0x1000..0x1010` | a second section occupies the bound file extent |
| `second-phdr` | a `PT_NOTE` program header over `0x1000..0x1010` is added | a second segment claims file bytes inside the bound span |
| `entry-point` | `e_entry` becomes `0x410000` | the image has an entry path |
| `second-load` | a second `PT_LOAD` at `0x2000..0x2010` is added | the image has two loads, not one |
| `section-flags` | `.m3_fixture`'s `sh_flags` become `0x3` | the section is no longer `SHF_ALLOC` only |
| `phdr-destination` | a `PT_NOTE` with an empty file extent and destination `0x410000..0x410010` is added | a second destination claims part of the fixture's, with no file extent to catch |
| `section-destination` | `.m3_fixture_page`'s `sh_addr` moves back to `0x410100` | the zero-fill page would erase the bytes that the file still carries |

Every control except `digest` is shown to still carry the frozen bytes in
`.m3_fixture` at its own `sh_offset`, re-hashed inside the control itself, so
none of them can be satisfied by section contents alone.

The checker also pins the file header, the load's geometry literals, the
section's type, size and alignment, and the remaining extent relations. Those
rules are guarded by pinned literals against one artifact and are not each given
a separate control; a rule without a control is a rule that has been written but
not exercised, and the report of any change to this checker should say so.

## 6. How to run it

```
bash scripts/m3_fixture_segment_build.sh /path/to/frozen/fixture
```

Exit `0` means the binding holds and all twelve controls were refused as
specified, `1` that a check failed, `3` that the environment or the named
fixture is unusable, `4` that the script was called wrongly. The artifact lives
only in a `target/m3-fixture-segment.XXXXXX` scratch directory that is removed
on exit, so the printed size and digest are the durable evidence and any later
run must reproduce them.

The checker can be pointed at any candidate image:

```
python3 scripts/m3_fixture_segment_check.py \
    --fixture /path/to/frozen/fixture --elf /path/to/image
```

It is intended to be re-pointed at the image of a future materialize-only probe
without change. That reuse is the reason the geometry it checks is a statement
about one file-backed span rather than about this particular file name.

## 7. Trust

The checker is a hand-written ELF64 parser using only the Python standard
library. It parses the file header, the program header table, the section header
table and the section name table directly; it does not shell out to
`readelf`, `llvm-readobj` or any other parser whose opinion it would then have
to trust. Its own digest is printed by the build script.

What is trusted, and not proved: that `/usr/bin/python3`, `hashlib`, Apple clang
and the pinned `rust-lld` compute and emit what they claim to; and that the
frozen fixture really is the artifact the reference Linux runs used, which is
recorded elsewhere and is not re-established here.