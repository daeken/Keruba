//! Host tests for the offline primary-superblock geometry decoder.
//!
//! These are examples over the checked-in declared witness and hand-mutated copies of it. They are
//! not proofs, and the witness is not an `mkfs.xfs` artifact (see `fixture/PROVENANCE.md`).

use super::*;

/// Declared device length for the fixture profile: exactly `data_blocks * block_size`.
const DEVICE_BYTES: u64 = 512 * 1024 * 1024;

/// The checked-in declared-profile witness: 512 bytes, the primary superblock sector.
const SECTOR: &[u8; 512] = include_bytes!("../fixture/primary-sb-v5.bin");

fn patched(patches: &[(usize, &[u8])]) -> [u8; 512] {
    let mut sector = *SECTOR;
    for (offset, bytes) in patches {
        sector[*offset..*offset + bytes.len()].copy_from_slice(bytes);
    }
    sector
}

fn decode_ok(sector: &[u8]) -> Decoded {
    match decode(sector, DEVICE_BYTES, ChecksumDemand::Demanded) {
        Ok(decoded) => decoded,
        other => panic!("expected a clean decode, got {other:?}"),
    }
}

fn decode_err(sector: &[u8]) -> DecodeError {
    match decode(sector, DEVICE_BYTES, ChecksumDemand::Demanded) {
        Ok(decoded) => panic!("expected a rejection, decoded {decoded:?}"),
        Err(error) => error,
    }
}

// ---------------------------------------------------------------------------------------------
// Layout
// ---------------------------------------------------------------------------------------------

#[test]
fn offsets_match_documented_layout() {
    assert_eq!(layout::MAGIC, 0);
    assert_eq!(layout::BLOCKSIZE, 4);
    assert_eq!(layout::DBLOCKS, 8);
    assert_eq!(layout::RBLOCKS, 16);
    assert_eq!(layout::REXTENTS, 24);
    assert_eq!(layout::UUID, 32);
    assert_eq!(layout::LOGSTART, 48);
    assert_eq!(layout::ROOTINO, 56);
    assert_eq!(layout::RBMINO, 64);
    assert_eq!(layout::RSUMINO, 72);
    assert_eq!(layout::REXTSIZE, 80);
    assert_eq!(layout::AGBLOCKS, 84);
    assert_eq!(layout::AGCOUNT, 88);
    assert_eq!(layout::RMBLOCKS, 92);
    assert_eq!(layout::LOGBLOCKS, 96);
    assert_eq!(layout::VERSIONNUM, 100);
    assert_eq!(layout::SECTSIZE, 102);
    assert_eq!(layout::INODESIZE, 104);
    assert_eq!(layout::INOPBLOCK, 106);
    assert_eq!(layout::FNAME, 108);
    assert_eq!(layout::FNAME_LEN, 12);
    assert_eq!(layout::BLOCKLOG, 120);
    assert_eq!(layout::SECTLOG, 121);
    assert_eq!(layout::INODELOG, 122);
    assert_eq!(layout::INOPBLOG, 123);
    assert_eq!(layout::AGBLKLOG, 124);
    assert_eq!(layout::REXTSLOG, 125);
    assert_eq!(layout::INPROGRESS, 126);
    assert_eq!(layout::IMAX_PCT, 127);
    assert_eq!(layout::ICOUNT, 128);
    assert_eq!(layout::IFREE, 136);
    assert_eq!(layout::FDBLOCKS, 144);
    assert_eq!(layout::FREXTENTS, 152);
    assert_eq!(layout::UQUOTINO, 160);
    assert_eq!(layout::GQUOTINO, 168);
    assert_eq!(layout::QFLAGS, 176);
    assert_eq!(layout::FLAGS, 178);
    assert_eq!(layout::SHARED_VN, 179);
    assert_eq!(layout::INOALIGNMT, 180);
    assert_eq!(layout::UNIT, 184);
    assert_eq!(layout::WIDTH, 188);
    assert_eq!(layout::DIRBLKLOG, 192);
    assert_eq!(layout::LOGSECTLOG, 193);
    assert_eq!(layout::LOGSECTSIZE, 194);
    assert_eq!(layout::LOGSUNIT, 196);
    assert_eq!(layout::FEATURES2, 200);
    assert_eq!(layout::BAD_FEATURES2, 204);
    assert_eq!(layout::FEATURES_COMPAT, 208);
    assert_eq!(layout::FEATURES_RO_COMPAT, 212);
    assert_eq!(layout::FEATURES_INCOMPAT, 216);
    assert_eq!(layout::FEATURES_LOG_INCOMPAT, 220);
    assert_eq!(layout::CRC, 224);
    assert_eq!(layout::SPINO_ALIGN, 228);
    assert_eq!(layout::PQUOTINO, 232);
    assert_eq!(layout::LSN, 240);
    assert_eq!(layout::META_UUID, 248);
    assert_eq!(layout::META_UUID + 16, DSB_BYTES);
    assert_eq!(DSB_BYTES, 264);
}

