# `xfs-geometry`: offline geometry decode for one declared XFS v5 primary superblock

A narrow, dependency-free, `no_std`, safe-Rust decoder for the fixed location XFS metadata Keruba
will need first: the primary superblock at allocation-group 0, block 0
([`docs/xfs-geometry.md`](../../docs/xfs-geometry.md)). It returns checked block and allocation-group
geometry for **one declared fixture profile**. It does not mount anything, read a device, allocate,
or run untrusted images.

## Status

| Item | State |
| --- | --- |
| Format + geometry decode of the declared 512-byte primary superblock sector | host-tested, `#![forbid(unsafe_code)]`, `no_std`, no dependencies |
| Declared fixture profile (`PROFILE`) and exact-profile comparison | host-tested; synthetic witness, **not** an `mkfs.xfs` artifact |
| Separate checksum verdict (CRC-32C over the declared sector) | host-tested against the checked-in witness and RFC 3720's check value; not evidence of integrity or of XFS compatibility |
| Mount, readiness, repair, journal replay, inode/dir/allocbtree readers | not implemented, not claimed |
| Proof (Verus), kernel linkage, real `mkfs.xfs` fixture | absent |

`bash crates/xfs-geometry/check.sh` is the only runner: pinned Rust from
`verification/toolchain.lock.json`, offline `cargo test` on the host target, an
`aarch64-unknown-none-softfloat` `no_std` build of the same source, and structural probes (no
`unsafe`, no dependencies, no `std::fs`/process/thread use, fixture bytes unchanged by regeneration).

## What it decodes

```
decode(sector: &[u8], device_bytes: u64, demand: ChecksumDemand)
    -> Result<Decoded, DecodeError>
```

`sector` is the declared, read-only primary superblock sector: exactly `sb_sectsize` bytes starting
at byte 0 of the device, as Linux re-reads it in `xfs_readsb`. `device_bytes` is the declared length
of the read-only device. The decoder never takes a file descriptor, path or handle.

`Decoded` holds four separate things:

- `geometry`: the checked block/AG/inode/log/realtime geometry listed below. This is the only
  claim this crate makes, and it is a statement about those bytes, not about a filesystem.
- `header`: observed fields (label, UUID, version, counters, in-progress byte, quota inodes) carried
  for comparison and diagnostics, with no interpretation. In particular `sb_inprogress` is reported
  as an observed byte and is **not** a readiness judgement.
- `features`: the four v5 feature masks, checked against the closed set this decoder interprets.
- `checksum`: the stored CRC-32C field and the CRC-32C computed over the supplied sector.

Nothing here is a mount decision. `Decoded` has no `is_ready`, `is_mountable` or `is_valid` method:
geometry that decodes is not a filesystem that mounts, and a matching CRC is not integrity evidence
for the metadata the geometry describes.

## Checked geometry

| Value | Source |
| --- | --- |
| `block_size`, `block_log` | `sb_blocksize`/`sb_blocklog`: power of two, 512..=65536, >=1024 for v5 |
| `sector_size`, `sector_log` | `sb_sectsize`/`sb_sectlog`: power of two, 512..=32768 |
| `inode_size`, `inode_log`, `inodes_per_block`, `inodes_per_block_log` | `sb_inodesize` etc.: power of two, 256..=2048, `inopblock == ceil(block/inode)`, `blocklog - inodelog == inopblog` |
| `ag_blocks`, `ag_count`, `ag_block_log` | AG byte size in 16 MiB..=1 TiB, `agblklog == highbit32(agblocks-1)+1`, declared AG count equals `ceil(dblocks/agblocks)` |
| `data_blocks`, `data_bytes`, `last_ag_blocks` | `dblocks` in `[(agcount-1)*agblocks+64, agcount*agblocks]`, `dblocks*blocksize <= device_bytes` |
| `inode_chunk_blocks`, `inode_alignment`, `sparse_inode_alignment` | 64 inodes per chunk; with sparse inodes `inoalignmt == 64*inodesize>>blocklog` and `spino_align` divides it |
| `root_inode` | decomposed with the inode-number layout into `(ag, ag_block, slot)` and range-checked |
| `log` | internal (`sb_logstart != 0`): `sb_logstart` split into `(agno, agbno)` and the span checked inside that group's actual length, short last AG included; or external; size limits and log sector size |
| `realtime` | realtime extent size in 4 KiB..=1 GiB; zeroed realtime geometry, or extents/bitmap blocks/log |
| `dir_block_log`, `stripe_unit_blocks`, `stripe_width_blocks` | `dirblklog + blocklog <= 16`; `sb_unit != 0` exactly when the DALIGN version bit is set |

Every check is derived from the field layout and the documented v5 relations; the citation list is
in [`docs/xfs-geometry.md`](../../docs/xfs-geometry.md). The rejection set is closed
(`DecodeError`), each variant carries the offending values, and the check order is fixed and
documented so tests can pin which rule fires.

## The declared fixture profile

`PROFILE` is one explicit 512 MiB, four-AG, 4 KiB-block, 512-byte-inode v5 profile, together with the
`mkfs.xfs` command line that is supposed to produce it, including the UUID so a real run is
comparable. The checked-in witness `fixture/primary-sb-v5.bin` is a byte-exact synthetic encoding of
that profile generated by `fixture/generate.py`; it is **not** an `mkfs.xfs` artifact, and the crate
records that gap instead of implying otherwise. `Decoded::conforms_to(&PROFILE)` compares only the
fields a formatter option can pin; `Decoded::matches_witness(&PROFILE)` also compares the two
placements no option pins (the internal log's start block and the root inode) against the witness.

## Non-goals

No general XFS implementation, no disk or image access, no root, no mount, no VFS API, no image
provider, no execution of untrusted images, no journal replay, no CRC-driven acceptance, no proof.
