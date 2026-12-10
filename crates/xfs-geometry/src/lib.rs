//! Offline block and allocation-group geometry from one declared XFS v5 primary superblock.
//!
//! This crate decodes exactly one thing: the primary superblock sector at byte 0 of an XFS v5
//! device, supplied by the caller as already-read read-only bytes. It returns checked geometry for
//! one declared fixture profile ([`PROFILE`]) and nothing else. It performs no I/O, holds no
//! descriptor, allocates nothing, and has no dependencies.
//!
//! # What the result is, and is not
//!
//! [`decode`] returns [`Decoded`], whose fields are kept deliberately separate:
//!
//! - [`Decoded::geometry`] is the only claim this crate makes: the block, allocation-group, inode,
//!   log and realtime geometry implied by the superset of checks in [`DecodeError`]. It is a claim
//!   about the supplied bytes, not about a filesystem.
//! - [`Decoded::header`] carries observed fields with no interpretation. In particular
//!   [`Header::in_progress`] is an observed byte, not a readiness or mount judgement.
//! - [`Decoded::features`] is the observed feature masks, checked only against the closed set this
//!   decoder interprets.
//! - [`Decoded::checksum`] reports the stored CRC-32C field and the CRC-32C this crate computed
//!   over the supplied sector. It is an arithmetic verdict about those bytes, not evidence of
//!   integrity, correctness or XFS compatibility.
//!
//! A caller that wants the checksum to be part of the claim passes [`ChecksumDemand::Demanded`]
//! and gets [`DecodeError::ChecksumMismatch`]; passing [`ChecksumDemand::NotDemanded`] keeps the
//! geometry result independent of the checksum. Neither choice is a mount, readiness or integrity
//! decision, and no value returned here may be treated as "this filesystem is trustworthy".
//!
//! # Format reference
//!
//! Field offsets, widths and relations are derived from the pinned upstream Linux v6.12.121 XFS
//! format description (`fs/xfs/libxfs/xfs_format.h` and friends) and the public XFS on-disk format
//! documentation; see `docs/xfs-geometry.md` in the repository for the citation list and for the
//! exact meaning and order of every check. No text or code is copied from those sources.
//!
//! # Example
//!
//! ```
//! # use xfs_geometry::{decode, ChecksumDemand, DecodeError};
//! # let sector: &[u8] = &[0u8; 512];
//! // Geometry is not contingent on the checksum unless it is demanded.
//! match decode(sector, 512 * 1024 * 1024, ChecksumDemand::NotDemanded) {
//!     Ok(decoded) => assert_eq!(decoded.geometry.block_size, 4096),
//!     Err(DecodeError::BadMagic { .. }) => {}
//!     Err(_) => {}
//! }
//! ```

#![cfg_attr(not(test), no_std)]
#![forbid(unsafe_code)]
#![deny(missing_docs)]

/// Size of the on-disk primary superblock structure in bytes (`sizeof(struct xfs_dsb)`).
///
/// The structure is smaller than the smallest sector size, so a declared sector always holds it;
/// fields past this point are padding that the checksum still covers.
pub const DSB_BYTES: usize = 264;

/// The superblock magic number, `0x58465342` (`"XFSB"`), stored big-endian at offset 0.
pub const SB_MAGIC: u32 = 0x5846_5342;

// ---------------------------------------------------------------------------------------------
// Field layout
// ---------------------------------------------------------------------------------------------

/// Byte offsets within the on-disk superblock. Derived field by field from the documented
/// `struct xfs_dsb` layout; `offsets_match_documented_layout` pins them.
mod layout {
    /// Superblock magic (`__be32`).
    pub const MAGIC: usize = 0;
    /// Logical block size in bytes (`__be32`).
    pub const BLOCKSIZE: usize = 4;
    /// Number of data blocks in the filesystem (`__be64`).
    pub const DBLOCKS: usize = 8;
    /// Number of realtime blocks (`__be64`).
    pub const RBLOCKS: usize = 16;
    /// Number of realtime extents (`__be64`).
    pub const REXTENTS: usize = 24;
    /// User-visible filesystem UUID (`uuid_t`, 16 bytes).
    pub const UUID: usize = 32;
    /// Encoded starting filesystem block of the log if internal (`__be64`; group in the high
    /// bits, block inside that group in the low `sb_agblklog`).
    pub const LOGSTART: usize = 48;
    /// Root inode number (`__be64`).
    pub const ROOTINO: usize = 56;
    /// Realtime bitmap inode number (`__be64`).
    pub const RBMINO: usize = 64;
    /// Realtime summary inode number (`__be64`).
    pub const RSUMINO: usize = 72;
    /// Realtime extent size in filesystem blocks (`__be32`).
    pub const REXTSIZE: usize = 80;
    /// Number of filesystem blocks in each allocation group (`__be32`).
    pub const AGBLOCKS: usize = 84;
    /// Number of allocation groups (`__be32`).
    pub const AGCOUNT: usize = 88;
    /// Number of realtime bitmap blocks (`__be32`).
    pub const RMBLOCKS: usize = 92;
    /// Number of filesystem blocks in the log (`__be32`).
    pub const LOGBLOCKS: usize = 96;
    /// Superblock version number (`__be16`).
    pub const VERSIONNUM: usize = 100;
    /// Volume sector size in bytes (`__be16`).
    pub const SECTSIZE: usize = 102;
    /// Inode size in bytes (`__be16`).
    pub const INODESIZE: usize = 104;
    /// Inodes per filesystem block (`__be16`).
    pub const INOPBLOCK: usize = 106;
    /// Filesystem label (`char[12]`).
    pub const FNAME: usize = 108;
    /// Length of the filesystem label field.
    pub const FNAME_LEN: usize = 12;
    /// `log2` of the block size (`__u8`).
    pub const BLOCKLOG: usize = 120;
    /// `log2` of the sector size (`__u8`).
    pub const SECTLOG: usize = 121;
    /// `log2` of the inode size (`__u8`).
    pub const INODELOG: usize = 122;
    /// `log2` of the inodes per block (`__u8`).
    pub const INOPBLOG: usize = 123;
    /// `log2` of the allocation-group size in blocks, rounded up (`__u8`).
    pub const AGBLKLOG: usize = 124;
    /// `log2` of the realtime extent count (`__u8`).
    pub const REXTSLOG: usize = 125;
    /// Non-zero while `mkfs` is in progress (`__u8`), observed only.
    pub const INPROGRESS: usize = 126;
    /// Maximum percentage of the filesystem for inode space (`__u8`).
    pub const IMAX_PCT: usize = 127;
    /// Allocated inode counter (`__be64`), observed only.
    pub const ICOUNT: usize = 128;
    /// Free inode counter (`__be64`), observed only.
    pub const IFREE: usize = 136;
    /// Free data block counter (`__be64`), observed only.
    pub const FDBLOCKS: usize = 144;
    /// Free realtime extent counter (`__be64`).
    pub const FREXTENTS: usize = 152;
    /// User quota inode (`__be64`), observed only.
    pub const UQUOTINO: usize = 160;
    /// Group quota inode (`__be64`), observed only.
    pub const GQUOTINO: usize = 168;
    /// Quota flags (`__be16`), observed only.
    pub const QFLAGS: usize = 176;
    /// Misc flags (`__u8`), observed only.
    pub const FLAGS: usize = 178;
    /// Shared version number (`__u8`).
    pub const SHARED_VN: usize = 179;
    /// Inode chunk alignment in filesystem blocks (`__be32`).
    pub const INOALIGNMT: usize = 180;
    /// Stripe or RAID unit in filesystem blocks (`__be32`).
    pub const UNIT: usize = 184;
    /// Stripe or RAID width in filesystem blocks (`__be32`).
    pub const WIDTH: usize = 188;
    /// `log2` of the directory block size in filesystem blocks (`__u8`).
    pub const DIRBLKLOG: usize = 192;
    /// `log2` of the log sector size (`__u8`).
    pub const LOGSECTLOG: usize = 193;
    /// Log sector size in bytes (`__be16`).
    pub const LOGSECTSIZE: usize = 194;
    /// Log stripe unit in bytes (`__be32`), observed only.
    pub const LOGSUNIT: usize = 196;
    /// Additional v4-era feature bits (`__be32`).
    pub const FEATURES2: usize = 200;
    /// The deliberately unused copy of the feature bits (`__be32`).
    pub const BAD_FEATURES2: usize = 204;
    /// v5 compatible feature mask (`__be32`).
    pub const FEATURES_COMPAT: usize = 208;
    /// v5 read-only-compatible feature mask (`__be32`).
    pub const FEATURES_RO_COMPAT: usize = 212;
    /// v5 incompatible feature mask (`__be32`).
    pub const FEATURES_INCOMPAT: usize = 216;
    /// v5 log-incompatible feature mask (`__be32`).
    pub const FEATURES_LOG_INCOMPAT: usize = 220;
    /// Superblock checksum (`__le32`, the only little-endian field).
    pub const CRC: usize = 224;
    /// Sparse inode chunk alignment (`__be32`).
    pub const SPINO_ALIGN: usize = 228;
    /// Project quota inode (`__be64`), observed only.
    pub const PQUOTINO: usize = 232;
    /// Last write sequence number (`__be64`), observed only.
    pub const LSN: usize = 240;
    /// Metadata UUID (`uuid_t`, 16 bytes), observed only.
    pub const META_UUID: usize = 248;