// ---------------------------------------------------------------------------------------------
// CRC-32C
// ---------------------------------------------------------------------------------------------

#[test]
fn crc32c_published_check_value() {
    // The standard CRC-32C check value for "123456789".
    assert_eq!(crc32c(b"123456789"), 0xE306_9283);
    assert_eq!(crc32c(b""), 0);
}

#[test]
fn crc32c_chain_is_order_preserving() {
    // A CRC that chained wrongly would still match the fixture if the generator shared the bug;
    // this pins the update/format split independently of either.
    let one_pass = crc32c(b"xfs geometry");
    let chained = !crc32c_update(crc32c_update(u32::MAX, b"xfs "), b"geometry");
    assert_eq!(one_pass, chained);
    // `sector_crc32c` must be the plain CRC-32C of the sector with its own field zeroed.
    let mut zeroed = *SECTOR;
    zeroed[layout::CRC..layout::CRC + 4].copy_from_slice(&[0, 0, 0, 0]);
    assert_eq!(sector_crc32c(SECTOR), crc32c(&zeroed));
    assert_ne!(sector_crc32c(SECTOR), crc32c(SECTOR));
}

// ---------------------------------------------------------------------------------------------
// Positive: the declared profile
// ---------------------------------------------------------------------------------------------

#[test]
fn fixture_decodes_to_exact_declared_profile() {
    let decoded = decode_ok(SECTOR);
    assert_eq!(decoded.conforms_to(&PROFILE), Ok(()));
    assert_eq!(
        decoded.geometry,
        Geometry {
            block_size: 4096,
            block_log: 12,
            sector_size: 512,
            sector_log: 9,
            inode_size: 512,
            inode_log: 9,
            inodes_per_block: 8,
            inodes_per_block_log: 3,
            ag_blocks: 32768,
            ag_count: 4,
            ag_block_log: 15,
            data_blocks: 131_072,
            data_bytes: 536_870_912,
            last_ag_blocks: 32768,
            inode_chunk_blocks: 8,
            inode_alignment: 8,
            sparse_inode_alignment: 1,
            root_inode: InodeLocation {
                raw: 128,
                ag: 0,
                ag_block: 16,
                slot: 0,
            },
            log: LogLocation::Internal {
                start_block: 8,
                blocks: 2560,
                bytes: 10_485_760,
            },
            realtime: RealtimeGeometry {
                extent_size_blocks: 1,
                blocks: 0,
                extents: 0,
            },
            stripe_unit_blocks: 0,
            stripe_width_blocks: 0,
            dir_block_log: 0,
            log_sector_size: 0,
            device_bytes: DEVICE_BYTES,
        }
    );
}

#[test]
fn fixture_checksum_is_computed_and_matches() {
    let decoded = decode_ok(SECTOR);
    assert_eq!(
        decoded.checksum,
        Checksum {
            stored: 0x505f_3a2d,
            computed: 0x505f_3a2d,
        }
    );
    assert!(decoded.checksum.matches());
}

#[test]
fn fixture_geometry_is_independent_of_the_checksum_demand() {
    let demanding = decode_ok(SECTOR);
    let indifferent = match decode(SECTOR, DEVICE_BYTES, ChecksumDemand::NotDemanded) {
        Ok(decoded) => decoded,
        other => panic!("expected a clean decode, got {other:?}"),
    };
    assert_eq!(demanding, indifferent);
    assert_eq!(decode(SECTOR, DEVICE_BYTES, ChecksumDemand::Demanded), Ok(demanding));
}

