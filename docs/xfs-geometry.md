# XFS v5 primary-superblock geometry decode

This is the first narrow slice of the storage track: an offline decoder for one fixed metadata
location, the primary superblock at byte 0 of an XFS v5 device. The implementation is
`crates/xfs-geometry/` (`#![forbid(unsafe_code)]`, `no_std`, no dependencies, no allocation, no
I/O). Its inventory entry is `XFS-GEOMETRY-DECODE = specified_unverified`; the only runner is
`bash crates/xfs-geometry/check.sh`.

It exists because every later XFS read — AG headers, inode btree, directories, free-space btrees,
journal — needs block size, allocation-group geometry, inode size and the root inode number, and
because those values must come from bytes rather than from a constant. ext4 remains the first XFS
alternative for guest integration; this slice is deliberately independent of that contract.

This document is the contract for the decoder. It does not describe a mount path, and nothing here
is a claim that Keruba can read, mount or repair an XFS filesystem.

## 1. Scope and non-claims

What the code does, and all it does:

* accepts one caller-supplied read-only byte slice holding exactly the declared `sb_sectsize`-byte
  primary superblock sector, plus a declared device length and a checksum demand;
* runs the fixed, ordered checks of §4 and returns either the first closed rejection
  (`DecodeError`) or the checked geometry of §5 together with the observed header fields, feature
  masks and a CRC-32C arithmetic verdict;
* allocates nothing, performs no I/O, holds no descriptor, and is compiled `no_std` when not under
  `cfg(test)`.

What it does not do: it does not open, stat, map or read a device; does not mount, replay, repair,
scrub or authenticate anything; does not read secondary superblocks, AG headers, inodes,
directories, btrees or the journal; does not decide that a filesystem is mountable, ready, clean or
consistent; does not execute or interpret untrusted images; and carries no Verus proof, no kernel
linkage and no ABI claim.

`Decoded` has no `is_valid`, `is_ready` or `is_mountable` method, on purpose. A successful decode
means only that the declared bytes are internally consistent under the checks in §4 — not that the
Linux kernel would accept them, and not that any metadata they describe exists on the device.

**Relation to the kernel's checks.** The checks are derived from, but are not identical to, the
kernel's own superblock validation. Two differences matter in both directions:

* The kernel's mount path requires a valid checksum on a v5 superblock (`xfs_sb_read_verify` →
  `xfs_buf_verify_cksum`, `fs/xfs/libxfs/xfs_sb.c:862-904`, reached from `xfs_readsb`,
  `fs/xfs/xfs_mount.c:154-236`), and additionally checks the legacy v4 version bits and the
  `sb_features2` bits that v5 requires (`V5_VERS_FLAGS`/`V5_FEAT_FLAGS`,
  `fs/xfs/libxfs/xfs_sb.c:36-74`), `sb_logsunit` against the block size and
  `XLOG_MAX_RECORD_BSIZE` (`fs/xfs/libxfs/xfs_sb.c:519-532`), and the full
  `xfs_validate_stripe_geometry` rule set (`fs/xfs/libxfs/xfs_sb.c:1362-1418`). This decoder
  checks none of those, except the checksum when the caller demands it. A `NotDemanded` decode is
  therefore strictly weaker than the read the kernel performs.
* The checks in §4 that are this decoder's own rather than kernel superblock rules are: the input
  length (7), the non-empty log (26), the declared device length (19), the overflow guard (18), and
  the root-inode decomposition range (30, which the kernel validates when it reads that inode). The
  rest mark a kernel rule. The set is therefore that subset plus those, evaluated in this crate's
  own order.
* The internal-log checks (28) apply the format's block encoding and the kernel's own block-range
  verifiers (`xfs_verify_fsbno` and `xfs_verify_fsbext`, `fs/xfs/libxfs/xfs_types.c:22-74`) to
  `sb_logstart`, which the kernel does not do during superblock validation: it discards a log it
  cannot use when it mounts the log instead (`fs/xfs/xfs_log.c:630-645`). This decoder does not apply
  those verifiers' static-metadata clause (`agbno <= XFS_AGFL_BLOCK`, `xfs_types.c:32-33`), which is
  a per-AG layout rule rather than superblock geometry.

Neither direction is a compatibility statement. Do not cite a successful decode as evidence that
Linux accepts the same bytes.

## 2. Input contract