    // Compile-time relations between the fixed-size neighbours of the layout. If a future edit
    // moves one field without the other, the crate stops compiling instead of decoding the wrong
    // bytes.
    const _: () = {
        assert!(crate::DSB_BYTES == META_UUID + 16);
        assert!(FNAME + FNAME_LEN == BLOCKLOG);
    };
}

// ---------------------------------------------------------------------------------------------
// Documented limits and bit values
// ---------------------------------------------------------------------------------------------

/// Superblock version field mask: the low nibble is the filesystem format version.
const SB_VERSION_NUMBITS: u16 = 0x000f;
/// The v5 (CRC-enabled) filesystem format version.
const SB_VERSION_5: u16 = 5;
/// v5 legacy "data stripe alignment" version bit; set exactly when `sb_unit` is non-zero.
const SB_VERSION_DALIGNBIT: u16 = 0x0100;
/// v5 legacy "log sector size is valid" version bit.
const SB_VERSION_SECTORBIT: u16 = 0x0800;

/// Smallest `log2` of a block size.
const MIN_BLOCKSIZE_LOG: u8 = 9;
/// Largest `log2` of a block size.
const MAX_BLOCKSIZE_LOG: u8 = 16;
/// Smallest block size in bytes.
const MIN_BLOCKSIZE: u32 = 1 << MIN_BLOCKSIZE_LOG;
/// Largest block size in bytes.
const MAX_BLOCKSIZE: u32 = 1 << MAX_BLOCKSIZE_LOG;
/// Smallest block size a v5 superblock may declare.
const MIN_CRC_BLOCKSIZE: u32 = 1 << (MIN_BLOCKSIZE_LOG + 1);
/// Smallest `log2` of a sector size.
const MIN_SECTORSIZE_LOG: u32 = 9;
/// Largest `log2` of a sector size.
const MAX_SECTORSIZE_LOG: u32 = 15;
/// Smallest sector size in bytes.
const MIN_SECTORSIZE: u32 = 1 << MIN_SECTORSIZE_LOG;
/// Largest sector size in bytes.
const MAX_SECTORSIZE: u32 = 1 << MAX_SECTORSIZE_LOG;
/// Smallest `log2` of an inode size.
const MIN_INODE_LOG: u8 = 8;
/// Largest `log2` of an inode size.
const MAX_INODE_LOG: u8 = 11;
/// Smallest inode size in bytes.
const MIN_INODE_SIZE: u32 = 1 << MIN_INODE_LOG;
/// Largest inode size in bytes.
const MAX_INODE_SIZE: u32 = 1 << MAX_INODE_LOG;
/// Smallest allocation-group size in bytes.
const MIN_AG_BYTES: u64 = 1 << 24;
/// Largest allocation-group size in bytes.
const MAX_AG_BYTES: u64 = 1 << 40;
/// Smallest number of blocks that may follow the last full allocation group.
const MIN_AG_BLOCKS: u64 = 64;
/// Inodes per inode chunk.
const INODES_PER_CHUNK: u32 = 64;
/// Smallest realtime extent size in bytes.
const MIN_RTEXT_BYTES: u64 = 4096;
/// Largest realtime extent size in bytes.
const MAX_RTEXT_BYTES: u64 = 1 << 30;
/// Largest log length in filesystem blocks.
const MAX_LOG_BLOCKS: u64 = 1024 * 1024;
/// Largest log size in bytes.
const MAX_LOG_BYTES: u64 = (2 * 1024 * 1024 * 1024) - (10 * 1024 * 1024);

/// Read-only-compatible feature: free inode btree.
pub const FEAT_RO_COMPAT_FINOBT: u32 = 1 << 0;
/// Read-only-compatible feature: reverse mapping btree.
pub const FEAT_RO_COMPAT_RMAPBT: u32 = 1 << 1;
/// Read-only-compatible feature: reflinked files.
pub const FEAT_RO_COMPAT_REFLINK: u32 = 1 << 2;
/// Read-only-compatible feature: inode btree block counts.
pub const FEAT_RO_COMPAT_INOBTCNT: u32 = 1 << 3;
/// Incompatible feature: file type in directory entries.
pub const FEAT_INCOMPAT_FTYPE: u32 = 1 << 0;
/// Incompatible feature: sparse inode chunks.
pub const FEAT_INCOMPAT_SPINODES: u32 = 1 << 1;
/// Incompatible feature: metadata UUID differs from the user-visible UUID.
pub const FEAT_INCOMPAT_META_UUID: u32 = 1 << 2;
/// Incompatible feature: large timestamps.
pub const FEAT_INCOMPAT_BIGTIME: u32 = 1 << 3;
/// Incompatible feature: needs `xfs_repair`.
pub const FEAT_INCOMPAT_NEEDSREPAIR: u32 = 1 << 4;
/// Incompatible feature: large extent counters.
pub const FEAT_INCOMPAT_NREXT64: u32 = 1 << 5;

/// Compatible feature bits this decoder interprets: none are defined, so any set bit is rejected.
const COMPAT_SUPPORTED: u32 = 0;
/// Read-only-compatible feature bits this decoder interprets.
const RO_COMPAT_SUPPORTED: u32 = FEAT_RO_COMPAT_FINOBT
    | FEAT_RO_COMPAT_RMAPBT
    | FEAT_RO_COMPAT_REFLINK
    | FEAT_RO_COMPAT_INOBTCNT;
/// Incompatible feature bits this decoder interprets. `NEEDSREPAIR` is deliberately excluded: this
/// decoder does not interpret repair state, so a superblock carrying it is unsupported here even
/// though the format defines it.
const INCOMPAT_SUPPORTED: u32 = FEAT_INCOMPAT_FTYPE
    | FEAT_INCOMPAT_SPINODES
    | FEAT_INCOMPAT_META_UUID
    | FEAT_INCOMPAT_BIGTIME
    | FEAT_INCOMPAT_NREXT64;