#[test]
fn observed_fields_are_carried_without_interpretation() {
    let decoded = decode_ok(SECTOR);
    assert_eq!(decoded.header.version_number, 0xB4A5);
    assert_eq!(decoded.header.label, *b"keruba-geo\0\0");
    assert_eq!(decoded.header.uuid, PROFILE.uuid);
    assert_eq!(decoded.header.meta_uuid, PROFILE.uuid);
    // The in-progress byte is observed only. Zero here is not a readiness claim.
    assert_eq!(decoded.header.in_progress, 0);
    assert_eq!(decoded.header.imax_pct, 25);
    assert_eq!(decoded.header.qflags, 0);
    assert_eq!(decoded.header.flags, 0);
    assert_eq!(decoded.header.shared_vn, 0);
    assert_eq!(decoded.header.icount, 0);
    assert_eq!(decoded.header.ifree, 0);
    assert_eq!(decoded.header.free_data_blocks, 0);
    assert_eq!(decoded.header.free_extents, 0);
    assert_eq!(decoded.header.rbmino, u64::MAX);
    assert_eq!(decoded.header.rsumino, u64::MAX);
    assert_eq!(decoded.header.uquotino, u64::MAX);
    assert_eq!(decoded.header.gquotino, u64::MAX);
    assert_eq!(decoded.header.pquotino, u64::MAX);
    assert_eq!(decoded.header.lsn, 0);
    assert_eq!(decoded.header.log_stripe_unit, 0);
    assert_eq!(decoded.header.features2, 0);
    assert_eq!(
        decoded.features,
        Features {
            compat: 0,
            read_only_compat: FEAT_RO_COMPAT_FINOBT | FEAT_RO_COMPAT_REFLINK,
            incompat: FEAT_INCOMPAT_FTYPE | FEAT_INCOMPAT_SPINODES,
            log_incompat: 0,
        }
    );
}

#[test]
fn ag_length_is_checked_per_group() {
    let geometry = decode_ok(SECTOR).geometry;
    assert_eq!(geometry.ag_length(0), Some(32768));
    assert_eq!(geometry.ag_length(1), Some(32768));
    assert_eq!(geometry.ag_length(2), Some(32768));
    assert_eq!(geometry.ag_length(3), Some(32768));
    assert_eq!(geometry.ag_length(4), None);
}

#[test]
fn short_last_allocation_group_is_accepted() {
    // A device one block short of four full groups: dblocks = 3 * 32768 + 32767.
    let sector = patched(&[(8, &131_071u64.to_be_bytes())]);
    let mut device = DEVICE_BYTES;
    device -= 4096;
    let decoded = match decode(&sector, device, ChecksumDemand::NotDemanded) {
        Ok(decoded) => decoded,
        other => panic!("expected a clean decode, got {other:?}"),
    };
    assert_eq!(decoded.geometry.ag_count, 4);
    assert_eq!(decoded.geometry.last_ag_blocks, 32767);
    assert_eq!(decoded.geometry.ag_length(3), Some(32767));
    assert_eq!(decoded.geometry.ag_length(2), Some(32768));
}

#[test]
fn realtime_enabled_geometry_decodes() {
    // 64 realtime blocks of one block each: 64 extents, floor(log2 64) = 6, one bitmap block.
    let sector = patched(&[
        (16, &64u64.to_be_bytes()),
        (24, &64u64.to_be_bytes()),
        (92, &1u32.to_be_bytes()),
        (125, &[6]),
    ]);
    let decoded = match decode(&sector, DEVICE_BYTES, ChecksumDemand::NotDemanded) {
        Ok(decoded) => decoded,
        other => panic!("expected a clean decode, got {other:?}"),
    };
    assert_eq!(
        decoded.geometry.realtime,
        RealtimeGeometry {
            extent_size_blocks: 1,
            blocks: 64,
            extents: 64,
        }
    );
}

#[test]
fn external_log_is_accepted_and_reported() {
    let sector = patched(&[(48, &0u64.to_be_bytes())]);
    let decoded = match decode(&sector, DEVICE_BYTES, ChecksumDemand::NotDemanded) {
        Ok(decoded) => decoded,
        other => panic!("expected a clean decode, got {other:?}"),
    };
    assert_eq!(
        decoded.geometry.log,
        LogLocation::External {
            blocks: 2560,
            bytes: 10_485_760,
        }
    );
}

#[test]
fn log_sector_size_is_accepted_when_the_version_bit_allows_it() {
    let mut version = 0xB4A5u16.to_be_bytes();
    version[0] |= 0x08; // SB_VERSION_SECTORBIT (0x0800): bit 3 of the big-endian high byte.
    let sector = patched(&[
        (100, &version),
        (193, &[9]),
        (194, &512u16.to_be_bytes()),
    ]);
    let decoded = match decode(&sector, DEVICE_BYTES, ChecksumDemand::NotDemanded) {
        Ok(decoded) => decoded,
        other => panic!("expected a clean decode, got {other:?}"),
    };
    assert_eq!(decoded.geometry.log_sector_size, 512);
}

