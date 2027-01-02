//! A small read-only view of the online CPUs. CPU hotplug is
//! unsupported, so the set is stable for the lifetime of a mount.
use super::*;

#[cfg(keruba_xavier)]
const MAX_ONLINE: usize = crate::xavier::MAX_CPUS;
#[cfg(not(keruba_xavier))]
const MAX_ONLINE: usize = 4;
const _: () = assert!(MAX_ONLINE <= 10); // single decimal digit per ID

impl Vfs<'_> {
    pub fn mount_sysfs(&mut self, covered: Node, flags: usize, cpus: usize) -> Result<()> {
        if !(1..=MAX_ONLINE).contains(&cpus) {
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
        #[cfg(feature = "large-root")]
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
        #[cfg(not(feature = "large-root"))]
        {
            self.mkdir(root, b"devices", 0o555, 0)?;
            self.mkdir(root, b"devices/system", 0o555, 0)?;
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

    #[cfg(feature = "large-root")]
    #[test]
    fn topology_is_read_only_until_unmounted_and_failure_removes_the_cover() {
        for count in 1..=MAX_ONLINE {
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
            for id in 0..count {
                let path = std::format!("devices/system/cpu/cpu{id}");
                assert!(fs.chdir(root, path.as_bytes()).is_ok());
            }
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

    #[cfg(feature = "xavier-root")]
    #[test]
    fn xavier_sysfs_covers_ext4_and_reports_only_online_cpu_topology() {
        let mut disk = crate::ext4::tests::image(256);
        let mut fs = Vfs::new_disk_heap(|| (64 << 20, 64 << 20));
        fs.mount_ext4(ROOT, &mut disk, false).unwrap();
        let covered = fs.mkdir(ROOT, b"sys", 0o755, 0).unwrap();
        let shadowed = fs.mkdir(covered, b"keep", 0o755, 0).unwrap();

        let flags = MS_NOSUID | MS_NODEV | MS_NOEXEC;
        fs.mount_sysfs(covered, flags, 3).unwrap();
        let root = fs.chdir(ROOT, b"sys").unwrap();
        let stats = fs.statfs(root).unwrap();
        assert_eq!(stats.magic, 0x62656572);
        assert!(stats.readonly);
        assert_eq!(stats.flags & flags as u64, flags as u64);
        let devices = fs.next_dirent(root, 2).unwrap().unwrap();
        assert_eq!(devices.name, b"devices");
        assert!(fs.next_dirent(root, devices.next).unwrap().is_none());

        let cpu = fs.chdir(root, b"devices/system/cpu").unwrap();
        for name in [b"online".as_slice(), b"present", b"possible"] {
            let node = fs.lookup(cpu, name, true).unwrap();
            let mut text = [0; 8];
            assert_eq!(fs.read(node, 0, &mut text), Ok(4));
            assert_eq!(&text[..4], b"0-2\n");
            assert_eq!(fs.write(node, 0, b"1", false), Err(30));
        }
        for name in [b"cpu0", b"cpu1", b"cpu2"] {
            assert!(fs.chdir(cpu, name).is_ok());
        }
        assert_eq!(fs.chdir(cpu, b"cpu3"), Err(ENOENT));
        fs.umount_tmpfs(root).unwrap();
        assert_eq!(fs.chdir(ROOT, b"sys"), Ok(covered));
        assert_eq!(fs.chdir(covered, b"keep"), Ok(shadowed));
    }
}
