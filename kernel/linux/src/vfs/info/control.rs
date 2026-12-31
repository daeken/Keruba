//! Read-only sysctls backed by the guest's actual limits and UTS data.
use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Control {
    Directory,
    BootId,
    Hostname,
    OsType,
    OsRelease,
    Version,
    PidMax,
    CapLastCap,
    OpenFiles,
    FileMax,
}

use Control::*;
const START: usize = FILESYSTEMS + 1;
const SYS: usize = START;
const KERNEL: usize = SYS + 1;
const RANDOM: usize = KERNEL + 1;
const FS: usize = RANDOM + 1;

// Parent entries precede children. The first index refers to the proc root.
const ENTRIES: &[(usize, &[u8], Control)] = &[
    (0, b"sys", Directory),
    (SYS, b"kernel", Directory),
    (KERNEL, b"random", Directory),
    (SYS, b"fs", Directory),
    (RANDOM, b"boot_id", BootId),
    (KERNEL, b"hostname", Hostname),
    (KERNEL, b"ostype", OsType),
    (KERNEL, b"osrelease", OsRelease),
    (KERNEL, b"pid_max", PidMax),
    (KERNEL, b"cap_last_cap", CapLastCap),
    (FS, b"nr_open", OpenFiles),
    (FS, b"file-max", FileMax),
    (KERNEL, b"version", Version),
];

pub(super) const COUNT: usize = ENTRIES.len();

pub(super) fn at(slot: usize) -> Option<Control> {
    ENTRIES.get(slot.checked_sub(START)?).map(|entry| entry.2)
}

impl Vfs<'_> {
    pub(super) fn publish_controls(&mut self, root: Node) {
        for (i, &(parent, name, kind)) in ENTRIES.iter().enumerate() {
            let dir = if parent == 0 {
                root
            } else {
                self.entries[MAX_DIRENTS + parent]
                    .as_ref()
                    .expect("published sysctl parent")
                    .node
            };
            let mode = if kind == Directory {
                S_IFDIR | 0o555
            } else {
                S_IFREG | 0o444
            };
            self.publish(START + i, 1, dir, name, mode);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn remount_invalidates_controls_and_does_not_alias_a_task() {
        let mut fs = Vfs::new(&mut []);
        let p = fs.mkdir(ROOT, b"proc", 0o755, 0).unwrap();
        fs.mount_proc(p).unwrap();
        fs.publish_task(TASKS - 1, 42);
        let old = fs.lookup(p, b"sys/kernel/random/boot_id", true).unwrap();
        let files = fs.lookup(p, b"sys/fs/file-max", true).unwrap();
        assert_eq!(fs.info(old), Ok(Some(Info::Control(BootId))));
        assert_eq!(fs.info(files), Ok(Some(Info::Control(FileMax))));
        for (name, kind) in [
            (b"sys/kernel/ostype".as_slice(), OsType),
            (b"sys/kernel/osrelease", OsRelease),
            (b"sys/kernel/version", Version),
        ] {
            let node = fs.lookup(p, name, true).unwrap();
            assert_eq!(fs.info(node), Ok(Some(Info::Control(kind))));
        }
        let last = fs.lookup(p, b"sys/kernel/cap_last_cap", true).unwrap();
        assert_eq!(fs.info(last), Ok(Some(Info::Control(CapLastCap))));
        assert_eq!(fs.chmod(old, 0o600), Err(30));
        fs.umount_proc(p).unwrap();
        fs.mount_proc(p).unwrap();
        let new = fs.lookup(p, b"sys/kernel/random/boot_id", true).unwrap();
        assert_ne!(new, old);
        assert!(fs.info(old).is_err());
        assert_eq!(fs.info(new), Ok(Some(Info::Control(BootId))));
    }
}