```rust
decode(sector: &[u8], device_bytes: u64, demand: ChecksumDemand) -> Result<Decoded, DecodeError>
```

* `sector` is the primary superblock sector and nothing else: the bytes at device offset 0 whose
  length is the *declared* `sb_sectsize`. Linux first reads a buffer sized by the block device's
  own sector size, extracts `sb_sectsize`, and then re-reads exactly that many bytes, which is the
  read whose checksum it verifies (`xfs_readsb`, `fs/xfs/xfs_mount.c:154-236`). The caller must
  pass the same window, because the CRC is defined over `sb_sectsize` bytes and not over the
  structure: recomputing it over a shorter or longer buffer yields a different value.
* `device_bytes` is the caller's declared length of the read-only device. It is used by exactly
  one check (`dblocks * blocksize <= device_bytes`) and is echoed in the result. A caller that
  overstates it weakens that check; the decoder never measures a device.
* `demand` selects whether a checksum mismatch is a rejection (`ChecksumDemand::Demanded`) or
  merely reported (`ChecksumDemand::NotDemanded`). The checksum is computed either way.
* All fields are big-endian except `sb_crc`, which is little-endian (`__le32`,
  `fs/xfs/libxfs/xfs_format.h:255`).
* No statement is made about any byte outside the supplied sector, including the rest of the
  sector beyond `sizeof(struct xfs_dsb)`; those bytes exist only as checksum input.

## 3. Field layout

The layout is `struct xfs_dsb` (`fs/xfs/libxfs/xfs_format.h:184-263`, `sizeof` 264 with
`XFSLABEL_MAX` 12 at line 90). Offsets run from the structure description only; no header is
included or copied. `crates/xfs-geometry/src/lib.rs` restates the table as constants and a
compile-time assertion pins the end of the structure, and a unit test pins every offset.

| Field | Offset | Width | Encoding |
| --- | --- | --- | --- |
| `sb_magicnum` | 0 | 4 | BE |
| `sb_blocksize` | 4 | 4 | BE |
| `sb_dblocks` | 8 | 8 | BE |
| `sb_rblocks` | 16 | 8 | BE |
| `sb_rextents` | 24 | 8 | BE |
| `sb_uuid` | 32 | 16 | bytes |
| `sb_logstart` | 48 | 8 | BE (encoded filesystem block: `agno` in the high bits, `agbno` in the low `sb_agblklog`) |
| `sb_rootino` | 56 | 8 | BE |
| `sb_rbmino` | 64 | 8 | BE |
| `sb_rsumino` | 72 | 8 | BE |
| `sb_rextsize` | 80 | 4 | BE |
| `sb_agblocks` | 84 | 4 | BE |
| `sb_agcount` | 88 | 4 | BE |
| `sb_rbmblocks` | 92 | 4 | BE |
| `sb_logblocks` | 96 | 4 | BE |
| `sb_versionnum` | 100 | 2 | BE |
| `sb_sectsize` | 102 | 2 | BE |
| `sb_inodesize` | 104 | 2 | BE |
| `sb_inopblock` | 106 | 2 | BE |
| `sb_fname` | 108 | 12 | bytes |
| `sb_blocklog` | 120 | 1 | u8 |
| `sb_sectlog` | 121 | 1 | u8 |
| `sb_inodelog` | 122 | 1 | u8 |
| `sb_inopblog` | 123 | 1 | u8 |
| `sb_agblklog` | 124 | 1 | u8 |
| `sb_rextslog` | 125 | 1 | u8 |
| `sb_inprogress` | 126 | 1 | u8 |
| `sb_imax_pct` | 127 | 1 | u8 |
| `sb_icount` | 128 | 8 | BE |
| `sb_ifree` | 136 | 8 | BE |
| `sb_fdblocks` | 144 | 8 | BE |
| `sb_frextents` | 152 | 8 | BE |
| `sb_uquotino` | 160 | 8 | BE |
| `sb_gquotino` | 168 | 8 | BE |
| `sb_qflags` | 176 | 2 | BE |
| `sb_flags` | 178 | 1 | u8 |
| `sb_shared_vn` | 179 | 1 | u8 |
| `sb_inoalignmt` | 180 | 4 | BE |
| `sb_unit` | 184 | 4 | BE |
| `sb_width` | 188 | 4 | BE |
| `sb_dirblklog` | 192 | 1 | u8 |
| `sb_logsectlog` | 193 | 1 | u8 |
| `sb_logsectsize` | 194 | 2 | BE |
| `sb_logsunit` | 196 | 4 | BE |
| `sb_features2` | 200 | 4 | BE |
| `sb_bad_features2` | 204 | 4 | BE |
| `sb_features_compat` | 208 | 4 | BE |
| `sb_features_ro_compat` | 212 | 4 | BE |
| `sb_features_incompat` | 216 | 4 | BE |
| `sb_features_log_incompat` | 220 | 4 | BE |
| `sb_crc` | 224 | 4 | **LE** |
| `sb_spino_align` | 228 | 4 | BE |
| `sb_pquotino` | 232 | 8 | BE |
| `sb_lsn` | 240 | 8 | BE |
| `sb_meta_uuid` | 248 | 16 | bytes |