/// Log-incompatible feature bits this decoder interprets: none, so any set bit is rejected.
const LOG_INCOMPAT_SUPPORTED: u32 = 0;

// ---------------------------------------------------------------------------------------------
// Input, output and errors
// ---------------------------------------------------------------------------------------------

/// Whether the caller wants the checksum to be part of the decode contract.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ChecksumDemand {
    /// Decode geometry only. The checksum is still computed and reported, but a mismatch does not
    /// fail the decode, so the geometry result never depends on it.
    NotDemanded,
    /// Require the stored checksum to match the checksum computed over the supplied sector.
    Demanded,
}

/// Which feature mask a rejected bit came from.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FeatureMask {
    /// Compatible features.
    Compat,
    /// Read-only-compatible features.
    ReadOnlyCompat,
    /// Incompatible features.
    Incompat,
    /// Log-incompatible features.
    LogIncompat,
}

/// The four v5 feature masks, as observed.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Features {
    /// Compatible feature mask.
    pub compat: u32,
    /// Read-only-compatible feature mask.
    pub read_only_compat: u32,
    /// Incompatible feature mask.
    pub incompat: u32,
    /// Log-incompatible feature mask.
    pub log_incompat: u32,
}

/// Which size computation overflowed. Only the data-device byte count can: every other product is
/// bounded by the checks that run before it, and the internal log span is checked inside an
/// allocation group, where adding a block count to a block offset cannot carry.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Field {
    /// Data device size in bytes (`dblocks * blocksize`).
    DataBytes,
}

/// A closed rejection set. Every variant carries the offending values; the order in which the
/// checks run is fixed and documented in `docs/xfs-geometry.md`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DecodeError {
    /// The supplied sector is shorter than the on-disk structure.
    TooShort {
        /// Bytes supplied.
        got: usize,
        /// Bytes needed.
        need: usize,
    },
    /// The superblock magic is not `"XFSB"`.
    BadMagic {
        /// Observed magic.
        got: u32,
    },
    /// The format version is not v5. This decoder interprets v5 only.
    UnsupportedVersion {
        /// Observed version number field.
        version_number: u16,
    },
    /// A feature bit is set that this decoder does not interpret.
    UnsupportedFeature {
        /// Which mask the bits came from.
        mask: FeatureMask,
        /// The offending bits.
        unknown: u32,
    },
    /// The duplicated v4-era feature field does not match its neighbour.
    Features2Mismatch {
        /// Observed `sb_features2`.
        features2: u32,
        /// Observed `sb_bad_features2`.
        bad_features2: u32,
    },
    /// The declared sector size is out of range, not a power of two, or disagrees with its log.
    BadSectorSize {
        /// Observed sector size in bytes.
        size: u32,
        /// Observed `log2` of the sector size.
        log: u8,
    },
    /// The supplied slice is not exactly one declared sector.
    SectorLength {
        /// Declared sector size in bytes.
        expected: u32,
        /// Bytes supplied.
        got: usize,
    },
    /// The declared block size is out of range, not a power of two, or disagrees with its log.
    BadBlockSize {
        /// Observed block size in bytes.
        size: u32,
        /// Observed `log2` of the block size.
        log: u8,
    },
    /// The declared block size is below the v5 minimum.
    BlockSizeTooSmallForV5 {
        /// Observed block size in bytes.
        size: u32,
    },
    /// The directory block size implied by `sb_dirblklog` exceeds the maximum block size.
    BadDirBlockLog {
        /// Observed `sb_dirblklog`.
        dir_block_log: u8,
        /// Observed `log2` of the block size.
        block_log: u8,
    },
    /// The declared inode size is out of range, not a power of two, or disagrees with its log.
    BadInodeSize {
        /// Observed inode size in bytes.
        size: u32,
        /// Observed `log2` of the inode size.
        log: u8,
    },
    /// `sb_inopblock` is not the number of inodes that fit in one block.
    BadInodesPerBlock {
        /// Observed inodes per block.
        value: u32,
        /// Inodes per block implied by block size and inode size.
        expected: u32,
    },
    /// The block, inode and inodes-per-block logs are inconsistent.
    BadInodeLogs {
        /// Observed `log2` of the block size.
        block_log: u8,
        /// Observed `log2` of the inode size.
        inode_log: u8,
        /// Observed `log2` of the inodes per block.
        inodes_per_block_log: u8,
    },
    /// The allocation-group size is zero or outside the documented byte range.
    BadAgBlockCount {
        /// Observed blocks per allocation group.
        ag_blocks: u32,
        /// Implied allocation-group size in bytes.
        bytes: u64,
    },
    /// `sb_agblklog` is not the rounded-up `log2` of the allocation-group size.
    BadAgBlockLog {
        /// Observed `log2` of the allocation-group size.
        log: u8,
        /// Observed blocks per allocation group.
        ag_blocks: u32,
    },
    /// The declared allocation-group count is not the count implied by data blocks and AG size.
    BadAgCount {
        /// Observed allocation-group count.
        declared: u32,
        /// Allocation-group count implied by `ceil(dblocks / agblocks)`.
        derived: u64,
    },
    /// The data block count is zero or outside the bounds implied by the AG geometry.
    BadDataBlocks {
        /// Observed data block count.
        data_blocks: u64,
        /// Smallest allowed data block count.
        min: u64,
        /// Largest allowed data block count.
        max: u64,
    },
    /// The data device the caller declared is smaller than the block range the superblock claims.
    BadDeviceLength {
        /// Declared device length in bytes.
        device_bytes: u64,
        /// Data bytes implied by `dblocks * blocksize`.
        data_bytes: u64,
    },
    /// The realtime extent size is outside the documented byte range.
    BadRealtimeExtentSize {
        /// Implied realtime extent size in bytes.
        bytes: u64,
    },
    /// The realtime fields are inconsistent with each other.
    BadRealtimeGeometry {
        /// Observed realtime blocks.
        blocks: u64,
        /// Observed realtime extents.
        extents: u64,
        /// Observed realtime bitmap blocks.
        bitmap_blocks: u32,
        /// Observed `log2` of the realtime extent count.
        extents_log: u8,
        /// Observed free realtime extents.
        free_extents: u64,
    },
    /// The shared version number is not zero.
    BadSharedVersion {
        /// Observed shared version number.
        value: u8,
    },
    /// The inode space percentage exceeds 100.
    BadImaxPct {
        /// Observed percentage.
        value: u8,
    },
    /// The data stripe alignment bit and `sb_unit` disagree, or the width is zero, narrower than
    /// the unit, not a multiple of it, or too large.
    BadStripeGeometry {
        /// Observed stripe unit in filesystem blocks.
        unit: u32,
        /// Observed stripe width in filesystem blocks.
        width: u32,
        /// Whether the DALIGN version bit was observed.
        dalign: bool,
    },
    /// The superblock declares no log at all.
    ZeroLogLength,
    /// The internal log start names an allocation group the geometry does not have.
    BadLogAg {
        /// Decoded log start.
        start: FsBlock,
        /// Observed allocation-group count.
        ag_count: u32,
    },
    /// The internal log start names a block its allocation group does not have, including the
    /// encoding slots a group that is not a power of two leaves unused.
    BadLogAgBlock {
        /// Decoded log start.
        start: FsBlock,
        /// Actual length of the named allocation group.
        ag_length: u32,
    },
    /// The whole log does not fit inside the allocation group its start names, including a group
    /// shortened as the last one.
    BadLogSpan {
        /// Decoded log start.
        start: FsBlock,
        /// Observed log length in filesystem blocks.
        blocks: u32,
        /// Actual length of the named allocation group.
        ag_length: u32,
    },
    /// The log is larger than the documented maximum.
    LogTooLarge {
        /// Observed log length in blocks.
        blocks: u32,
        /// Implied log size in bytes.
        bytes: u64,
    },
    /// The log sector size field disagrees with the version bit that makes it meaningful.
    BadLogSectorSize {
        /// Observed log sector size in bytes.
        size: u32,
        /// Observed `log2` of the log sector size.
        log: u8,
    },
    /// Sparse inode alignment is required and absent, or not a factor of the chunk alignment.
    BadSparseInodeAlignment {
        /// Observed inode chunk alignment.
        ino_align: u32,
        /// Observed sparse inode alignment.
        spino_align: u32,
        /// Alignment implied by inode size and block size.
        expected: u32,
    },
    /// Sparse inode alignment is set although sparse inodes are not enabled.
    UnexpectedSparseInodeAlignment {
        /// Observed sparse inode alignment.
        value: u32,
    },
    /// The root inode number does not land inside the declared geometry.
    BadRootInode {
        /// Observed root inode number.
        raw: u64,
        /// Allocation group it names.
        ag: u64,
        /// Block within that allocation group it names.
        ag_block: u32,
    },
    /// A size computation overflowed. Every such computation is checked; none wraps.
    ArithmeticOverflow {
        /// Which computation overflowed.
        field: Field,
    },
    /// The stored checksum differs from the checksum computed over the supplied sector, and the
    /// caller demanded the checksum.
    ChecksumMismatch {
        /// Stored checksum field.
        stored: u32,
        /// Computed checksum.
        computed: u32,
    },
}

