# m7-ext4-read: one bounded, read-only ext4 operation

**Status: specified, host-tested, not proved.** This crate is the first ext4
vertical slice for M7. It answers exactly one question about exactly one closed
filesystem profile: *what are the bytes of this regular file, named directly in
the root directory of this image?* Nothing here is a mount, a VFS, a block
device, a kernel component, or evidence about any particular Linux system. The
contract below is authoritative; `verification/inventory.json` makes no claim
about this crate.

`docs/verification.md` defines "specified" and "tested"; this crate does not add
any proof, trust anchor or inventory entry. Its only executable evidence is the
cheap host suite plus the real-image witness described in this file.

## The one operation

```rust
pub fn read_root_file(image: &[u8], name: &[u8], out: &mut [u8]) -> Result<usize, Error>;
```

`image` is the whole filesystem as one byte slice in filesystem block order
from block 0. `name` is exactly one path component below the root. `out` is the
caller's buffer. On success the return value is the file length and
`out[..len]` holds the whole content. On every refusal no byte of `out` is
modified, because the complete root directory, the target inode and the target
extent map are validated before the first copy.

`Fs::open(image)` validates the profile once and `Fs::read_root_file` performs
the same operation on that view; `Fs::block_size()` reports the accepted block
size. The view is `Copy`, holds only the borrowed slice and plain integers, has
no interior mutability and no allocator.

## Closed on-disk profile

The profile is deliberately one narrow, mechanically checkable shape. Everything
else is refused with a specific error rather than interpreted.

| Property | Accepted value |
| --- | --- |
| Superblock | at offset 1024, `s_magic = 0xEF53` |
| Revision | `s_rev_level = 1` (dynamic) |
| Block size | 1024, 2048 or 4096 (`s_log_block_size` 0..=2) |
| Cluster size | equal to the block size; bigalloc refused |
| Group descriptors | 32 bytes each (`s_desc_size = 0`), one per group implied by `s_blocks_count` / `s_blocks_per_group`; a group past that count is refused |
| Inode tables | each addressed table must fit entirely inside `s_blocks_count` |
| State | `s_state` has `VALID_FS`, does not have `ERROR_FS` |
| Incompat features | exactly `FILETYPE | EXTENTS` (`0x42`) |
| Compat features | subset of `EXT_ATTR | DIR_INDEX` (`0x28`) |
| Read-only-compat | subset of `SPARSE_SUPER | LARGE_FILE | DIR_NLINK | EXTRA_ISIZE` (`0x63`; the witness images set `0x61`, with `LARGE_FILE` off) |
| Inode size | at least 128, multiple of 4, at most one block |
| Root inode | inode 2, directory mode, `EXTENTS_FL`, `i_size_high = 0` |
| Root directory | size > 0, whole blocks, at most 1 MiB |
| Directory form | every block is a linear `rec_len` chain; an inode that sets `EXT4_INDEX_FL` is refused instead of being scanned linearly |
| Interpreted inode flags | `EXTENTS` required; only advisory bits tolerated (`SYNC`, `IMMUTABLE`, `APPEND`, `NODUMP`, `NOATIME`, `DIRSYNC`, `TOPDIR`); any other flag is `UnsupportedInodeFlags` |
| Root extent tree | depth 0 or 1, at most 4 inline index entries, one leaf level; every index key equals the first logical block of its leaf |
| File extent tree | same shape, at most 16 leaf extents in total |
| Extent map | initialized extents only, ordered, gap-free, `[0, blocks)` exactly |
| Target | directory entry says regular and the inode is regular, `i_links_count != 0`, `i_size_high = 0` |
| File size | at most 65536 bytes |
| Name | 1..=255 bytes, no NUL, no `/`, not `.` or `..`, exact and unique |

Why these flags, and not others:

- `FILETYPE` is required because the root scan uses `file_type` to refuse a
  non-regular target before reading its inode, and because the directory reader
  treats an out-of-range type as damage.