#[test]
fn stripes_are_accepted_when_the_alignment_bit_agrees() {
    let mut version = 0xB4A5u16.to_be_bytes();
    version[0] |= 0x01; // SB_VERSION_DALIGNBIT (0x0100): bit 0 of the big-endian high byte.
    let sector = patched(&[
        (100, &version),
        (184, &16u32.to_be_bytes()),
        (188, &64u32.to_be_bytes()),
    ]);
    let decoded = match decode(&sector, DEVICE_BYTES, ChecksumDemand::NotDemanded) {
        Ok(decoded) => decoded,
        other => panic!("expected a clean decode, got {other:?}"),
    };
    assert_eq!(decoded.geometry.stripe_unit_blocks, 16);
    assert_eq!(decoded.geometry.stripe_width_blocks, 64);
}

// ---------------------------------------------------------------------------------------------
// Rejections
// ---------------------------------------------------------------------------------------------

#[test]
fn empty_and_short_sectors_are_rejected() {
    assert_eq!(
        decode(&[], DEVICE_BYTES, ChecksumDemand::NotDemanded),
        Err(DecodeError::TooShort { got: 0, need: DSB_BYTES })
    );
    assert_eq!(
        decode(&SECTOR[..DSB_BYTES - 1], DEVICE_BYTES, ChecksumDemand::NotDemanded),
        Err(DecodeError::TooShort {
            got: DSB_BYTES - 1,
            need: DSB_BYTES,
        })
    );
}

#[test]
fn sector_must_be_exactly_one_declared_sector() {
    assert_eq!(
        decode(&SECTOR[..300], DEVICE_BYTES, ChecksumDemand::NotDemanded),
        Err(DecodeError::SectorLength {
            expected: 512,
            got: 300,
        })
    );
}

#[test]
fn bad_magic_is_rejected() {
    assert_eq!(decode_err(&patched(&[(0, &[0, 0, 0, 0])])), DecodeError::BadMagic { got: 0 });
}

#[test]
fn v4_version_is_unsupported() {
    assert_eq!(
        decode_err(&patched(&[(100, &0x0004u16.to_be_bytes())])),
        DecodeError::UnsupportedVersion {
            version_number: 0x0004
        }
    );
}

#[test]
fn unknown_incompatible_feature_is_unsupported() {
    let mask = (FEAT_INCOMPAT_FTYPE | FEAT_INCOMPAT_SPINODES | FEAT_INCOMPAT_NEEDSREPAIR).to_be_bytes();
    assert_eq!(
        decode_err(&patched(&[(216, &mask)])),
        DecodeError::UnsupportedFeature {
            mask: FeatureMask::Incompat,
            unknown: FEAT_INCOMPAT_NEEDSREPAIR,
        }
    );
}

#[test]
fn unknown_read_only_compatible_feature_is_unsupported() {
    assert_eq!(
        decode_err(&patched(&[(212, &(0x10u32).to_be_bytes())])),
        DecodeError::UnsupportedFeature {
            mask: FeatureMask::ReadOnlyCompat,
            unknown: 0x10,
        }
    );
}

#[test]
fn compatible_feature_is_unsupported() {
    assert_eq!(
        decode_err(&patched(&[(208, &1u32.to_be_bytes())])),
        DecodeError::UnsupportedFeature {
            mask: FeatureMask::Compat,
            unknown: 1,
        }
    );
}

#[test]
fn log_incompatible_feature_is_unsupported() {
    assert_eq!(
        decode_err(&patched(&[(220, &1u32.to_be_bytes())])),
        DecodeError::UnsupportedFeature {
            mask: FeatureMask::LogIncompat,
            unknown: 1,
        }
    );
}

#[test]
fn features2_mismatch_is_rejected() {
    assert_eq!(
        decode_err(&patched(&[(204, &1u32.to_be_bytes())])),
        DecodeError::Features2Mismatch {
            features2: 0,
            bad_features2: 1,
        }
    );
}

#[test]
fn bad_sector_size_is_rejected() {
    assert_eq!(
        decode_err(&patched(&[(102, &1000u16.to_be_bytes())])),
        DecodeError::BadSectorSize {
            size: 1000,
            log: 9,
        }
    );
}

#[test]
fn bad_block_size_is_rejected() {
    assert_eq!(
        decode_err(&patched(&[(120, &[16])])),
        DecodeError::BadBlockSize {
            size: 4096,
            log: 16,
        }
    );
}