/// A filesystem block number as XFS encodes it (`xfs_fsblock_t`): the allocation-group number in the
/// high bits and the block inside that group in the low `sb_agblklog` bits, `(agno << agblklog) |
/// agbno`. It is **not** a linear device block index: the linear block XFS addresses is derived as
/// `agno * sb_agblocks + agbno`, not returned here, and it differs from [`FsBlock::raw`] only when the
/// group size is not a power of two and `agno` is nonzero. Reporting the stored value and its split
/// keeps neither reading implicit.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct FsBlock {
    /// The encoded value, exactly as stored.
    pub raw: u64,
    /// Allocation group named by the high bits.
    pub agno: u64,
    /// Block inside that allocation group, from the low `sb_agblklog` bits.
    pub agbno: u32,
}

/// Location of one inode, decomposed with the documented inode-number layout.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct InodeLocation {
    /// The inode number as stored.
    pub raw: u64,
    /// Allocation group containing the inode.
    pub ag: u64,
    /// Block within that allocation group.
    pub ag_block: u32,
    /// Inode slot within that block.
    pub slot: u32,
}

/// Where the log lives and how large it is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum LogLocation {
    /// The log is on a separate device; the superblock carries only its size.
    External {
        /// Log length in filesystem blocks.
        blocks: u32,
        /// Log size in bytes.
        bytes: u64,
    },
    /// The log is inside the data device.
    Internal {
        /// First log block, as the encoded filesystem block number the superblock stores and as the
        /// allocation group and group-relative block it decodes to.
        start: FsBlock,
        /// Log length in filesystem blocks.
        blocks: u32,
        /// Log size in bytes.
        bytes: u64,
    },
}

impl LogLocation {
    /// Log length in filesystem blocks, whichever device holds the log.
    #[must_use]
    pub fn blocks(&self) -> u32 {
        match self {
            LogLocation::External { blocks, .. } | LogLocation::Internal { blocks, .. } => *blocks,
        }
    }

    /// Log size in bytes, whichever device holds the log.
    #[must_use]
    pub fn bytes(&self) -> u64 {
        match self {
            LogLocation::External { bytes, .. } | LogLocation::Internal { bytes, .. } => *bytes,
        }
    }
}

/// Checked realtime geometry.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct RealtimeGeometry {
    /// Realtime extent size in filesystem blocks.
    pub extent_size_blocks: u32,
    /// Realtime blocks declared.
    pub blocks: u64,
    /// Realtime extents declared.
    pub extents: u64,
}

/// The checked block, allocation-group, inode, log and realtime geometry. This is the crate's only
/// claim, and it is about the supplied bytes only.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Geometry {
    /// Logical block size in bytes.
    pub block_size: u32,
    /// `log2` of the block size.
    pub block_log: u8,
    /// Volume sector size in bytes.
    pub sector_size: u32,
    /// `log2` of the sector size.
    pub sector_log: u8,
    /// Inode size in bytes.
    pub inode_size: u32,
    /// `log2` of the inode size.
    pub inode_log: u8,
    /// Inodes per filesystem block.
    pub inodes_per_block: u32,
    /// `log2` of the inodes per filesystem block.
    pub inodes_per_block_log: u8,
    /// Filesystem blocks per allocation group.
    pub ag_blocks: u32,
    /// Allocation-group count.
    pub ag_count: u32,
    /// `log2` of the allocation-group size, rounded up.
    pub ag_block_log: u8,
    /// Total data blocks.
    pub data_blocks: u64,
    /// Data bytes implied by `data_blocks * block_size`.
    pub data_bytes: u64,
    /// Blocks in the last allocation group, which may be shorter than the others.
    pub last_ag_blocks: u32,
    /// Blocks spanned by one inode chunk (`INODES_PER_CHUNK * inode_size / block_size`).
    pub inode_chunk_blocks: u32,
    /// Declared inode chunk alignment.
    pub inode_alignment: u32,
    /// Declared sparse inode chunk alignment.
    pub sparse_inode_alignment: u32,
    /// Root inode location.
    pub root_inode: InodeLocation,
    /// Log location and size.
    pub log: LogLocation,
    /// Realtime geometry.
    pub realtime: RealtimeGeometry,
    /// Declared stripe unit in filesystem blocks.
    pub stripe_unit_blocks: u32,
    /// Declared stripe width in filesystem blocks.
    pub stripe_width_blocks: u32,
    /// `log2` of the directory block size in filesystem blocks.
    pub dir_block_log: u8,
    /// Declared log sector size in bytes, or zero when the version bit makes it meaningless.
    pub log_sector_size: u32,
    /// Length of the read-only device the caller declared.
    pub device_bytes: u64,
}

impl Geometry {
    /// Length in blocks of one allocation group. The last group may be shorter; any other group is
    /// `ag_blocks` long.
    #[must_use]
    pub fn ag_length(&self, ag: u32) -> Option<u32> {
        if ag >= self.ag_count {
            None
        } else if ag + 1 == self.ag_count {
            Some(self.last_ag_blocks)
        } else {
            Some(self.ag_blocks)
        }
    }
}

/// Observed superblock fields carried without interpretation. None of these is a readiness,
/// integrity or mount judgement.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Header {
    /// Raw version number field, including the v4-era legacy bits.
    pub version_number: u16,
    /// Filesystem label, raw bytes including any padding.
    pub label: [u8; 12],
    /// User-visible filesystem UUID.
    pub uuid: [u8; 16],
    /// Metadata UUID. The kernel does not compare it here; neither does this decoder.
    pub meta_uuid: [u8; 16],
    /// Last write sequence number.
    pub lsn: u64,
    /// `sb_inprogress` as an observed byte. Not interpreted: this decoder makes no readiness claim.
    pub in_progress: u8,
    /// Maximum inode space percentage, observed after its range check.
    pub imax_pct: u8,
    /// Quota flags.
    pub qflags: u16,
    /// Misc flags.
    pub flags: u8,
    /// Shared version number, observed after its check.
    pub shared_vn: u8,
    /// Allocated inode counter.
    pub icount: u64,
    /// Free inode counter.
    pub ifree: u64,
    /// Free data block counter.
    pub free_data_blocks: u64,
    /// Free realtime extent counter.
    pub free_extents: u64,
    /// Realtime bitmap inode.
    pub rbmino: u64,
    /// Realtime summary inode.
    pub rsumino: u64,
    /// User quota inode.
    pub uquotino: u64,
    /// Group quota inode.
    pub gquotino: u64,
    /// Project quota inode.
    pub pquotino: u64,
    /// Log stripe unit in bytes.
    pub log_stripe_unit: u32,
    /// The duplicated v4-era feature field, observed after its equality check.
    pub features2: u32,
}