- `EXTENTS` is required for the root directory and the target; the legacy
  indirect-block map is not implemented and is refused by name.
- `DIR_INDEX` is tolerated as a filesystem capability only because mkfs enables
  it by default; the reader never interprets a hash tree. An inode that
  actually sets `EXT4_INDEX_FL` is refused as `UnsupportedInodeFlags`, so only
  initial, purely linear directories are read. Both pinned images are linear
  with the inode flag clear; the multi-block witness image is a linear
  directory with a depth-1 extent tree, not a hash tree. A block that is not a
  linear `rec_len` chain is refused as `BadDirectory`.
- The interpreted inodes (root and target) are held to a small inode-flag
  allowlist: `EXTENTS` plus the advisory bits. Every representation-changing
  bit is refused even though the matching superblock feature is already
  outside the profile, so `INLINE_DATA`, `ENCRYPT`, `HUGE_FILE`, `VERITY`,
  `CASEFOLD`, `EA_INODE`, `INDEX` and anything unknown cannot slip in through
  a stray inode flag.
- `EXT_ATTR`, the read-only flags and `EXTRA_ISIZE` change no byte this reader
  interprets. `LARGE_FILE` only matters if `i_size_high` is nonzero, which is
  refused; `DIR_NLINK` only lifts the subdirectory link count. `SPARSE_SUPER`
  affects groups this reader does not address.
- 64-bit, metadata checksums, journal, flex_bg, `orphan_file`, `huge_file`,
  `large_dir`, `inline_data`, `casefold`, `encrypt`, `verity` and every other
  feature are outside the profile and refused. In particular this crate has no
  journal replay: a dirty filesystem is refused, never repaired.
- Descriptor size 0 pins the 32-byte group descriptor layout. Block and cluster
  size equal pins cluster == block, so no cluster arithmetic is needed anywhere.

## Bounds and work

| Bound | Value | Meaning |
| --- | --- | --- |
| `MAX_NAME` | 255 | longest accepted component |
| `MAX_DIR_BYTES` | 1048576 | root directory bytes read at most (1024 blocks at 1 KiB) |
| `MAX_SPANS` | 16 | leaf extents in any accepted map |
| `MAX_FILE_BYTES` | 65536 | largest file this slice returns |
| Inline extent slots | 4 | entries addressable in the 60-byte `i_block` array |

The view keeps only `image[..s_blocks_count * block_size]`. Bytes the caller
left after the declared device are never read, whatever a block number, inode
table pointer or descriptor slot says: an out-of-device pointer is refused, not
resolved into those bytes.

One call does a fixed, small amount of work: validate the superblock, read the
group descriptors for at most the two inodes it needs (root and target), scan
at most 1 MiB of directory blocks, decode at most two extent trees of depth at
most 1, then copy at most 64 KiB. There is no heap allocation, no recursion, no
unbounded loop and no dependence on image size beyond the declared block count.
`i_blocks` is checked as a lower bound only, because it may include an xattr
block; it is not used to locate data.

The free function re-validates the profile on every call. `Fs::open` exists so a
caller that already validated a stable image can amortize that check; it makes
no caching or consistency claim.

## Refusals

Twenty closed variants, all before any output byte is written:

| Variant | Display text | Raised when |
| --- | --- | --- |
| `Truncated` | image slice shorter than the named metadata | slice shorter than the superblock, named metadata, or `s_blocks_count * block_size` |
| `BadMagic` | not an ext2/3/4 superblock | `s_magic != 0xEF53` |
| `BadRevision` | unsupported superblock revision | `s_rev_level != 1` |
| `UnsupportedFeature` | feature bit outside the closed profile | any feature bit outside the table above, missing `FILETYPE`/`EXTENTS`, or nonzero `s_desc_size` |
| `UnsupportedBlockSize` | unsupported block or cluster size | `s_log_block_size > 2` or cluster size != block size |
| `UnsupportedInodeSize` | unsupported inode size | inode size below 128, not multiple of 4, or above a block |
| `UnsupportedInodeFlags` | inode flag outside the closed profile | an interpreted inode sets any bit besides `EXTENTS` and the advisory set: `INDEX`, `INLINE_DATA`, `ENCRYPT`, `HUGE_FILE`, `VERITY`, `CASEFOLD`, unknown |
| `BadGeometry` | inconsistent superblock or group descriptor geometry | zero/contradictory counts, wrong `s_first_data_block`, block group too large, group index past the declared group count, inode table outside the block count |
| `NotClean` | filesystem not marked cleanly unmounted | `VALID_FS` clear or `ERROR_FS` set |
| `BadRoot` | root inode is not an extent-mapped directory | inode 2 wrong mode, no `EXTENTS_FL`, or nonzero `i_size_high` |
| `BadName` | invalid name | empty, over 255 bytes, contains `/` or NUL, or is `.`/`..` |
| `BadDirectory` | malformed root directory | zero/unaligned/oversized `rec_len`, `name_len` past the record, bad file type, zero-length live name, chain not parseable to the block end, or implausible directory size |
| `AmbiguousName` | name occurs more than once in the root directory | a second exact match |
| `NotFound` | name absent from the root directory | no exact match |
| `NotRegular` | target is not a regular file | directory entry or inode is not regular |
| `NotExtents` | inode is not extent-mapped | `EXTENTS_FL` clear or extent header magic wrong |
| `DeepExtentTree` | extent tree deeper than the profile allows | depth > 1 at any node |
| `BadExtentMap` | extent map outside the profile | unordered, overlapping, hole, unwritten/zero/short extent, out of range, index key not equal to its leaf's first logical block, more than 4 inline entries, more than 16 spans, or not exactly `[0, blocks)` |
| `BadInode` | self-contradictory inode | zero links, nonzero `i_size_high`, or `i_blocks` below the required sectors |
| `FileTooLarge` | file larger than MAX_FILE_BYTES | size above 65536 |
| `BufferTooSmall` | output buffer smaller than the file | `out.len() < size`; checked before copying |

Refusal properties the tests pin:

- The whole root directory is scanned and validated before the target inode is
  consulted, so damage after the matching entry is still reported.
- A duplicate name is refused, never silently preferred.
- A refusal never writes to `out`, including the `BufferTooSmall` case.
- Arbitrary truncations and single-byte corruptions never panic.

These are properties of the implementation and its host tests, not a proof.

## The real-image witness

Two ext4 images are generated by `fixture.sh` inside a digest-pinned container
with no network, no package installs, no host root, no mount and no loop device.
They are **not** tracked in this repository. Regenerate and replay:

```sh
bash crates/m7-ext4-read/fixture.sh /some/outdir   # rebuild + byte-compare
bash crates/m7-ext4-read/witness.sh /some/outdir   # custody + harness
bash crates/m7-ext4-read/check.sh  /some/outdir    # full host gate
```

| Case | File | Bytes | SHA-256 |
| --- | --- | --- | --- |
| `1k` | `keruba-ext4-1k.img` | 524288 | `98d63809fa6a033952c6ee0107920d79e5e553185f2e6cf9a56969ba508cc75f` |
| `htree` | `keruba-ext4-1k-htree.img` | 1048576 | `5ddd0c2b5ae2f507be3e00167e97690cd1c2d35eb2443baa54a68e89b07ded83` |

Provenance recorded in `MANIFEST.txt` by the generator and re-derived on every
run:

- container: `debian@sha256:2c7d65beae867ab7d97e2dac88cd42dc17224fe1bc8e763c350bc2ce34962a1f`
  (Debian 12.15, aarch64), already present locally; `docker run --rm --network none`
- e2fsprogs `1.47.0-2+b2`; `mke2fs 1.47.0 (5-Feb-2023)`; `debugfs 1.47.0 (5-Feb-2023)`
- determinism: `E2FSPROGS_FAKE_TIME=1700000000`, `TZ=UTC`, fixed UUID and
  `hash_seed` `11111111-2222-4333-8444-555555555555`
