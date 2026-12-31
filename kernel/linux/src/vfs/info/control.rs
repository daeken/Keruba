//! Read-only sysctls backed by the guest's actual limits and UTS data.
use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Control {
    Directory,
    #[cfg(feature = "large-root")]
    BootId,
    #[cfg(feature = "large-root")]
    Hostname,
    OsType,
    OsRelease,
    Version,
    #[cfg(feature = "large-root")]
    PidMax,
    #[cfg(feature = "large-root")]
    CapLastCap,
    #[cfg(feature = "large-root")]
    OpenFiles,
    #[cfg(feature = "large-root")]
    FileMax,
}

use Control::*;
const SYS: usize = CONTROL_START;
const KERNEL: usize = SYS + 1;
#[cfg(feature = "large-root")]
const RANDOM: usize = KERNEL + 1;
#[cfg(feature = "large-root")]
const FS: usize = RANDOM + 1;

// Parent entries precede children. The first index refers to the proc root.
const ENTRIES: &[(usize, &[u8], Control)] = &[
    (0, b"sys", Directory),
    (SYS, b"kernel", Directory),
    #[cfg(feature = "large-root")]
    (KERNEL, b"random", Directory),
    #[cfg(feature = "large-root")]
    (SYS, b"fs", Directory),
    #[cfg(feature = "large-root")]
    (RANDOM, b"boot_id", BootId),
    #[cfg(feature = "large-root")]
    (KERNEL, b"hostname", Hostname),
    (KERNEL, b"ostype", OsType),
    (KERNEL, b"osrelease", OsRelease),
    #[cfg(feature = "large-root")]
    (KERNEL, b"pid_max", PidMax),
    #[cfg(feature = "large-root")]
    (KERNEL, b"cap_last_cap", CapLastCap),
    #[cfg(feature = "large-root")]
    (FS, b"nr_open", OpenFiles),
    #[cfg(feature = "large-root")]
    (FS, b"file-max", FileMax),
    (KERNEL, b"version", Version),
];

pub(super) const COUNT: usize = ENTRIES.len();

pub(super) fn at(slot: usize) -> Option<Control> {
    ENTRIES
        .get(slot.checked_sub(CONTROL_START)?)
        .map(|entry| entry.2)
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
            self.publish(CONTROL_START + i, 1, dir, name, mode);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uts_controls_are_read_only_and_keep_profile_order() {
        let mut fs = Vfs::new(&mut []);
        let proc = fs.mkdir(ROOT, b"proc", 0o755, 0).unwrap();
        fs.mount_proc(proc).unwrap();
        let sys = fs.lookup(proc, b"sys", true).unwrap();
        let kernel = fs.lookup(sys, b"kernel", true).unwrap();
        for directory in [sys, kernel] {
            assert_eq!(fs.info(directory), Ok(Some(Info::Control(Directory))));
            assert_eq!(fs.stat(directory).unwrap().mode, S_IFDIR | 0o555);
        }
        for (name, kind) in [
            (b"ostype".as_slice(), OsType),
            (b"osrelease", OsRelease),
            (b"version", Version),
        ] {
            let node = fs.lookup(kernel, name, true).unwrap();
            assert_eq!(fs.info(node), Ok(Some(Info::Control(kind))));
            assert_eq!(fs.stat(node).unwrap().mode, S_IFREG | 0o444);
            assert_eq!(fs.write(node, 0, b"x", false), Err(30));
            assert_eq!(
                fs.open(
                    kernel,
                    name,
                    OpenOptions {
                        write: true,
                        ..OpenOptions::default()
                    },
                ),
                Err(30)
            );
        }

        let names = [
            #[cfg(feature = "large-root")]
            b"random".as_slice(),
            #[cfg(feature = "large-root")]
            b"hostname".as_slice(),
            b"ostype".as_slice(),
            b"osrelease",
            #[cfg(feature = "large-root")]
            b"pid_max",
            #[cfg(feature = "large-root")]
            b"cap_last_cap",
            b"version",
        ];
        let mut next = 2;
        for name in names {
            let entry = fs.next_dirent(kernel, next).unwrap().unwrap();
            assert_eq!(entry.name, name);
            next = entry.next;
        }
        assert!(fs.next_dirent(kernel, next).unwrap().is_none());
        #[cfg(not(feature = "large-root"))]
        assert_eq!(fs.lookup(sys, b"fs", true), Err(ENOENT));
    }

    #[test]
    #[cfg(feature = "large-root")]
    fn remount_invalidates_controls_and_does_not_alias_a_task() {
        let mut fs = Vfs::new(&mut []);
        let p = fs.mkdir(ROOT, b"proc", 0o755, 0).unwrap();
        fs.mount_proc(p).unwrap();
        fs.publish_task(TASKS - 1, 42);
        let old = fs.lookup(p, b"sys/kernel/random/boot_id", true).unwrap();
        let files = fs.lookup(p, b"sys/fs/file-max", true).unwrap();
        assert_eq!(fs.info(old), Ok(Some(Info::Control(BootId))));
        assert_eq!(fs.info(files), Ok(Some(Info::Control(FileMax))));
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