/// The stored and computed CRC-32C of the supplied sector. Arithmetic only: not integrity
/// evidence.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Checksum {
    /// Stored checksum field, read as the little-endian value the format uses.
    pub stored: u32,
    /// CRC-32C computed over the supplied sector with the checksum field treated as zero.
    pub computed: u32,
}

impl Checksum {
    /// Whether the stored and computed values agree.
    #[must_use]
    pub fn matches(&self) -> bool {
        self.stored == self.computed
    }
}

/// A decoded primary superblock: checked geometry plus the observed fields, features and checksum,
/// kept separate on purpose.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Decoded {
    /// Checked geometry. The crate's only claim.
    pub geometry: Geometry,
    /// Observed fields, uninterpreted.
    pub header: Header,
    /// Observed feature masks, checked against the interpreted set.
    pub features: Features,
    /// Stored and computed checksum.
    pub checksum: Checksum,
}

impl Decoded {
    /// Compare the interpreted fields with the values one declared `mkfs.xfs` command line
    /// determines: the sizes, group geometry, derived inode alignment, log length and kind,
    /// features, label and UUID. Two groups of values are deliberately **not** compared here,
    /// because no `mkfs.xfs` option pins them: where inside a group the internal log starts, and
    /// where the root inode lands. [`Decoded::matches_witness`] compares those as well.
    ///
    /// A match is not evidence that a real `mkfs.xfs` would produce these fields; it is a
    /// compare-and-record step for a run made elsewhere.
    pub fn conforms_to(&self, profile: &Profile) -> Result<(), ProfileMismatch> {
        let g = &self.geometry;
        if g.block_size != profile.block_size {
            return Err(ProfileMismatch {
                field: "block_size",
            });
        }
        if g.sector_size != profile.sector_size {
            return Err(ProfileMismatch {
                field: "sector_size",
            });
        }
        if g.inode_size != profile.inode_size {
            return Err(ProfileMismatch {
                field: "inode_size",
            });
        }
        if g.ag_blocks != profile.ag_blocks {
            return Err(ProfileMismatch { field: "ag_blocks" });
        }
        if g.ag_count != profile.ag_count {
            return Err(ProfileMismatch { field: "ag_count" });
        }
        if g.data_blocks != profile.data_blocks {
            return Err(ProfileMismatch {
                field: "data_blocks",
            });
        }
        if g.inode_chunk_blocks != profile.inode_chunk_blocks {
            return Err(ProfileMismatch {
                field: "inode_chunk_blocks",
            });
        }
        if g.inode_alignment != profile.inode_alignment {
            return Err(ProfileMismatch {
                field: "inode_alignment",
            });
        }
        if g.sparse_inode_alignment != profile.sparse_inode_alignment {
            return Err(ProfileMismatch {
                field: "sparse_inode_alignment",
            });
        }
        if !matches!(g.log, LogLocation::Internal { .. })
            || g.log.blocks() != profile.log_blocks
            || g.log.bytes() != u64::from(profile.log_blocks) * u64::from(profile.block_size)
        {
            return Err(ProfileMismatch { field: "log" });
        }
        if self.features.incompat != profile.features_incompat {
            return Err(ProfileMismatch {
                field: "features_incompat",
            });
        }
        if self.features.read_only_compat != profile.features_ro_compat {
            return Err(ProfileMismatch {
                field: "features_ro_compat",
            });
        }
        if self.header.label != profile.label {
            return Err(ProfileMismatch { field: "label" });
        }
        if self.header.uuid != profile.uuid {
            return Err(ProfileMismatch { field: "uuid" });
        }
        Ok(())
    }

    /// Compare every declared field of one declared profile, including the two placements no
    /// formatter option pins: the encoded internal log start and the root inode position. This is an
    /// equality with the declared witness, not a formatter claim; on its own it shows only that the
    /// supplied bytes describe the same geometry the witness declares.
    pub fn matches_witness(&self, profile: &Profile) -> Result<(), ProfileMismatch> {
        self.conforms_to(profile)?;
        let g = &self.geometry;
        match g.log {
            LogLocation::Internal { start, .. } if start == profile.log_start => {}
            _ => return Err(ProfileMismatch { field: "log_start" }),
        }
        if g.root_inode.ag != profile.root_inode_ag
            || g.root_inode.ag_block != profile.root_inode_ag_block
            || g.root_inode.slot != profile.root_inode_slot
        {
            return Err(ProfileMismatch {
                field: "root_inode",
            });
        }
        Ok(())
    }
}

/// One field of a [`Profile`] that a decode disagrees with.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct ProfileMismatch {
    /// Name of the first field that disagreed.
    pub field: &'static str,
}

/// A declared, fixed profile that a fixture superblock is expected to describe. The values are a
/// declaration for one explicit `mkfs.xfs` command line, not a measurement of an `mkfs.xfs` run.
///
/// The command line spells out every value it can pin, including the UUID, so a recorded comparison
/// against a real formatter run is possible without guesswork. Two placements it cannot pin are
/// declared here anyway, labelled as witness values: [`Profile::log_start`] and the root inode
/// position measured by `root_inode_*`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Profile {
    /// Short name.
    pub name: &'static str,
    /// The command line whose output this profile declares, for compare-and-record reproduction.
    pub mkfs_command: &'static str,
    /// Filesystem label.
    pub label: [u8; 12],
    /// User-visible filesystem UUID.
    pub uuid: [u8; 16],
    /// Block size in bytes.
    pub block_size: u32,
    /// Sector size in bytes.
    pub sector_size: u32,
    /// Inode size in bytes.
    pub inode_size: u32,
    /// Blocks per allocation group.
    pub ag_blocks: u32,
    /// Allocation-group count.
    pub ag_count: u32,
    /// Total data blocks.
    pub data_blocks: u64,
    /// Allocation group of the root inode.
    pub root_inode_ag: u64,
    /// Block within that allocation group of the root inode.
    pub root_inode_ag_block: u32,
    /// Slot within that block of the root inode.
    pub root_inode_slot: u32,
    /// Declared first internal log block, encoded as the format encodes it. No formatter option
    /// pins this: it is a witness value, compared only by [`Decoded::matches_witness`].
    pub log_start: FsBlock,
    /// Log length in filesystem blocks.
    pub log_blocks: u32,
    /// Blocks per inode chunk.
    pub inode_chunk_blocks: u32,
    /// Inode chunk alignment.
    pub inode_alignment: u32,
    /// Sparse inode chunk alignment.
    pub sparse_inode_alignment: u32,
    /// Incompatible feature mask.
    pub features_incompat: u32,
    /// Read-only-compatible feature mask.
    pub features_ro_compat: u32,
}