- `mke2fs -q -F -t ext4 -b 1024 -I 128 -N 24` (1 KiB image) or `-N 128` (the
  larger image), with `^has_journal,^flex_bg,^metadata_csum,^64bit,^resize_inode,^orphan_file,^large_file,^huge_file,^sparse_super2`
- population uses an explicit-order `debugfs -w -f` command file, **not**
  `mke2fs -d`: `-d` walks a directory in readdir order, which is not stable
  across runs (observed by generating twice and diffing). With the `debugfs`
  recipe, two independent container runs produce byte-identical images **and**
  a byte-identical `MANIFEST.txt` (digests included). The recorded generator
  hash is a hash of `fixture.sh` itself, so it changes only when that script
  changes, not between runs of the same script.
- both images are `e2fsck -fn` clean, with features
  `ext_attr dir_index filetype extent sparse_super dir_nlink extra_isize`,
  state `clean`, 1024-byte blocks and 128-byte inodes

What the images contain:

- `1k`: 512 blocks. Root inode 2 is one directory block at block 8. Entries:
  `.`, `..`, `lost+found` (inode 11, directory), `hello` (inode 12, regular,
  15 bytes `KERUBA-M7-EXT4\n`), `two` (inode 13, regular, 1500 bytes of
  `(i*7+3) & 0xff`, two blocks with a partial last block), `empt` (inode 14,
  regular, 0 bytes), `link` (inode 15, fast symlink to `hello`, no data block).
- `htree`: 1024 blocks. Root inode 2 is five directory blocks (5120 bytes) with
  a **real depth-1 extent tree**: inline index entry to block 110, then five
  single-block leaves at blocks 21, 52, 71, 90 and 109. Entries: `.`, `..`,
  `hello` (inode 12) and 80 files `item-NN-<39 a's>` (47-byte names, 9 bytes
  `entry NN\n`), so 83 directory entries. The root directory's `EXT4_INDEX_FL`
  is clear: this image is a
  multi-block linear directory, not a hash tree. The name of the file records
  the recipe that produced the multi-block layout, not an indexed directory.

`witness.sh` builds the in-tree harness for the host and runs `witness.py`,
which owns custody: every image is opened once with
`O_RDONLY|O_NONBLOCK|O_CLOEXEC`, `fstat`ed on that descriptor and refused unless
regular, read unbuffered for at most one byte past its pinned length, and
required to deliver exactly that length then EOF. The pinned SHA-256 is checked
on that same snapshot, which is then piped byte-exactly to the harness with the
case name as its only argument. The harness receives no path and no digest; it
re-decodes the superblock, group descriptor and root inode itself and checks
literal expectations (content bytes, the 1500-byte pattern, the empty file, the
two refusals `NotRegular`, `NotFound`, `BadName`, and `BufferTooSmall` leaving
its buffer untouched). `witness.py` additionally pins refusal self-tests:
absent path, directory, unwritten FIFO, short and long sources, a content-byte
mutation (denied by digest, and independently refused by the harness), a
superblock-magic mutation (same), the harness's own length bound, and the other
pinned image presented under the wrong case.

A successful witness run prints, for each case, the admitted length and digest
and the harness line, then the self-test lines, for example:

```
witness: 1k ok: hello=15 two=1500 empt=0; root dir 1024 bytes, 1 extents, depth 0
witness: htree ok: hello + item-00/40/79 read from a 5120 byte, depth 1 extent tree, five block root directory
```

## Grounded versus synthetic

The host suite (`tests/ext4_read.rs`, 72 tests) builds every image in memory,
byte by byte, from the public on-disk layout. Its synthetic geometry (160
blocks, 32 inodes, inode table at block 3, different inode numbers) is unlike the
witness images, so a pass cannot be an accident of one layout. It needs no
external bytes.