#[test]
fn block_size_below_the_v5_minimum_is_rejected() {
    assert_eq!(
        decode_err(&patched(&[(4, &512u32.to_be_bytes()), (120, &[9])])),
        DecodeError::BlockSizeTooSmallForV5 { size: 512 }
    );
}

#[test]
fn oversized_directory_block_is_rejected() {
    assert_eq!(
        decode_err(&patched(&[(192, &[5])])),
        DecodeError::BadDirBlockLog {
            dir_block_log: 5,
            block_log: 12,
        }
    );
}

#[test]
fn bad_inode_size_is_rejected() {
    assert_eq!(
        decode_err(&patched(&[(104, &768u16.to_be_bytes())])),
        DecodeError::BadInodeSize {
            size: 768,
            log: 9,
        }
    );
}

#[test]
fn bad_inodes_per_block_is_rejected() {
    assert_eq!(
        decode_err(&patched(&[(106, &4u16.to_be_bytes())])),
        DecodeError::BadInodesPerBlock {
            value: 4,
            expected: 8,
        }
    );
}

#[test]
fn inconsistent_inode_logs_are_rejected() {
    assert_eq!(
        decode_err(&patched(&[(123, &[2])])),
        DecodeError::BadInodeLogs {
            block_log: 12,
            inode_log: 9,
            inodes_per_block_log: 2,
        }
    );
}

#[test]
fn undersized_allocation_group_is_rejected() {
    assert_eq!(
        decode_err(&patched(&[(84, &1024u32.to_be_bytes())])),
        DecodeError::BadAgBlockCount {
            ag_blocks: 1024,
            bytes: 4_194_304,
        }
    );
}

#[test]
fn wrong_ag_block_log_is_rejected() {
    assert_eq!(
        decode_err(&patched(&[(124, &[14])])),
        DecodeError::BadAgBlockLog {
            log: 14,
            ag_blocks: 32768,
        }
    );
}

#[test]
fn ag_count_that_disagrees_with_dblocks_is_rejected() {
    // 32767 blocks per group: four groups cover 131068 blocks, so 131072 needs five groups.
    let sector = patched(&[(84, &32767u32.to_be_bytes())]);
    assert_eq!(
        decode_err(&sector),
        DecodeError::BadAgCount {
            declared: 4,
            derived: 5,
        }
    );
}

#[test]
fn data_blocks_below_the_short_group_minimum_are_rejected() {
    // Three full groups hold 98304 blocks; a fourth group must carry at least 64 more.
    assert_eq!(
        decode_err(&patched(&[(8, &98_305u64.to_be_bytes())])),
        DecodeError::BadDataBlocks {
            data_blocks: 98_305,
            min: 98_368,
            max: 131_072,
        }
    );
}

#[test]
fn zero_ag_count_is_rejected() {
    assert_eq!(
        decode_err(&patched(&[(88, &0u32.to_be_bytes())])),
        DecodeError::BadAgCount {
            declared: 0,
            derived: 4,
        }
    );
}

#[test]
fn device_shorter_than_the_claimed_block_range_is_rejected() {
    assert_eq!(
        decode(SECTOR, DEVICE_BYTES - 1, ChecksumDemand::NotDemanded),
        Err(DecodeError::BadDeviceLength {
            device_bytes: DEVICE_BYTES - 1,
            data_bytes: DEVICE_BYTES,
        })
    );
}

#[test]
fn zero_realtime_extent_size_is_rejected() {
    assert_eq!(
        decode_err(&patched(&[(80, &0u32.to_be_bytes())])),
        DecodeError::BadRealtimeExtentSize { bytes: 0 }
    );
}

#[test]
fn inconsistent_realtime_geometry_is_rejected() {
    assert_eq!(
        decode_err(&patched(&[(16, &8u64.to_be_bytes())])),
        DecodeError::BadRealtimeGeometry {
            blocks: 8,
            extents: 0,
            bitmap_blocks: 0,
            extents_log: 0,
            free_extents: 0,
        }
    );
}

#[test]
fn nonzero_shared_version_is_rejected() {
    assert_eq!(
        decode_err(&patched(&[(179, &[1])])),
        DecodeError::BadSharedVersion { value: 1 }
    );
}

#[test]
fn imax_percentage_above_100_is_rejected() {
    assert_eq!(
        decode_err(&patched(&[(127, &[101])])),
        DecodeError::BadImaxPct { value: 101 }
    );
}

