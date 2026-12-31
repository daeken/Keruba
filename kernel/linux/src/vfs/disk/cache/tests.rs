use crate::{
    ext4::{
        BLOCK_SIZE,
        tests::{Disk, image},
    },
    vfs::{ENOSPC, Node, OpenOptions, ROOT, Vfs},
};
use std::vec;

const FILE_SIZE: usize = 2 * BLOCK_SIZE;
const SPARSE_AT: usize = BLOCK_SIZE + 17;
const SPARSE_DATA: &[u8] = b"sparse tail";

fn mountpoint(vfs: &mut Vfs<'_>) -> Node {
    vfs.mkdir(ROOT, b"mnt", 0o700, 0).unwrap()
}

fn seeded_disk() -> Disk {
    let mut disk = image(256);
    let mut ram = vec![0; 8 * BLOCK_SIZE];
    let mut vfs = Vfs::new(&mut ram);
    let mut staging = vec![[0; BLOCK_SIZE]; 32];
    let root = mountpoint(&mut vfs);
    vfs.mount_ext4(root, &mut disk, false).unwrap();
    let create = OpenOptions {
        write: true,
        create: true,
        exclusive: true,
        mode: 0o644,
        ..OpenOptions::default()
    };
    for (name, fill) in [(b"alpha".as_slice(), 0x31), (b"beta".as_slice(), 0x62)] {
        let node = vfs.open(root, name, create).unwrap();
        let bytes = vec![fill; FILE_SIZE];
        assert_eq!(
            vfs.write(node, 0, &bytes, false),
            Ok((FILE_SIZE, FILE_SIZE as u64))
        );
        vfs.release(node).unwrap();
    }
    let sparse = vfs.open(root, b"sparse", create).unwrap();
    assert_eq!(
        vfs.write(sparse, SPARSE_AT as u64, SPARSE_DATA, false),
        Ok((SPARSE_DATA.len(), (SPARSE_AT + SPARSE_DATA.len()) as u64))
    );
    vfs.truncate(sparse, FILE_SIZE as u64).unwrap();
    vfs.release(sparse).unwrap();
    vfs.umount_ext4(root, &mut disk, &mut staging).unwrap();
    disk.writes.clear();
    disk
}

#[test]
fn cache_reloads_clean_files_and_sparse_holes_after_eviction() {
    let mut disk = seeded_disk();
    let mut ram = vec![0; FILE_SIZE];
    let mut vfs = Vfs::new(&mut ram);
    let mut staging = vec![[0; BLOCK_SIZE]; 16];
    let root = mountpoint(&mut vfs);
    vfs.mount_ext4_cached(root, &mut disk, true).unwrap();
    for name in [b"alpha".as_slice(), b"beta", b"sparse"] {
        let node = vfs.lookup(root, name, true).unwrap();
        assert_eq!(vfs.stat(node).unwrap().size, FILE_SIZE as u64);
        assert_eq!(vfs.regular(node), Err(ENOSPC));
    }

    let alpha = vec![0x31; FILE_SIZE];
    let beta = vec![0x62; FILE_SIZE];
    let mut sparse = vec![0; FILE_SIZE];
    sparse[SPARSE_AT..SPARSE_AT + SPARSE_DATA.len()].copy_from_slice(SPARSE_DATA);
    let read = OpenOptions {
        read: true,
        ..OpenOptions::default()
    };
    let mut previous = None;
    for (name, expected) in [
        (b"alpha".as_slice(), alpha.as_slice()),
        (b"beta", beta.as_slice()),
        (b"alpha", alpha.as_slice()),
        (b"sparse", sparse.as_slice()),
        (b"beta", beta.as_slice()),
        (b"sparse", sparse.as_slice()),
    ] {
        let node = vfs.open(root, name, read).unwrap();
        vfs.cache_ext4_file(node, &mut disk).unwrap();
        if let Some(old) = previous {
            assert_eq!(vfs.regular(old), Err(ENOSPC));
        }
        assert_eq!(vfs.regular(node), Ok(expected));
        let mut sample = [0; 32];
        let offset = BLOCK_SIZE - 8;
        assert_eq!(vfs.read(node, offset as u64, &mut sample), Ok(sample.len()));
        assert_eq!(sample.as_slice(), &expected[offset..offset + sample.len()]);
        if name == b"sparse" {
            assert_eq!(vfs.blocks(node), Ok((BLOCK_SIZE / 512) as u64));
            assert_eq!(vfs.seek(node, 0, 0, 3), Ok(BLOCK_SIZE as u64)); // SEEK_DATA
            assert_eq!(vfs.seek(node, 0, 0, 4), Ok(0)); // SEEK_HOLE
        }
        vfs.release(node).unwrap();
        previous = Some(node);
    }
    vfs.umount_ext4(root, &mut disk, &mut staging).unwrap();
    assert!(disk.writes.is_empty());
}