/// The one declared fixture profile: 512 MiB of data in four 128 MiB allocation groups, 4 KiB
/// blocks, 512-byte inodes, sparse inodes, an internal 10 MiB log and no realtime device.
///
/// The `mkfs.xfs` command pins the UUID, so the UUID below is what that command must produce. The
/// log start and root inode position are witness values that no option pins, and the witness keeps
/// its free-space counters at zero, so these bytes are not a copy of any real filesystem and must
/// not be presented as one. No `mkfs.xfs` artifact was available for this slice, so nothing here is
/// a measurement; see `docs/xfs-geometry.md` for the gap and how to close it.
pub const PROFILE: Profile = Profile {
    name: "xfs-v5-512m-4ag-4k-512i",
    mkfs_command: "mkfs.xfs -f -b size=4096 -s size=512 -i size=512,sparse=1 -d agcount=4,size=512m \
                   -l size=10m -n ftype=1 -L keruba-geo \
                   -m crc=1,finobt=1,reflink=1,uuid=8f3a1c2b-4d5e-6f70-8192-a3b4c5d6e7f8",
    label: *b"keruba-geo\0\0",
    uuid: [
        0x8f, 0x3a, 0x1c, 0x2b, 0x4d, 0x5e, 0x6f, 0x70, 0x81, 0x92, 0xa3, 0xb4, 0xc5, 0xd6, 0xe7,
        0xf8,
    ],
    block_size: 4096,
    sector_size: 512,
    inode_size: 512,
    ag_blocks: 32768,
    ag_count: 4,
    data_blocks: 131_072,
    root_inode_ag: 0,
    root_inode_ag_block: 16,
    root_inode_slot: 0,
    log_start: FsBlock {
        raw: 8,
        agno: 0,
        agbno: 8,
    },
    log_blocks: 2560,
    inode_chunk_blocks: 8,
    inode_alignment: 8,
    sparse_inode_alignment: 1,
    features_incompat: FEAT_INCOMPAT_FTYPE | FEAT_INCOMPAT_SPINODES,
    features_ro_compat: FEAT_RO_COMPAT_FINOBT | FEAT_RO_COMPAT_REFLINK,
};

// ---------------------------------------------------------------------------------------------
// Field readers and helpers
// ---------------------------------------------------------------------------------------------

struct Fields<'a> {
    bytes: &'a [u8],
}

impl Fields<'_> {
    fn array<const N: usize>(&self, offset: usize) -> [u8; N] {
        let mut out = [0u8; N];
        out.copy_from_slice(&self.bytes[offset..offset + N]);
        out
    }

    fn u8(&self, offset: usize) -> u8 {
        self.bytes[offset]
    }

    fn u16(&self, offset: usize) -> u16 {
        u16::from_be_bytes(self.array(offset))
    }

    fn u32(&self, offset: usize) -> u32 {
        u32::from_be_bytes(self.array(offset))
    }

    fn u64(&self, offset: usize) -> u64 {
        u64::from_be_bytes(self.array(offset))
    }

    fn le32(&self, offset: usize) -> u32 {
        u32::from_le_bytes(self.array(offset))
    }
}

/// Reflected Castagnoli polynomial, the low 32 bits of `0x1EDC6F41`.
const CRC32C_POLY: u32 = 0x82f6_3b78;

/// One CRC-32C update in the reflected, bit-at-a-time form: no table, no allocation.
fn crc32c_update(mut crc: u32, data: &[u8]) -> u32 {
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (CRC32C_POLY & mask);
        }
    }
    crc
}

/// CRC-32C of `data`: seed all ones, final complement. This is the value XFS stores, little-endian.
/// The decoder itself only needs the sector form below; this whole-buffer form is used by the
/// checksum tests and by readers who want it.
#[cfg(test)]
fn crc32c(data: &[u8]) -> u32 {
    !crc32c_update(u32::MAX, data)
}

/// CRC-32C over the whole sector with the four checksum bytes treated as zero, exactly as the
/// documented checksum rule describes.
fn sector_crc32c(sector: &[u8]) -> u32 {
    let mut crc = crc32c_update(u32::MAX, &sector[..layout::CRC]);
    crc = crc32c_update(crc, &[0u8; 4]);
    !crc32c_update(crc, &sector[layout::CRC + 4..])
}

fn highbit32(value: u32) -> u32 {
    31 - value.leading_zeros()
}

/// Mask of the low `bits` bits. Every caller passes a log field that was range-checked to at most
/// 32, so the shift cannot overflow.
fn low_mask(bits: u8) -> u64 {
    (1u64 << u32::from(bits)) - 1
}

/// Split an encoded filesystem block number into the allocation group in its high bits and the
/// group-relative block in its low `sb_agblklog` bits.
fn decode_fsblock(raw: u64, ag_block_log: u8) -> FsBlock {
    FsBlock {
        raw,
        agno: raw >> u32::from(ag_block_log),
        agbno: (raw & low_mask(ag_block_log)) as u32,
    }
}

fn highbit64(value: u64) -> u64 {
    u64::from(63 - value.leading_zeros())
}

/// `log2` of a block count, rounded up. Zero maps to zero.
fn ag_block_log_of(ag_blocks: u32) -> u32 {
    if ag_blocks <= 1 {
        0
    } else {
        highbit32(ag_blocks - 1) + 1
    }
}

fn power_of_two(size: u32, log: u8) -> bool {
    1u32.checked_shl(u32::from(log)) == Some(size)
}

// ---------------------------------------------------------------------------------------------
// Decode
// ---------------------------------------------------------------------------------------------