#[test]
fn stripe_unit_without_the_alignment_bit_is_rejected() {
    assert_eq!(
        decode_err(&patched(&[(184, &16u32.to_be_bytes())])),
        DecodeError::BadStripeGeometry {
            unit: 16,
            width: 0,
            dalign: false,
        }
    );
}

#[test]
fn stripe_width_narrower_than_the_unit_is_rejected() {
    let mut version = 0xB4A5u16.to_be_bytes();
    version[0] |= 0x01;
    let sector = patched(&[
        (100, &version),
        (184, &16u32.to_be_bytes()),
        (188, &8u32.to_be_bytes()),
    ]);
    assert_eq!(
        decode_err(&sector),
        DecodeError::BadStripeGeometry {
            unit: 16,
            width: 8,
            dalign: true,
        }
    );
}

#[test]
fn stripe_width_not_a_multiple_of_the_unit_is_rejected() {
    let mut version = 0xB4A5u16.to_be_bytes();
    version[0] |= 0x01;
    let sector = patched(&[
        (100, &version),
        (184, &16u32.to_be_bytes()),
        (188, &24u32.to_be_bytes()),
    ]);
    assert_eq!(
        decode_err(&sector),
        DecodeError::BadStripeGeometry {
            unit: 16,
            width: 24,
            dalign: true,
        }
    );
}

#[test]
fn stripe_unit_without_a_width_is_rejected() {
    let mut version = 0xB4A5u16.to_be_bytes();
    version[0] |= 0x01;
    let sector = patched(&[(100, &version), (184, &16u32.to_be_bytes())]);
    assert_eq!(
        decode_err(&sector),
        DecodeError::BadStripeGeometry {
            unit: 16,
            width: 0,
            dalign: true,
        }
    );
}

#[test]
fn internal_log_outside_the_data_device_is_rejected() {
    assert_eq!(
        decode_err(&patched(&[(48, &131_000u64.to_be_bytes())])),
        DecodeError::BadLogSpan {
            start: 131_000,
            blocks: 2560,
        }
    );
}

#[test]
fn zero_length_log_is_rejected() {
    assert_eq!(
        decode_err(&patched(&[(96, &0u32.to_be_bytes())])),
        DecodeError::BadLogSpan {
            start: 8,
            blocks: 0,
        }
    );
}

#[test]
fn log_larger_than_the_documented_maximum_is_rejected() {
    let blocks = (1024 * 1024 + 1) as u32;
    assert_eq!(
        decode_err(&patched(&[(96, &blocks.to_be_bytes())])),
        DecodeError::LogTooLarge {
            blocks,
            bytes: 4_294_971_392,
        }
    );
}

#[test]
fn log_sector_size_without_the_version_bit_is_rejected() {
    assert_eq!(
        decode_err(&patched(&[(194, &512u16.to_be_bytes())])),
        DecodeError::BadLogSectorSize {
            size: 512,
            log: 0,
        }
    );
}

#[test]
fn log_sector_size_disagreeing_with_its_log_is_rejected() {
    let mut version = 0xB4A5u16.to_be_bytes();
    version[0] |= 0x08;
    let sector = patched(&[
        (100, &version),
        (193, &[8]),
        (194, &512u16.to_be_bytes()),
    ]);
    assert_eq!(
        decode_err(&sector),
        DecodeError::BadLogSectorSize {
            size: 512,
            log: 8,
        }
    );
}

#[test]
fn root_inode_outside_the_geometry_is_rejected() {
    let raw = 4u64 << 18; // allocation group 4 of a four-group filesystem
    assert_eq!(
        decode_err(&patched(&[(56, &raw.to_be_bytes())])),
        DecodeError::BadRootInode {
            raw,
            ag: 4,
            ag_block: 0,
        }
    );
}

#[test]
fn root_inode_block_outside_a_short_last_group_is_rejected() {
    // A last group of 100 blocks: block 200 of its allocation group does not exist.
    let dblocks = 3 * 32768u64 + 100;
    let raw = (3u64 << 18) | (200u64 << 3);
    let sector = patched(&[(8, &dblocks.to_be_bytes()), (56, &raw.to_be_bytes())]);
    assert_eq!(
        decode_err(&sector),
        DecodeError::BadRootInode {
            raw,
            ag: 3,
            ag_block: 200,
        }
    );
}

#[test]
fn sparse_inode_alignment_must_match_the_chunk_size() {
    assert_eq!(
        decode_err(&patched(&[(180, &4u32.to_be_bytes())])),
        DecodeError::BadSparseInodeAlignment {
            ino_align: 4,
            spino_align: 1,
            expected: 8,
        }
    );
}