| Exercised by the real images | Exercised only synthetically |
| --- | --- |
| 1024-byte blocks, 128-byte inodes, 32-byte descriptors | 2048/4096-byte blocks; 256-byte inodes |
| one-block regular file | depth-1 extent tree on a regular file |
| two-block file with partial last block | multi-run maps (three and more runs) |
| empty file (zero extents) | 17-span refusal at the `MAX_SPANS` bound |
| fast symlink and subdirectory refused | deleted-slot entries and duplicate names |
| 83-entry, five-block root directory | 255-byte names and name-length damage |
| real depth-1 root extent tree through block 110 | sparse, overlapping, unordered, unwritten maps |
| `e2fsck -fn` clean, feature set from mkfs | every other error variant and geometry refusal |
| row-by-row byte checks in the harness | random single-byte mutations and all truncations |

The synthetic tests are strong evidence about the code paths, not about ext4 as
a format. Only the two pinned images are evidence that this reader was exercised
on bytes produced by a real ext4 tool.

## VFS interface requirements

What a future VFS/mount layer must supply or accept for this operation:

- **Whole-image buffer.** The caller owns one contiguous, immutable byte slice
  of the entire filesystem, at least `s_blocks_count * block_size` bytes.
  Longer slices are accepted but only the declared device is read: the view
  retains `image[..s_blocks_count * block_size]` for its whole lifetime. There
  is no block-device callback, no scatter/gather, no page cache.
- **No concurrent mutation.** The slice must not change while the call runs
  (no aliasing mutable access). This crate makes no claim about live or
  mounted filesystems, journal replay, or crash consistency; it refuses dirty
  images rather than repairing them.
- **Caller-allocated output.** The destination buffer must hold the whole file
  (up to 65536 bytes). There is no allocator here and no partial-read mode: a
  short buffer is `BufferTooSmall`, not a short read. A VFS that cannot know the
  size in advance must offer a full-size buffer or grow-and-retry.
- **One raw component.** The name is exactly one component, raw bytes, no NUL,
  no `/`, not `.`/`..`; no normalization, case folding, Unicode mapping,
  symlink following or path walk. The VFS must split paths and handle those
  semantics itself.
- **Error mapping is the caller's policy.** The crate's closed `Error` set says
  what failed. It makes no errno or VFS-error claim; mapping malformed-image
  errors to I/O errors and name errors to EINVAL/ENOENT is a VFS decision.
- **Stateless, synchronous, `&self`.** No open-file state, no caching, no
  locking requirements, no timestamps, permissions or ownership exposed. Each
  call re-reads the image bytes; repeated calls return the same result.
- **Immutable-image assumption.** Read-only operation over an image the kernel
  is not writing is the only supported use. Nothing in this crate proves the
  image is consistent beyond the checks listed above.

## Provenance and honesty

The implementation was written from the public ext4 on-disk layout
documentation and byte-level inspection of the generated images. No source code
was copied from e2fsprogs, the Linux kernel or any other GPL implementation; the
witness uses those tools as external generators and checkers only. This crate is
MIT like the rest of Keruba.

What is claimed: a closed, specified read operation over a narrow profile, 72
host tests, two pinned real images admitted by length and digest with literal
content checks, and refusal self-tests around custody.

What is not claimed: any proof, any kernel linkage, any VFS or mount, any write,
any journal or consistency recovery, any general ext4 support, any behavior of
Linux, any hardware result, and any change to the compatibility matrix or
inventory.

## Not this crate

No mount, VFS, inode object API, path walk, symlink following, permissions,
timestamps, xattrs, ACLs, directories beyond the root, non-root inodes,
indirect blocks, hash trees, journal, checksums, bigalloc, inline data,
encryption, casefold, verity, snapshots, writes, allocation, block-device
driver, interrupt handling, kernel entry or hardware. If the image is not in the
profile, the answer is a typed refusal, not a best effort.