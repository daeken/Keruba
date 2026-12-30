use super::*;
use crate::ext4::{EROFS, tests::Disk};
use std::{env, fs};

struct Interrupted {
    disk: Disk,
    after: usize,
}

impl Device for Interrupted {
    fn blocks(&self) -> u64 {
        self.disk.blocks()
    }

    fn read(&mut self, block: u32, dst: &mut Block) -> Result<(), i32> {
        self.disk.read(block, dst)
    }

    fn write(&mut self, block: u32, src: &Block) -> Result<(), i32> {
        if self.disk.writes.len() == self.after {
            return Err(EIO);
        }
        self.disk.write(block, src)
    }

    fn flush(&mut self) -> Result<(), i32> {
        self.disk.flush()
    }
}

fn space(volume: &Volume) -> (u32, u32) {
    (volume.free_blocks(), volume.free_inodes())
}

#[test]
#[ignore = "requires a Linux ext4 image with a legacy orphan chain and its recovered copy"]
fn interruption_during_orphan_cleanup() {
    let input = fs::read(env::var_os("KERUBA_EXT4_ORPHAN").unwrap()).unwrap();
    let reference = fs::read(env::var_os("KERUBA_EXT4_ORPHAN_RECOVERED").unwrap()).unwrap();
    let expected = space(&Volume::open(&mut Disk::new(reference)).unwrap());
    let mut disk = Disk::new(input.clone());
    assert!(matches!(
        Volume::mount_with(&mut disk, true, |_, _| panic!()),
        Err(EROFS)
    ));
    assert!(matches!(
        Volume::mount_with(&mut disk, false, |volume, _| {
            assert_eq!(space(volume), expected);
            Err(ENOSPC)
        }),
        Err(ENOSPC)
    ));
    assert_eq!(disk.writes.len(), 0);
    assert_eq!(disk.bytes, input);
    let mut recovered = Volume::mount_with(&mut disk, false, |_, _| Ok(())).unwrap();
    assert_eq!(space(&recovered), expected);
    let writes = disk.writes.len();
    assert!(writes > 4);
    recovered.finish(&mut disk).unwrap();
    assert_eq!(space(&Volume::open(&mut disk).unwrap()), expected);
    for after in 0..writes {
        let mut cut = Interrupted {
            disk: Disk::new(input.clone()),
            after,
        };
        let result = Volume::mount_with(&mut cut, false, |_, _| Ok(()));
        assert!(
            matches!(result, Err(EIO)),
            "expected interruption at write {after}"
        );
        assert_eq!(cut.disk.writes.len(), after);
        let mut volume = Volume::mount_with(&mut cut.disk, false, |_, _| Ok(()))
            .unwrap_or_else(|e| panic!("mount after {after} writes: errno {e}"));
        assert_eq!(space(&volume), expected, "after {after} writes");
        volume.finish(&mut cut.disk).unwrap();
        assert_eq!(space(&Volume::open(&mut cut.disk).unwrap()), expected);
    }
    std::println!("orphan recovery interruption points: {writes}");
}