#[test]
fn sparse_inode_alignment_must_divide_the_chunk_size() {
    assert_eq!(
        decode_err(&patched(&[(228, &3u32.to_be_bytes())])),
        DecodeError::BadSparseInodeAlignment {
            ino_align: 8,
            spino_align: 3,
            expected: 8,
        }
    );
}

#[test]
fn sparse_inode_alignment_without_sparse_inodes_is_rejected() {
    let features = (FEAT_INCOMPAT_FTYPE).to_be_bytes();
    let sector = patched(&[(216, &features), (228, &1u32.to_be_bytes())]);
    assert_eq!(
        decode_err(&sector),
        DecodeError::UnexpectedSparseInodeAlignment { value: 1 }
    );
}

#[test]
fn overflowing_data_byte_count_is_rejected() {
    // One tebibyte per group needs 2^24+1 groups before dblocks * blocksize passes 2^64.
    let ag_blocks = 1u32 << 28;
    let ag_count = (1u32 << 24) + 1;
    let dblocks = u64::from(ag_count) * u64::from(ag_blocks);
    let sector = patched(&[
        (8, &dblocks.to_be_bytes()),
        (84, &ag_blocks.to_be_bytes()),
        (88, &ag_count.to_be_bytes()),
        (124, &[28]),
    ]);
    assert_eq!(
        decode_err(&sector),
        DecodeError::ArithmeticOverflow {
            field: Field::DataBytes
        }
    );
}

#[test]
fn overflowing_log_end_is_rejected() {
    assert_eq!(
        decode_err(&patched(&[(48, &u64::MAX.to_be_bytes())])),
        DecodeError::ArithmeticOverflow {
            field: Field::LogEnd
        }
    );
}

// ---------------------------------------------------------------------------------------------
// Checksum separation
// ---------------------------------------------------------------------------------------------

#[test]
fn checksum_mismatch_is_only_a_rejection_when_demanded() {
    // Byte 33 is inside the UUID: it changes no geometry and no interpreted field.
    let sector = patched(&[(33, &[0x00])]);
    let indifferent = match decode(&sector, DEVICE_BYTES, ChecksumDemand::NotDemanded) {
        Ok(decoded) => decoded,
        other => panic!("expected geometry without the checksum, got {other:?}"),
    };
    let reference = decode_ok(SECTOR);
    assert_eq!(indifferent.geometry, reference.geometry);
    assert!(!indifferent.checksum.matches());
    assert_eq!(indifferent.checksum.stored, 0x505f_3a2d);
    assert_ne!(indifferent.checksum.computed, indifferent.checksum.stored);
    assert_eq!(
        decode(&sector, DEVICE_BYTES, ChecksumDemand::Demanded),
        Err(DecodeError::ChecksumMismatch {
            stored: indifferent.checksum.stored,
            computed: indifferent.checksum.computed,
        })
    );
}

#[test]
fn corrupted_checksum_field_is_detected_when_demanded() {
    let sector = patched(&[(224, &[0, 0, 0, 0])]);
    assert_eq!(
        decode(&sector, DEVICE_BYTES, ChecksumDemand::Demanded),
        Err(DecodeError::ChecksumMismatch {
            stored: 0,
            computed: 0x505f_3a2d,
        })
    );
    let indifferent = match decode(&sector, DEVICE_BYTES, ChecksumDemand::NotDemanded) {
        Ok(decoded) => decoded,
        other => panic!("expected geometry without the checksum, got {other:?}"),
    };
    assert_eq!(indifferent.geometry, decode_ok(SECTOR).geometry);
}

// ---------------------------------------------------------------------------------------------
// Declared-profile comparison
// ---------------------------------------------------------------------------------------------

#[test]
fn profile_mismatch_names_the_first_differing_field() {
    let decoded = decode_ok(SECTOR);
    let mut profile = PROFILE;
    profile.block_size = 1024;
    assert_eq!(
        decoded.conforms_to(&profile),
        Err(ProfileMismatch {
            field: "block_size"
        })
    );
    let mut profile = PROFILE;
    profile.label = *b"other\0\0\0\0\0\0\0";
    assert_eq!(
        decoded.conforms_to(&profile),
        Err(ProfileMismatch { field: "label" })
    );
    let mut profile = PROFILE;
    profile.log_blocks = 4096;
    assert_eq!(
        decoded.conforms_to(&profile),
        Err(ProfileMismatch { field: "log" })
    );
}

