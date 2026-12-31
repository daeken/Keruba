//! A small read-only view of the online virtual CPUs. CPU hotplug is
//! unsupported, so the set is stable for the lifetime of a mount.
use super::*;

impl Vfs<'_> {
    pub fn mount_sysfs(&mut self, covered: Node, flags: usize, cpus: usize) -> Result<()> {
        if !(1..=4).contains(&cpus) {
            return Err(EINVAL);
        }
        self.mount_tmpfs(
            covered,
            b"sysfs",
            flags,
            tmpfs::Options::parse(b"mode=0555")?,
        )?;
        let root = self.tmpfs_covering(covered).expect("just mounted").root;
        let result = self.populate_sysfs(root, cpus);
        if result.is_err() {
            self.umount_tmpfs(root)?;
        }
        result
    }

    fn populate_sysfs(&mut self, root: Node, cpus: usize) -> Result<()> {
        self.set_tmpfs_kind(root, tmpfs::Kind::Sysfs)?;
        for path in [
            b"bus".as_slice(),
            b"class",
            b"dev",
            b"devices",
            b"devices/system",
            b"fs",
            b"fs/cgroup",
            b"kernel",
            b"kernel/security",
            b"module",
        ] {
            self.mkdir(root, path, 0o555, 0)?;
        }
        let cpu = self.mkdir(root, b"devices/system/cpu", 0o555, 0)?;
        let range = [b'0', b'-', b'0' + (cpus as u8 - 1), b'\n'];
        let list = if cpus == 1 { &b"0\n"[..] } else { &range[..] };
        for name in [b"online".as_slice(), b"possible", b"present"] {
            self.add(
                cpu,
                Name::new(name)?,
                Stat {
                    mode: S_IFREG | 0o444,
                    ..Stat::default()
                },
                list,
            )?;
        }
        for id in 0..cpus {
            self.mkdir(cpu, &[b'c', b'p', b'u', b'0' + id as u8], 0o555, 0)?;
        }
        self.seal_tmpfs(root)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn topology_is_read_only_until_unmounted_and_failure_removes_the_cover() {
        for count in [1, 2, 3, 4] {
            let mut ram = std::vec![0; 64 * 1024];
            let mut fs = Vfs::new(&mut ram);
            let covered = fs.mkdir(ROOT, b"sys", 0o755, 0).unwrap();
            fs.mount_sysfs(covered, MS_NOSUID | MS_NODEV | MS_NOEXEC, count)
                .unwrap();
            let root = fs.lookup(ROOT, b"/sys", true).unwrap();
            let entry = fs.lookup(root, b"devices/system/cpu/online", true).unwrap();
            let stat = fs.statfs(entry).unwrap();
            assert_eq!(stat.magic, 0x62656572);
            assert!(stat.readonly);
            let mut buf = [0; 12];
            let len = fs.read(entry, 0, &mut buf).unwrap();
            let expected = if count == 1 {
                std::string::String::from("0\n")
            } else {
                std::format!("0-{}\n", count - 1)
            };
            assert_eq!(&buf[..len], expected.as_bytes());
            assert_eq!(fs.write(entry, 0, b"0", false), Err(30));
            assert_eq!(fs.mkdir(root, b"new", 0o777, 0), Err(30));
            assert_eq!(fs.mkdir(root, b"fs/cgroup", 0o755, 0), Err(EEXIST));
            fs.umount_tmpfs(root).unwrap();
            assert_eq!(fs.lookup(ROOT, b"/sys", true), Ok(covered));
        }
        let mut fs = Vfs::new(&mut []);
        let covered = fs.mkdir(ROOT, b"sys", 0o755, 0).unwrap();
        assert_eq!(fs.mount_sysfs(covered, 0, 4), Err(ENOSPC));
        assert_eq!(fs.lookup(ROOT, b"/sys", true), Ok(covered));
        assert_eq!(fs.tmpfs_mounts().count(), 0);
    }
}
