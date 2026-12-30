use super::*;
use crate::ext4::{SUPER, Volume, tests::Disk};
use std::{env, fs};

#[test]
fn super_checksum_zeroes_only_its_own_word() {
    let mut header = [0x5a; SUPER_SIZE];
    let sum = checksum(!0, &header, SUPER_SUM);
    header[SUPER_SUM..SUPER_SUM + 4].copy_from_slice(&sum.to_be_bytes());
    assert_eq!(checksum(!0, &header, SUPER_SUM), sum);
    for offset in [0, SUPER_SUM - 1, SUPER_SUM + 4, SUPER_SIZE - 1] {
        header[offset] ^= 1;
        assert_ne!(checksum(!0, &header, SUPER_SUM), sum);
        header[offset] ^= 1;
    }
}

#[test]
#[ignore = "requires clean single-group mke2fs or Linux journal images"]
fn clean_internal_journals() {
    let images = env::var_os("KERUBA_EXT4_JOURNAL_IMAGES").expect("colon-separated paths");
    for path in env::split_paths(&images) {
        let mut disk = Disk::new(fs::read(&path).unwrap());
        let volume = Volume::open(&mut disk).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        let log = volume.journal.unwrap();
        assert!(log.empty());
        assert_eq!(
            volume.blocks() - volume.data_blocks(),
            get32(&disk.bytes, SUPER + 0x248)
        );
        assert!(volume.stat(&mut disk, INO).is_err());
        let first = log.runs[0].physical;
        for field in [0, 4, 12, 16, 20, 28, 32, 40, 48, 64, SUPER_SUM] {
            disk.block(first)[field + 3] ^= 1;
            assert!(Volume::open(&mut disk).is_err(), "JBD2 field at {field}");
            disk.block(first)[field + 3] ^= 1;
        }
        assert!(disk.writes.is_empty());
        assert_eq!(disk.flushes, 0);
    }
}