/// Decode one declared XFS v5 primary superblock sector into checked geometry.
///
/// `sector` must be exactly `sb_sectsize` bytes: the read-only primary superblock sector that
/// begins at byte 0 of the device. `device_bytes` is the declared length of that read-only device.
/// `demand` selects whether a checksum mismatch is a rejection.
///
/// # Errors
///
/// Returns the first failure from the fixed check order documented in `docs/xfs-geometry.md`.
/// Success means only that the declared bytes are internally consistent under those checks.
pub fn decode(
    sector: &[u8],
    device_bytes: u64,
    demand: ChecksumDemand,
) -> Result<Decoded, DecodeError> {
    if sector.len() < DSB_BYTES {
        return Err(DecodeError::TooShort {
            got: sector.len(),
            need: DSB_BYTES,
        });
    }
    let fields = Fields { bytes: sector };

    let magic = fields.u32(layout::MAGIC);
    if magic != SB_MAGIC {
        return Err(DecodeError::BadMagic { got: magic });
    }

    let version_number = fields.u16(layout::VERSIONNUM);
    if version_number & SB_VERSION_NUMBITS != SB_VERSION_5 {
        return Err(DecodeError::UnsupportedVersion { version_number });
    }

    let features = Features {
        compat: fields.u32(layout::FEATURES_COMPAT),
        read_only_compat: fields.u32(layout::FEATURES_RO_COMPAT),
        incompat: fields.u32(layout::FEATURES_INCOMPAT),
        log_incompat: fields.u32(layout::FEATURES_LOG_INCOMPAT),
    };
    for (mask, observed, supported) in [
        (FeatureMask::Compat, features.compat, COMPAT_SUPPORTED),
        (
            FeatureMask::ReadOnlyCompat,
            features.read_only_compat,
            RO_COMPAT_SUPPORTED,
        ),
        (FeatureMask::Incompat, features.incompat, INCOMPAT_SUPPORTED),
        (
            FeatureMask::LogIncompat,
            features.log_incompat,
            LOG_INCOMPAT_SUPPORTED,
        ),
    ] {
        let unknown = observed & !supported;
        if unknown != 0 {
            return Err(DecodeError::UnsupportedFeature { mask, unknown });
        }
    }

    let features2 = fields.u32(layout::FEATURES2);
    let bad_features2 = fields.u32(layout::BAD_FEATURES2);
    if features2 != bad_features2 {
        return Err(DecodeError::Features2Mismatch {
            features2,
            bad_features2,
        });
    }

    // Sector size.
    let sector_size = u32::from(fields.u16(layout::SECTSIZE));
    let sector_log = fields.u8(layout::SECTLOG);
    if !(MIN_SECTORSIZE..=MAX_SECTORSIZE).contains(&sector_size)
        || u32::from(sector_log) < MIN_SECTORSIZE_LOG
        || u32::from(sector_log) > MAX_SECTORSIZE_LOG
        || !power_of_two(sector_size, sector_log)
    {
        return Err(DecodeError::BadSectorSize {
            size: sector_size,
            log: sector_log,
        });
    }
    if sector.len() != sector_size as usize {
        return Err(DecodeError::SectorLength {
            expected: sector_size,
            got: sector.len(),
        });
    }

    // Block size.
    let block_size = fields.u32(layout::BLOCKSIZE);
    let block_log = fields.u8(layout::BLOCKLOG);
    if !(MIN_BLOCKSIZE..=MAX_BLOCKSIZE).contains(&block_size)
        || block_log < MIN_BLOCKSIZE_LOG
        || block_log > MAX_BLOCKSIZE_LOG
        || !power_of_two(block_size, block_log)
    {
        return Err(DecodeError::BadBlockSize {
            size: block_size,
            log: block_log,
        });
    }
    if block_size < MIN_CRC_BLOCKSIZE {
        return Err(DecodeError::BlockSizeTooSmallForV5 { size: block_size });
    }

    // Directory block size, which may exceed the logical block size but not the maximum.
    let dir_block_log = fields.u8(layout::DIRBLKLOG);
    if u32::from(dir_block_log) + u32::from(block_log) > u32::from(MAX_BLOCKSIZE_LOG) {
        return Err(DecodeError::BadDirBlockLog {
            dir_block_log,
            block_log,
        });
    }

    // Inode size and inodes per block.
    let inode_size = u32::from(fields.u16(layout::INODESIZE));
    let inode_log = fields.u8(layout::INODELOG);
    if !(MIN_INODE_SIZE..=MAX_INODE_SIZE).contains(&inode_size)
        || inode_log < MIN_INODE_LOG
        || inode_log > MAX_INODE_LOG
        || !power_of_two(inode_size, inode_log)
    {
        return Err(DecodeError::BadInodeSize {
            size: inode_size,
            log: inode_log,
        });
    }
    let inodes_per_block = u32::from(fields.u16(layout::INOPBLOCK));
    let inodes_per_block_log = fields.u8(layout::INOPBLOG);
    let expected_inodes_per_block = block_size.div_ceil(inode_size);
    if inodes_per_block != expected_inodes_per_block {
        return Err(DecodeError::BadInodesPerBlock {
            value: inodes_per_block,
            expected: expected_inodes_per_block,
        });
    }
    if inode_log > block_log || block_log - inode_log != inodes_per_block_log {
        return Err(DecodeError::BadInodeLogs {
            block_log,
            inode_log,
            inodes_per_block_log,
        });
    }

    // Allocation-group size and its rounded-up log.
    let ag_blocks = fields.u32(layout::AGBLOCKS);
    let ag_bytes = u64::from(ag_blocks) * u64::from(block_size);
    if ag_blocks == 0 || !(MIN_AG_BYTES..=MAX_AG_BYTES).contains(&ag_bytes) {
        return Err(DecodeError::BadAgBlockCount {
            ag_blocks,
            bytes: ag_bytes,
        });
    }
    let ag_block_log = fields.u8(layout::AGBLKLOG);
    let expected_ag_block_log = ag_block_log_of(ag_blocks);
    if u32::from(ag_block_log) != expected_ag_block_log {
        return Err(DecodeError::BadAgBlockLog {
            log: ag_block_log,
            ag_blocks,
        });
    }

    // Data blocks and allocation-group count.
    let ag_count = fields.u32(layout::AGCOUNT);
    let data_blocks = fields.u64(layout::DBLOCKS);
    let ag_blocks64 = u64::from(ag_blocks);
    let quotient = data_blocks / ag_blocks64;
    let remainder = data_blocks % ag_blocks64;
    let derived_ag_count = quotient + u64::from(remainder != 0);
    if ag_count == 0 || derived_ag_count != u64::from(ag_count) {
        return Err(DecodeError::BadAgCount {
            declared: ag_count,
            derived: derived_ag_count,
        });
    }
    let max_data_blocks = u64::from(ag_count) * ag_blocks64;
    let min_data_blocks = u64::from(ag_count - 1) * ag_blocks64 + MIN_AG_BLOCKS;
    if data_blocks < min_data_blocks || data_blocks > max_data_blocks {
        return Err(DecodeError::BadDataBlocks {
            data_blocks,
            min: min_data_blocks,
            max: max_data_blocks,
        });
    }
    let data_bytes =
        data_blocks
            .checked_mul(u64::from(block_size))
            .ok_or(DecodeError::ArithmeticOverflow {
                field: Field::DataBytes,
            })?;
    let last_ag_blocks = data_blocks - u64::from(ag_count - 1) * ag_blocks64;
    let last_ag_blocks = u32::try_from(last_ag_blocks).map_err(|_| DecodeError::BadAgCount {
        declared: ag_count,
        derived: derived_ag_count,
    })?;
    if data_bytes > device_bytes {
        return Err(DecodeError::BadDeviceLength {
            device_bytes,
            data_bytes,
        });
    }

    // Realtime geometry.
    let rext_size_blocks = fields.u32(layout::REXTSIZE);
    let rext_bytes = u64::from(rext_size_blocks) * u64::from(block_size);
    if !(MIN_RTEXT_BYTES..=MAX_RTEXT_BYTES).contains(&rext_bytes) {
        return Err(DecodeError::BadRealtimeExtentSize { bytes: rext_bytes });
    }
    let rt_blocks = fields.u64(layout::RBLOCKS);
    let rt_extents = fields.u64(layout::REXTENTS);
    let rt_bitmap_blocks = fields.u32(layout::RMBLOCKS);
    let rt_extents_log = fields.u8(layout::REXTSLOG);
    let free_extents = fields.u64(layout::FREXTENTS);
    let rt_geometry_bad = |bad: bool| -> Result<(), DecodeError> {
        if bad {
            Err(DecodeError::BadRealtimeGeometry {
                blocks: rt_blocks,
                extents: rt_extents,
                bitmap_blocks: rt_bitmap_blocks,
                extents_log: rt_extents_log,
                free_extents,
            })
        } else {
            Ok(())
        }
    };
    if rt_blocks == 0 {
        rt_geometry_bad(
            rt_extents != 0 || rt_bitmap_blocks != 0 || rt_extents_log != 0 || free_extents != 0,
        )?;
    } else {
        let expected_extents = rt_blocks / u64::from(rext_size_blocks);
        let expected_extents_log = if rt_extents == 0 {
            0
        } else {
            highbit64(rt_extents)
        };
        let expected_bitmap_blocks = rt_extents.div_ceil(u64::from(8 * block_size));
        rt_geometry_bad(
            rt_extents == 0
                || rt_extents != expected_extents
                || u64::from(rt_extents_log) != expected_extents_log
                || u64::from(rt_bitmap_blocks) != expected_bitmap_blocks,
        )?;
    }

    // Shared version, inode space percentage and stripe alignment.
    let shared_vn = fields.u8(layout::SHARED_VN);
    if shared_vn != 0 {
        return Err(DecodeError::BadSharedVersion { value: shared_vn });
    }
    let imax_pct = fields.u8(layout::IMAX_PCT);
    if imax_pct > 100 {
        return Err(DecodeError::BadImaxPct { value: imax_pct });
    }
    let stripe_unit = fields.u32(layout::UNIT);
    let stripe_width = fields.u32(layout::WIDTH);
    let dalign = version_number & SB_VERSION_DALIGNBIT != 0;
    let stripe_bad = if stripe_unit == 0 {
        // No unit means no width, and the version bit that announces the unit must be clear.
        stripe_width != 0 || dalign
    } else {
        // A unit requires the version bit, a width that is a positive multiple of the unit, and a
        // stripe width that still fits the documented range.
        stripe_width == 0
            || !dalign
            || stripe_width < stripe_unit
            || stripe_width % stripe_unit != 0
            || u64::from(stripe_width) * u64::from(block_size) > i32::MAX as u64
    };
    if stripe_bad {
        return Err(DecodeError::BadStripeGeometry {
            unit: stripe_unit,
            width: stripe_width,
            dalign,
        });
    }

    // Sparse inode alignment.
    let inode_chunk_blocks = INODES_PER_CHUNK * inode_size / block_size;
    let inode_alignment = fields.u32(layout::INOALIGNMT);
    let sparse_inode_alignment = fields.u32(layout::SPINO_ALIGN);
    let sparse = features.incompat & FEAT_INCOMPAT_SPINODES != 0;
    if sparse {
        let align_bad = inode_alignment != inode_chunk_blocks
            || (sparse_inode_alignment != 0
                && (sparse_inode_alignment > inode_alignment
                    || inode_alignment % sparse_inode_alignment != 0));
        if align_bad {
            return Err(DecodeError::BadSparseInodeAlignment {
                ino_align: inode_alignment,
                spino_align: sparse_inode_alignment,
                expected: inode_chunk_blocks,
            });
        }
    } else if sparse_inode_alignment != 0 {
        return Err(DecodeError::UnexpectedSparseInodeAlignment {
            value: sparse_inode_alignment,
        });
    }

    // Log placement, size and sector size. `sb_logstart` is an encoded filesystem block number, so
    // it is split into its allocation group and a block inside that group before the span is checked
    // against that group's actual length; the raw value is not a linear device block index.
    let log_start_raw = fields.u64(layout::LOGSTART);
    let log_blocks = fields.u32(layout::LOGBLOCKS);
    if log_blocks == 0 {
        return Err(DecodeError::ZeroLogLength);
    }
    let log_bytes = u64::from(log_blocks) * u64::from(block_size);
    if u64::from(log_blocks) > MAX_LOG_BLOCKS || log_bytes > MAX_LOG_BYTES {
        return Err(DecodeError::LogTooLarge {
            blocks: log_blocks,
            bytes: log_bytes,
        });
    }
    let log = if log_start_raw == 0 {
        LogLocation::External {
            blocks: log_blocks,
            bytes: log_bytes,
        }
    } else {
        let log_start = decode_fsblock(log_start_raw, ag_block_log);
        if log_start.agno >= u64::from(ag_count) {
            return Err(DecodeError::BadLogAg {
                start: log_start,
                ag_count,
            });
        }
        // `agno` is below `ag_count`, which is a `u32`, so this conversion cannot truncate.
        let log_ag = log_start.agno as u32;
        let log_ag_length = if log_ag + 1 == ag_count {
            last_ag_blocks
        } else {
            ag_blocks
        };
        if log_start.agbno >= log_ag_length {
            return Err(DecodeError::BadLogAgBlock {
                start: log_start,
                ag_length: log_ag_length,
            });
        }
        // The whole log must stay inside the group its start names, which is what the kernel's
        // extent verifier requires of any block range; the sum cannot carry out of the low bits
        // because both ends are checked against one group length.
        if u64::from(log_start.agbno) + u64::from(log_blocks) > u64::from(log_ag_length) {
            return Err(DecodeError::BadLogSpan {
                start: log_start,
                blocks: log_blocks,
                ag_length: log_ag_length,
            });
        }
        LogLocation::Internal {
            start: log_start,
            blocks: log_blocks,
            bytes: log_bytes,
        }
    };
    let log_sector_size = u32::from(fields.u16(layout::LOGSECTSIZE));
    let log_sector_log = fields.u8(layout::LOGSECTLOG);
    if version_number & SB_VERSION_SECTORBIT != 0 {
        if u32::from(log_sector_log) > 15 || !power_of_two(log_sector_size, log_sector_log) {
            return Err(DecodeError::BadLogSectorSize {
                size: log_sector_size,
                log: log_sector_log,
            });
        }
    } else if log_sector_size != 0 || log_sector_log != 0 {
        return Err(DecodeError::BadLogSectorSize {
            size: log_sector_size,
            log: log_sector_log,
        });
    }

    // Root inode, decomposed with the documented layout and range-checked.
    let root_inode_raw = fields.u64(layout::ROOTINO);
    let inodes_per_block_mask = low_mask(inodes_per_block_log);
    let ag_block_mask = low_mask(ag_block_log);
    let ag = root_inode_raw >> (u32::from(ag_block_log) + u32::from(inodes_per_block_log));
    let ag_block = ((root_inode_raw >> u32::from(inodes_per_block_log)) & ag_block_mask) as u32;
    let slot = (root_inode_raw & inodes_per_block_mask) as u32;
    let ag_length = if ag >= u64::from(ag_count) {
        0
    } else if ag + 1 == u64::from(ag_count) {
        last_ag_blocks
    } else {
        ag_blocks
    };
    if ag >= u64::from(ag_count) || ag_block >= ag_length || slot >= inodes_per_block {
        return Err(DecodeError::BadRootInode {
            raw: root_inode_raw,
            ag,
            ag_block,
        });
    }
    let root_inode = InodeLocation {
        raw: root_inode_raw,
        ag,
        ag_block,
        slot,
    };

    // Checksum, computed always and required only when demanded.
    let checksum = Checksum {
        stored: fields.le32(layout::CRC),
        computed: sector_crc32c(sector),
    };
    if demand == ChecksumDemand::Demanded && !checksum.matches() {
        return Err(DecodeError::ChecksumMismatch {
            stored: checksum.stored,
            computed: checksum.computed,
        });
    }

    let geometry = Geometry {
        block_size,
        block_log,
        sector_size,
        sector_log,
        inode_size,
        inode_log,
        inodes_per_block,
        inodes_per_block_log,
        ag_blocks,
        ag_count,
        ag_block_log,
        data_blocks,
        data_bytes,
        last_ag_blocks,
        inode_chunk_blocks,
        inode_alignment,
        sparse_inode_alignment,
        root_inode,
        log,
        realtime: RealtimeGeometry {
            extent_size_blocks: rext_size_blocks,
            blocks: rt_blocks,
            extents: rt_extents,
        },
        stripe_unit_blocks: stripe_unit,
        stripe_width_blocks: stripe_width,
        dir_block_log,
        log_sector_size,
        device_bytes,
    };
    let header = Header {
        version_number,
        label: fields.array(layout::FNAME),
        uuid: fields.array(layout::UUID),
        meta_uuid: fields.array(layout::META_UUID),
        lsn: fields.u64(layout::LSN),
        in_progress: fields.u8(layout::INPROGRESS),
        imax_pct,
        qflags: fields.u16(layout::QFLAGS),
        flags: fields.u8(layout::FLAGS),
        shared_vn,
        icount: fields.u64(layout::ICOUNT),
        ifree: fields.u64(layout::IFREE),
        free_data_blocks: fields.u64(layout::FDBLOCKS),
        free_extents,
        rbmino: fields.u64(layout::RBMINO),
        rsumino: fields.u64(layout::RSUMINO),
        uquotino: fields.u64(layout::UQUOTINO),
        gquotino: fields.u64(layout::GQUOTINO),
        pquotino: fields.u64(layout::PQUOTINO),
        log_stripe_unit: fields.u32(layout::LOGSUNIT),
        features2,
    };
    Ok(Decoded {
        geometry,
        header,
        features,
        checksum,
    })
}

#[cfg(test)]
mod tests;