#[cfg(feature = "server-root")]
#[test]
fn resident_index_tracks_disk_import_cache_eviction_and_direct_writes() {
    let mut disk = seeded_disk();
    let mut staging = vec![[0; BLOCK_SIZE]; 32];
    let mut small = vec![0; FILE_SIZE];
    let mut vfs = Vfs::new(&mut small);
    let root = mountpoint(&mut vfs);
    vfs.mount_ext4_cached(root, &mut disk, false).unwrap();
    assert_eq!(vfs.resident_extent_indices().count(), 0);
    let alpha = vfs.lookup(root, b"alpha", true).unwrap();
    let beta = vfs.lookup(root, b"beta", true).unwrap();
    vfs.cache_ext4_file(alpha, &mut disk).unwrap();
    assert_eq!(
        vfs.resident_extent_indices().next(),
        Some(usize::from(alpha.index))
    );
    vfs.cache_ext4_file(beta, &mut disk).unwrap();
    assert_eq!(
        vfs.resident_extent_indices().collect::<std::vec::Vec<_>>(),
        vec![usize::from(beta.index)]
    );
    assert!(vfs.ext4_unloaded(alpha));
    vfs.write_ext4_range(beta, 0, b"updated", &mut disk, &mut staging)
        .unwrap();
    assert!(vfs.ext4_unloaded(beta));
    assert_eq!(vfs.resident_extent_indices().count(), 0);
    vfs.umount_ext4(root, &mut disk, &mut staging).unwrap();

    let mut large = vec![0; 3 * FILE_SIZE];
    let mut vfs = Vfs::new(&mut large);
    let root = mountpoint(&mut vfs);
    vfs.mount_ext4(root, &mut disk, true).unwrap();
    assert_eq!(vfs.resident_extent_indices().count(), 3);
    let beta = vfs.lookup(root, b"beta", true).unwrap();
    assert_eq!(&vfs.regular(beta).unwrap()[..7], b"updated");
    vfs.umount_ext4(root, &mut disk, &mut staging).unwrap();
    assert_eq!(vfs.resident_extent_indices().count(), 0);
}

#[test]
fn cold_metadata_and_truncate_to_zero_sync_without_loading_contents() {
    let mut disk = seeded_disk();
    let mut staging = vec![[0; BLOCK_SIZE]; 16];
    {
        let mut ram = vec![0; BLOCK_SIZE];
        let mut vfs = Vfs::new(&mut ram);
        let root = mountpoint(&mut vfs);
        vfs.mount_ext4_cached(root, &mut disk, false).unwrap();
        let alpha = vfs.lookup(root, b"alpha", true).unwrap();
        let beta = vfs.lookup(root, b"beta", true).unwrap();
        assert_eq!(vfs.regular(alpha), Err(ENOSPC));
        assert_eq!(vfs.regular(beta), Err(ENOSPC));

        vfs.chmod(alpha, 0o600).unwrap();
        vfs.sync_ext4(&mut disk, &mut staging).unwrap();
        assert_eq!(vfs.regular(alpha), Err(ENOSPC));
        assert_eq!(vfs.stat(alpha).unwrap().size, FILE_SIZE as u64);

        let before = vfs.ext4_space().unwrap().free_blocks;
        vfs.truncate(beta, 0).unwrap();
        assert_eq!(vfs.stat(beta).unwrap().size, 0);
        vfs.sync_ext4(&mut disk, &mut staging).unwrap();
        assert_eq!(vfs.blocks(beta), Ok(0));
        assert_eq!(vfs.ext4_space().unwrap().free_blocks, before + 2);
        assert_eq!(vfs.regular(alpha), Err(ENOSPC));
        vfs.umount_ext4(root, &mut disk, &mut staging).unwrap();
    }

    let mut ram = vec![0; FILE_SIZE];
    let mut vfs = Vfs::new(&mut ram);
    let root = mountpoint(&mut vfs);
    vfs.mount_ext4_cached(root, &mut disk, true).unwrap();
    let alpha = vfs.lookup(root, b"alpha", true).unwrap();
    let beta = vfs.lookup(root, b"beta", true).unwrap();
    assert_eq!(vfs.stat(alpha).unwrap().mode & 0o777, 0o600);
    vfs.cache_ext4_file(alpha, &mut disk).unwrap();
    assert_eq!(vfs.regular(alpha).unwrap(), &[0x31; FILE_SIZE]);
    assert_eq!(vfs.stat(beta).unwrap().size, 0);
    assert_eq!(vfs.blocks(beta), Ok(0));
    vfs.umount_ext4(root, &mut disk, &mut staging).unwrap();
}