## 4. Checks, in order

The order is fixed and belongs to this crate, not to the kernel; only the first failing check is
reported, and each variant carries the offending values. Swapping two checks can change which
error a multiply-malformed input produces, so the tests pin the order rather than only the
accept/reject outcome.

| # | Rule | Source | Error |
| --- | --- | --- | --- |
| 1 | input is at least `sizeof(struct xfs_dsb)` (264) bytes | structure size | `TooShort` |
| 2 | magic is `0x58465342` (`XFSB`) | `xfs_format.h:29` | `BadMagic` |
| 3 | `sb_versionnum & 0xf == 5` | `xfs_format.h:34-35`, `xfs_sb.c:279-283` | `UnsupportedVersion` |
| 4 | each of the four feature masks has no bit outside the closed interpreted set: compat none; ro-compat `FINOBT`, `RMAPBT`, `REFLINK`, `INOBTCNT`; incompat `FTYPE`, `SPINODES`, `META_UUID`, `BIGTIME`, `NREXT64`; log-incompat none | feature bits, `xfs_format.h:351-354, 369-384, 396-397` | `UnsupportedFeature { mask, unknown }` |
| 5 | `sb_features2 == sb_bad_features2` | `xfs_format.h:284-293` | `Features2Mismatch` |
| 6 | sector size in 512..=32768, `sb_sectlog` in 9..=15, `sectsize == 1 << sectlog` | `xfs_types.h:75-78`, `xfs_sb.c:446-450` | `BadSectorSize` |
| 7 | input length equals the declared `sb_sectsize` | §2 | `SectorLength` |
| 8 | block size in 512..=65536, `sb_blocklog` in 9..=16, `blocksize == 1 << blocklog` | `xfs_types.h:70-73`, `xfs_sb.c:451-455` | `BadBlockSize` |
| 9 | v5 block size is at least 1024 | `xfs_types.h:74`, `xfs_sb.c:364` | `BlockSizeTooSmallForV5` |
| 10 | `sb_dirblklog + sb_blocklog <= 16` | `xfs_sb.c:456` | `BadDirBlockLog` |
| 11 | inode size in 256..=2048, `sb_inodelog` in 8..=11, `inodesize == 1 << inodelog` | `xfs_format.h:983-986`, `xfs_sb.c:457-461` | `BadInodeSize` |
| 12 | `sb_inopblock == ceil(blocksize / inodesize)` | `xfs_sb.c:462` | `BadInodesPerBlock` |
| 13 | `blocklog - inodelog == inopblog` (and `inodelog <= blocklog`) | `xfs_sb.c:467` | `BadInodeLogs` |
| 14 | AG byte size in 16 MiB..=1 TiB and `agblocks != 0` | `xfs_fs.h:260-261`, `xfs_sb.c:463-464` | `BadAgBlockCount` |
| 15 | `sb_agblklog == highbit32(agblocks - 1) + 1` | `xfs_sb.c:465` | `BadAgBlockLog` |
| 16 | `agcount != 0` and `agcount == ceil(dblocks / agblocks)` | `xfs_sb.c:435-443, 466` | `BadAgCount` |
| 17 | `dblocks` in `[(agcount-1)*agblocks + 64, agcount*agblocks]` | `xfs_fs.h:251, 272-274`, `xfs_sb.c:471-473` | `BadDataBlocks` |
| 18 | `dblocks * blocksize` does not overflow `u64`; `last_ag_blocks` fits `u32` | arithmetic | `ArithmeticOverflow { DataBytes }` / `BadAgCount` |
| 19 | `dblocks * blocksize <= device_bytes` | caller declaration | `BadDeviceLength` |
| 20 | `rextsize * blocksize` in 4 KiB..=1 GiB | `xfs_format.h:1163-1165`, `xfs_sb.c:468-469` | `BadRealtimeExtentSize` |
| 21 | realtime geometry is entirely zeroed, or consistent: `rextents == rblocks/rextsize`, `rextents != 0`, `rextslog == highbit64(rextents)`, `rbmblocks == ceil(rextents / (8*blocksize))`; a zeroed case also requires `frextents == 0` | `xfs_sb.c:235-266` | `BadRealtimeGeometry` |
| 22 | `sb_shared_vn == 0` | `xfs_sb.c:474` | `BadSharedVersion` |
| 23 | `sb_imax_pct <= 100` (zero is valid) | `xfs_sb.c:470` | `BadImaxPct` |
| 24 | `sb_unit == 0` exactly when the `DALIGN` version bit is clear; with a unit, `sb_width != 0`, `width >= unit`, `width % unit == 0`, `width * blocksize <= INT_MAX` | `xfs_sb.c:541-555`, `xfs_sb.c:1362-1418` | `BadStripeGeometry` |
| 25 | with `SPINODES`: `sb_inoalignmt == 64*inodesize/blocksize` and `sb_spino_align` is 0 or divides `sb_inoalignmt`; without it, `sb_spino_align == 0` | `xfs_sb.c:384-410` | `BadSparseInodeAlignment` / `UnexpectedSparseInodeAlignment` |
| 26 | `sb_logblocks != 0` (a zero-length log has no span; the kernel's minimum-log check happens when the log is mounted, not here) | `xfs_mount.c:821-825`, this contract | `ZeroLogLength` |
| 27 | `logblocks <= 2^20` and `logblocks * blocksize <= 2 GiB - 10 MiB` | `xfs_fs.h:253, 268-269`, `xfs_sb.c:485-497` | `LogTooLarge` |
| 28 | `sb_logstart` is decoded as the encoded filesystem block number it is: `agno = logstart >> agblklog`, `agbno = logstart & ((1 << agblklog) - 1)`. An internal log (`sb_logstart != 0`) requires `agno < agcount`, then `agbno <` that group's actual length, then the whole span `agbno + logblocks <=` that same length; the last AG may be shorter than `agblocks`, and a group size that is not a power of two leaves encoding slots above `agblocks` that no block may name. `sb_logstart == 0` is the external-log sentinel. | encoding: `xfs_format.h:191, 673-681`; range rules: `xfs_verify_agno_agbno`/`xfs_verify_fsbno` `xfs_types.c:22-51` and `xfs_verify_fsbext` `xfs_types.c:57-74` (both ends valid and in the same group); group length: `xfs_ag.c:217-230`; internal/external distinction: `xfs_sb.c:418-430` | `BadLogAg` / `BadLogAgBlock` / `BadLogSpan` |
| 29 | with the `SECTORBIT` version bit, `logsectsize == 1 << logsectlog` and `logsectlog <= 15`; without it, both are zero | `xfs_sb.c:505-517` | `BadLogSectorSize` |
| 30 | `sb_rootino` decomposes with the inode-number layout (below) and `ag < agcount`, `ag_block <` that AG's length, `slot < inopblock` | `xfs_format.h:1120-1143`; the range condition is this contract's own | `BadRootInode` |
| 31 | if `Demanded`, stored CRC-32C equals the computed one | `xfs_cksum.h:14-48` | `ChecksumMismatch` |

The inode-number layout used by check 30 is the documented one: `agno = ino >> (agblklog +
inopblog)`, `agbno = (ino >> inopblog) & ((1 << agblklog) - 1)`, `offset = ino & ((1
<< inopblog) - 1)`. The last AG may be shorter than `agblocks`; `ag_length(ag)` reports each
group's length.

`NEEDSREPAIR` is a defined incompat bit (`xfs_format.h:373`) and is deliberately **not** in
the interpreted set: this decoder does not interpret repair state, so a superblock carrying it is
rejected as unsupported rather than accepted as geometry.

## 5. Returned values

`Decoded` keeps four things separate; only the first is the crate's claim.

`geometry` (`Geometry`):

| Value | Meaning |
| --- | --- |
| `block_size`, `block_log`, `sector_size`, `sector_log` | sizes and their logs, after checks 6-9 |
| `inode_size`, `inode_log`, `inodes_per_block`, `inodes_per_block_log` | after checks 11-13 |
| `ag_blocks`, `ag_count`, `ag_block_log`, `last_ag_blocks` | AG geometry; `ag_length(ag)` returns `Some` for every `ag < ag_count` |
| `data_blocks`, `data_bytes` | `dblocks` and `dblocks * blocksize` |
| `inode_chunk_blocks`, `inode_alignment`, `sparse_inode_alignment` | `64*inodesize/blocksize` and the two declared alignments after check 25 |
| `root_inode` | `{ raw, ag, ag_block, slot }` after check 30 |
| `log` | `External { blocks, bytes }` or `Internal { start: FsBlock, blocks, bytes }`, with `FsBlock { raw, agno, agbno }` |
| `realtime` | `{ extent_size_blocks, blocks, extents }` after checks 20-21 |
| `stripe_unit_blocks`, `stripe_width_blocks`, `dir_block_log`, `log_sector_size` | after checks 10, 24, 29 |
| `device_bytes` | the caller's declaration, echoed |

`FsBlock` reports the encoded value and its split: `raw` is the value as stored, `agno` and `agbno`
are its split by `sb_agblklog`. The raw value is **not** a linear device block index: the linear
index is derived as `agno * ag_blocks + agbno`, which is what the kernel's `XFS_AGB_TO_DADDR`
computes (`xfs_format.h:674-680`), but it is not returned. The two readings coincide in every group
when the group size is a power of two (`ag_blocks == 1 << agblklog`), and only in group 0 otherwise,
where the encoding leaves slots above `agblocks`; treating `raw` as linear would then address the
wrong block in a later group.

`header` (`Header`) is observed data with no interpretation: label, user and metadata UUIDs,
version number, LSN, quota inode numbers, counters, flags, and `sb_inprogress`. `sb_inprogress`
is reported, never judged: the format comment says mkfs sets it and mount must refuse while it is
set (`xfs_format.h:211`), and this decoder has no mount to refuse. A real formatter clears it; the
fixture leaves it zero but does not interpret the byte.

`features` is the four masks as observed, already known to contain no unknown bit for this
decoder. `checksum` is `{ stored, computed, matches() }` over the supplied sector.

`Decoded::conforms_to(&PROFILE)` compares the interpreted fields only — sizes, AG geometry, data
blocks, inode chunk alignment, the log kind and length, the two feature masks, label and UUID — and
returns the name of the first field that differs. Two placements are deliberately left
out, because no formatter option pins them: where inside its group the internal log starts, and
where the root inode lands. `Decoded::matches_witness(&PROFILE)` compares those too (`log_start`,
`root_inode`) and is the strict comparison against the checked-in witness. Neither is a
measurement of a real formatter.

## 6. Checksum

The stored value is standard CRC-32C (Castagnoli) with seed all ones, the four checksum bytes
treated as zero, a final complement, and the result stored little-endian (`XFS_CRC_SEED` and
`xfs_end_cksum`, `fs/xfs/libxfs/xfs_cksum.h:7, 14-48`). The crate implements it bitwise and
reflected without a table, zeroes bytes 224..228 before hashing, and pins the published check value
for `123456789` (`0xE3069283`, as used by RFC 3720 and the CRC catalogue) in a unit test, plus the
empty-input value and a chain-order equivalence.

Two properties matter and are easy to overstate. First, the checksum covers exactly the supplied
`sector` length; a caller that supplies a different length gets a different verdict even for
identical first 512 bytes. Second, a matching CRC is not integrity and not authentication: anyone
who can write the sector can recompute the field, so it detects accidental corruption at best. The
result is an arithmetic statement about the bytes handed in.

## 7. Declared profile, witness and the real-fixture gap

`PROFILE` in the crate is one declared profile with its intended formatter command:

```sh
mkfs.xfs -f -b size=4096 -s size=512 -i size=512,sparse=1 -d agcount=4,size=512m \
         -l size=10m -n ftype=1 -L keruba-geo \
         -m crc=1,finobt=1,reflink=1,uuid=8f3a1c2b-4d5e-6f70-8192-a3b4c5d6e7f8
```

| Declared value | Value |
| --- | --- |
| name | `xfs-v5-512m-4ag-4k-512i` |
| label | `keruba-geo\0\0` |
| UUID | `8f3a1c2b-4d5e-6f70-8192-a3b4c5d6e7f8` |
| block / sector / inode size | 4096 / 512 / 512 bytes |
| AG blocks / AG count / data blocks | 32768 / 4 / 131072 (512 MiB) |
| root inode | 128 → AG 0, block 16, slot 0 (a witness value: no option pins it) |
| internal log | 2560 blocks (10 MiB); encoded start value 8 = group 0, block 8 (a witness value: no option pins it) |
| inode chunk blocks / alignment / sparse alignment | 8 / 8 / 1 |
| incompat features | `FTYPE`, `SPINODES` |
| ro-compat features | `FINOBT`, `REFLINK` |
| version number | `0xB4A5` (declared legacy bits; not checked as a set) |

`fixture/primary-sb-v5.bin` is a 512-byte, deterministic encoding of that declaration, produced by
`fixture/generate.py` — a separate Python implementation with its own `(offset, width, order,
value)` table, so an offset or endianness mistake has to be made twice to pass the tests. SHA-256
`e028cd9cc89db79026153f86b367bcfbd10aae51d337991c6562acf76174be1d`, stored CRC `0x505f3a2d`.

It is **not** an `mkfs.xfs` artifact. No `xfsprogs` exists on the machine where this was written and
none was installed or fetched. Every value in the table above that is not forced by the format is
a declaration that a real formatter must confirm, in particular: the legacy v5 version bits
(`0xB4A5`), `sb_inoalignmt = 8`, `sb_spino_align = 1`, the log's start block and block count, the
root inode number, the two feature masks, the label and the UUID. Counters and `sb_lsn` are left
zero because this slice interprets neither; inventing values would be false precision.

The command line spells out the UUID so a real run is comparable byte-for-byte on the fields an
option can pin. Two placements no `mkfs.xfs` option pins — the log's start block inside its group
and the root inode number — are declared here as witness values and compared only by
`Decoded::matches_witness`.

Closing the gap needs only an environment that already has `xfsprogs`; the exact procedure and the
fields to record are in `crates/xfs-geometry/fixture/PROVENANCE.md`. The procedure is
compare-and-record: run the pinned command, decode the sector, and record which fields
`conforms_to` accepts and what the two record-only placements actually were. A difference found
that way is a correction to the declared profile, not a decoder failure, and must be recorded as
such. Until that run exists, the profile is a declaration and the tests are format-grounded, not
formatter-grounded.

## 8. What the next slices need from here

Each of these is a separate contract and review; none is implemented or claimed. The geometry in §5
is the input they share.

* **AG headers.** Every AG begins with the superblock copy at basic-block (sector) address 0
  (`XFS_SB_DADDR`, `xfs_format.h:437`), then AGF, AGI and AGFL at sector addresses 1, 2 and 3
  (`XFS_AGF_DADDR`, `XFS_AGI_DADDR`, `XFS_AGFL_DADDR`, `xfs_format.h:581-582, 652-653,
  659-660`). Because
  `XFS_HDR_BLOCK` shifts by `blocklog - sectlog` (`xfs_format.h:440`), those are sectors inside AG
  block 0 when the sector is smaller than the block (this profile), and blocks 1..3 when the two
  are equal — a reader must not hard-code "block 1". Magics: AGF `0x58414746`, AGI `0x58414749`,
  AGFL `0x5841464c` (`xfs_format.h:473-475`). Addressing needs `agblocks`, `agcount`, `agblklog`
  and `ag_length(ag)` from this crate.
* **Inodes and the inode btree.** `di_magic = 0x494e` (`xfs_format.h:809`), v3 CRC at
  `XFS_DINODE_CRC_OFF` (`xfs_format.h:882`), 64 inodes per chunk (`XFS_INODES_PER_CHUNK`,
  `xfs_format.h:1414`), inode btree magic `IABT 0x49414254` and free-inode btree `FIBT
  0x46494254` (`xfs_format.h:1408-1410`) rooted in the AGI (`agi_root`/`agi_level`,
  `agi_free_root`/`agi_free_level`, `xfs_format.h:603-604, 622-623`). Needs `inodes_per_block`,
  the inode-number decomposition and `root_inode` from this crate.
* **Directories.** v3 block magics `XDB3 0x58444233`, `XDD3 0x58444433`, `XDF3 0x58444633`
  (`xfs_da_format.h:141-143`), v2 leaf magics `0xd2f1`/`0xd2ff` (`xfs_da_format.h:18-19`), data
  free tag `0xffff` (`xfs_da_format.h:284`), and the directory block size `blocksize <<
  sb_dirblklog` — which is why check 10 exists and why `dir_block_log` is returned.
* **File data.** Extent lists in the inode versus the bmap btree (`BMAP 0x424d4150`,
  `xfs_format.h:1641`); free-space btrees `ABTB 0x41425442` / `ABTC 0x41425443`
  (`xfs_format.h:1374-1376`) rooted in the AGF.
* **Journal.** Header magic `0xFEEDbabe` and version 2 (`XLOG_HEADER_MAGIC_NUM`,
  `XLOG_VERSION_2`, `xfs_log_format.h:26-29`) inside the span this crate reports. Reaching those
  bytes means converting the encoded start to a linear device block with
  `agno * ag_blocks + agbno` (`XFS_AGB_TO_DADDR`, `xfs_format.h:679-680`) rather than using `raw`.
  Record headers, the unmount record and recovery are a much larger contract with their own failure
  and authority questions; the log *span* is all that is claimed here.

## 9. Non-goals

No general XFS implementation; no disk, image or device access; no root, mount, VFS or image
provider; no execution or fuzzing of untrusted images; no journal replay, repair or scrub; no
CRC-driven acceptance of the filesystem; no secondary superblock or AG header validation; no
allocator, inode cache or transaction machinery; no proof and no kernel linkage.

## 10. Evidence

`cargo test --offline --target aarch64-apple-darwin -p xfs-geometry` (the host triple must be named
because the workspace pins the bare-metal target) runs 67 unit tests and one doctest. They cover:
the offset table against the documented layout; the CRC-32C check value, the
empty input, and chain equivalence; the exact declared-profile decode with a demanded checksum; the
observed-field pass-through; `ag_length` including a short last AG; realtime-enabled, external-log,
log-sector-size and stripe positive paths; and, for the closed rejection set, at least one
mutating case per rule in §4 — short and empty input, bad magic, v4 version, each of the four
feature masks, `features2` mismatch, every size/log/AG/dblocks/device/realtime/stripe/sparse/log/
root-inode rule, the data-byte overflow, checksum mismatch only when demanded, and profile-mismatch
field naming. The internal-log rule (28) has its own set: a zero length, a start
whose group is outside `agcount`, a start or span past a group's end, a span past a *short* last
group, a start that fits no group at all (`u64::MAX`), and — the case the old linear rule got wrong
— a non-power-of-two group size where the encoded start and the linear block index differ and the
encoding leaves unused slots above `agblocks`. One further test sweeps six adversarial values over
every byte offset of the witness at three device lengths and both checksum demands (18,432
decodes), fails if any decode panics, and re-checks the geometry invariants of §5 on every decode
that succeeds, including the encoded log split and the group-confined span.

`bash crates/xfs-geometry/check.sh` is the single runner: it requires the Rust pin from
`verification/toolchain.lock.json`, runs the host tests with `--offline --locked`, builds the same
source for `aarch64-unknown-none-softfloat` to exercise the `no_std` path, regenerates the fixture
into a temporary directory and fails if it differs from the checked-in bytes or their SHA-256, and
probes the source for `unsafe`, `extern crate`, dependency declarations and `std::fs`/process/
thread use.

What this does not show: that a real formatter produces these bytes (no `mkfs.xfs` witness); that
the Linux kernel accepts them (no kernel run); that the decoder is robust against adversarial
input in general (a fixed sweep and fixed cases, no fuzzer and no exhaustive search); or anything
at all by proof. All reads are of the fixed structure offsets after the length check, so the tested
inputs cannot index out of bounds, and the sweep shows that no single-value mutation of the witness
at a byte offset traps; neither is a theorem about arbitrary input, and a trap that no test performs
cannot be reported by a green run.

## 11. Trust and inventory

Inventory: `XFS-GEOMETRY-DECODE` (`specified_unverified`), scope `crates/xfs-geometry/src/lib.rs`,
check `bash crates/xfs-geometry/check.sh`, depending on `SPEC-XFS-FORMAT` (the pinned Linux
v6.12.121 XFS format description and the public XFS on-disk format documentation). The format
description is trusted, not proved; the synthetic witness is trusted as a witness only; the host
toolchain is trusted for building the tests. No Verus claim, no kernel image and no hardware path
is involved.