#[test]
fn the_declared_profile_names_its_formatter_command() {
    assert!(PROFILE.mkfs_command.starts_with("mkfs.xfs "), "{}", PROFILE.mkfs_command);
    assert_eq!(PROFILE.data_blocks * u64::from(PROFILE.block_size), DEVICE_BYTES);
    assert_eq!(
        PROFILE.ag_blocks * PROFILE.ag_count,
        u32::try_from(PROFILE.data_blocks).unwrap()
    );
}
// ---------------------------------------------------------------------------------------------
// Robustness over mutated bytes
// ---------------------------------------------------------------------------------------------

/// Values written over the witness to look for a field that reaches unchecked arithmetic: an empty
/// count, every log field at its maximum, a single low bit, a single high bit, and alternating
/// bytes so that both narrow and wide fields see non-trivial values.
const HOSTILE_VALUES: [u64; 6] = [
    0,
    u64::MAX,
    1,
    1 << 63,
    0xFFFF_FFFF,
    0x1010_1010_1010_1010,
];

/// Every relation the returned geometry claims, re-checked on a decode that succeeded, so an
/// accepting path cannot hand back a geometry the decoder itself would have rejected.
fn check_geometry_invariants(decoded: &Decoded, device_bytes: u64, demand: ChecksumDemand) {
    let geometry = &decoded.geometry;
    assert!(geometry.block_size.is_power_of_two());
    assert!(geometry.block_size >= MIN_CRC_BLOCKSIZE);
    assert!(geometry.sector_size.is_power_of_two());
    assert!(geometry.inode_size.is_power_of_two());
    assert!(geometry.inodes_per_block >= 1);
    assert!(geometry.ag_count >= 1);
    assert_eq!(geometry.device_bytes, device_bytes);
    assert_eq!(
        geometry.data_bytes,
        geometry.data_blocks * u64::from(geometry.block_size)
    );
    assert!(geometry.data_bytes <= device_bytes);
    assert!(geometry.last_ag_blocks >= 1);
    assert!(geometry.last_ag_blocks <= geometry.ag_blocks);
    assert!(geometry.root_inode.ag < u64::from(geometry.ag_count));
    assert!(geometry.root_inode.ag_block < geometry.ag_blocks);
    assert!(geometry.root_inode.slot < geometry.inodes_per_block);
    if decoded.features.incompat & FEAT_INCOMPAT_SPINODES != 0 {
        assert_eq!(geometry.inode_alignment, geometry.inode_chunk_blocks);
        assert!(geometry.sparse_inode_alignment <= geometry.inode_alignment);
    }
    match geometry.log {
        LogLocation::External { blocks, bytes } => {
            assert!(blocks > 0);
            assert_eq!(bytes, u64::from(blocks) * u64::from(geometry.block_size));
        }
        LogLocation::Internal {
            start_block,
            blocks,
            bytes,
        } => {
            assert!(blocks > 0);
            assert!(start_block >= 1);
            assert!(start_block + u64::from(blocks) <= geometry.data_blocks);
            assert_eq!(bytes, u64::from(blocks) * u64::from(geometry.block_size));
        }
    }
    if demand == ChecksumDemand::Demanded {
        assert!(decoded.checksum.matches());
    }
}

#[test]
fn hostile_bytes_are_rejected_or_decoded_without_trapping() {
    // A trap anywhere in `decode` fails this test through the test harness; there is deliberately
    // no `catch_unwind`, because the property under test is "no trap" and a trap must be recorded
    // as a failure rather than swallowed. Six values at every one of the 512 byte offsets, three
    // device lengths and both checksum demands: 18,432 decodes.
    let mut accepted = 0usize;
    for offset in 0..SECTOR.len() {
        for value in HOSTILE_VALUES {
            for device_bytes in [0u64, DEVICE_BYTES, u64::MAX] {
                for demand in [ChecksumDemand::NotDemanded, ChecksumDemand::Demanded] {
                    let mut sector = *SECTOR;
                    let bytes = value.to_be_bytes();
                    let taken = core::cmp::min(bytes.len(), sector.len() - offset);
                    sector[offset..offset + taken].copy_from_slice(&bytes[..taken]);
                    if let Ok(decoded) = decode(&sector, device_bytes, demand) {
                        accepted += 1;
                        check_geometry_invariants(&decoded, device_bytes, demand);
                    }
                }
            }
        }
    }
    assert!(
        accepted > 0,
        "the sweep must reach accepting paths, not only rejections"
    );
}