#[test]
fn cache_keeps_pinned_and_dirty_files_until_they_can_be_evicted() {
    let mut disk = seeded_disk();
    let mut ram = vec![0; FILE_SIZE];
    let mut vfs = Vfs::new(&mut ram);
    let mut staging = vec![[0; BLOCK_SIZE]; 16];
    let root = mountpoint(&mut vfs);
    vfs.mount_ext4_cached(root, &mut disk, false).unwrap();
    let alpha = vfs
        .open(
            root,
            b"alpha",
            OpenOptions {
                read: true,
                write: true,
                ..OpenOptions::default()
            },
        )
        .unwrap();
    let beta = vfs.lookup(root, b"beta", true).unwrap();
    vfs.cache_ext4_file(alpha, &mut disk).unwrap();
    vfs.retain(alpha).unwrap();
    vfs.release(alpha).unwrap();
    assert_eq!(vfs.cache_ext4_file(beta, &mut disk), Err(ENOSPC));
    assert_eq!(vfs.regular(alpha).unwrap(), &[0x31; FILE_SIZE]);
    assert_eq!(vfs.regular(beta), Err(ENOSPC));

    let mut expected = vec![0x31; FILE_SIZE];
    let offset = BLOCK_SIZE - 1;
    let edit = b"edit";
    expected[offset..offset + edit.len()].copy_from_slice(edit);
    assert_eq!(
        vfs.write(alpha, offset as u64, edit, false),
        Ok((edit.len(), (offset + edit.len()) as u64))
    );
    assert!(!vfs.cache_writeback_needed(beta, None, 0));
    vfs.release(alpha).unwrap();
    assert!(vfs.cache_writeback_needed(beta, None, 0));
    assert_eq!(vfs.cache_ext4_file(beta, &mut disk), Err(ENOSPC));
    assert_eq!(vfs.regular(alpha), Ok(expected.as_slice()));

    vfs.sync_ext4(&mut disk, &mut staging).unwrap();
    assert!(!vfs.cache_writeback_needed(beta, None, 0));
    vfs.cache_ext4_file(beta, &mut disk).unwrap();
    assert_eq!(vfs.regular(alpha), Err(ENOSPC));
    assert_eq!(vfs.regular(beta).unwrap(), &[0x62; FILE_SIZE]);
    vfs.cache_ext4_file(alpha, &mut disk).unwrap();
    assert_eq!(vfs.regular(beta), Err(ENOSPC));
    assert_eq!(vfs.regular(alpha), Ok(expected.as_slice()));
    vfs.umount_ext4(root, &mut disk, &mut staging).unwrap();
}

#[test]
fn growth_packs_around_pinned_files_and_preserves_sparse_offsets() {
    let mut disk = seeded_disk();
    let mut ram = vec![0; 3 * FILE_SIZE];
    let mut vfs = Vfs::new(&mut ram);
    let mut staging = vec![[0; BLOCK_SIZE]; 32];
    let root = mountpoint(&mut vfs);
    vfs.mount_ext4_cached(root, &mut disk, false).unwrap();
    let alpha = vfs.lookup(root, b"alpha", true).unwrap();
    let beta = vfs.lookup(root, b"beta", true).unwrap();
    let sparse = vfs.lookup(root, b"sparse", true).unwrap();
    for node in [alpha, beta, sparse] {
        vfs.cache_ext4_file(node, &mut disk).unwrap();
        vfs.retain(node).unwrap();
    }
    assert_eq!(vfs.write(alpha, 0, b"!", true), Err(ENOSPC));
    vfs.release(beta).unwrap();
    assert!(!vfs.cache_writeback_needed(alpha, None, BLOCK_SIZE));
    vfs.write(alpha, 0, &[0xa5; BLOCK_SIZE], true).unwrap();
    assert_eq!(vfs.regular(beta), Err(ENOSPC));
    assert_eq!(
        &vfs.regular(alpha).unwrap()[..FILE_SIZE],
        &[0x31; FILE_SIZE]
    );
    assert_eq!(
        &vfs.regular(alpha).unwrap()[FILE_SIZE..],
        &[0xa5; BLOCK_SIZE]
    );
    let bytes = vfs.regular(sparse).unwrap();
    assert!(bytes[..SPARSE_AT].iter().all(|&b| b == 0));
    assert_eq!(
        &bytes[SPARSE_AT..SPARSE_AT + SPARSE_DATA.len()],
        SPARSE_DATA
    );
    assert_eq!(vfs.blocks(sparse), Ok(8));
    assert_eq!(vfs.seek(sparse, 0, 0, 3), Ok(BLOCK_SIZE as u64));
    vfs.release(alpha).unwrap();
    assert!(vfs.cache_writeback_needed(beta, None, 0));
    vfs.sync_ext4(&mut disk, &mut staging).unwrap();
    vfs.cache_ext4_file(beta, &mut disk).unwrap();
    assert_eq!(vfs.regular(beta).unwrap(), &[0x62; FILE_SIZE]);
    vfs.release(sparse).unwrap();
    vfs.umount_ext4(root, &mut disk, &mut staging).unwrap();
}
