# The frozen init fixture

`fixture` is the exact 400-byte file
`keruba-linux-reference-19vniruj/fixture` from the M3 Linux-oracle boot
(`memory/linux-oracle-boot.md`, run 8). It is committed here byte-identically so
the probe's build and its runner have one input that travels with the source.

| Fact | Value |
| --- | --- |
| Bytes | 400 |
| SHA-256 | `cd0543b5fcd847bbcb43e55d06c679898c3003b40b05d7680f28418ca677ca34` |
| Header | ELF64 LE, `ET_EXEC`, `EM_AARCH64` |
| Entry | `0x400078` |
| Sole `PT_LOAD` | offset 0, VA `0x400000`, `filesz = memsz = 0xbb`, read+execute |
| Loaded image SHA-256 | `896bbc717422d68e7a0aa8f0b691b605ed0b478b7f2526d2c0de66802a4606f6` |

This file is inert data. No build step compiles, links, parses or executes it:
`scripts/m3_fixture_package.py` is its only reader, and it reads the committed
path by default. The generated page arrays live under Cargo's `OUT_DIR` and are
never committed. `docs/m3-fixture-probe.md` is the normative text for what the
probe does with it.

Any change to these bytes must move this file, this README and the pinned
digests in `scripts/m3_fixture_package.py`, `kernel/m3-fixture-probe/build.rs`
and the probe's documentation in one commit. Do not re-bake the payload or
substitute an earlier capture.
