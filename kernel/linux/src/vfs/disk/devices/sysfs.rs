//! A read-only view of the online CPUs and registered DRM devices.
use super::*;

#[cfg(keruba_xavier)]
const MAX_ONLINE: usize = crate::xavier::MAX_CPUS;
#[cfg(not(keruba_xavier))]
const MAX_ONLINE: usize = 4;
const _: () = assert!(MAX_ONLINE <= 10); // single decimal digit per ID

impl Vfs<'_> {
    pub fn mount_sysfs(&mut self, covered: Node, flags: usize, cpus: usize) -> Result<()> {
        self.mount_sysfs_contents(covered, flags, cpus, |_, _| Ok(()))
    }

    /// Publish DRM metadata only for the live registered character inodes.
    #[cfg(any(test, feature = "xavier-kms", keruba_gv11b_gr))]
    pub fn mount_sysfs_with_drm(
        &mut self,
        covered: Node,
        flags: usize,
        cpus: usize,
        card: Option<Node>,
        render: Option<Node>,
    ) -> Result<()> {
        let registered = |node: Option<Node>, path: &[u8], minor| {
            node.is_some_and(|node| {
                self.lookup(ROOT, path, false) == Ok(node)
                    && self.stat(node).is_ok_and(|stat| {
                        stat.mode & S_IFMT == S_IFCHR && (stat.major, stat.minor) == (226, minor)
                    })
            })
        };
        let card = registered(card, b"/dev/dri/card0", 0);
        let render = registered(render, b"/dev/dri/renderD128", 128);
        if !card && !render {
            return self.mount_sysfs(covered, flags, cpus);
        }
        self.mount_sysfs_contents(covered, flags, cpus, |fs, root| {
            fs.populate_drm_dirs(root)?;
            if card {
                fs.populate_card_sysfs(root)?;
            }
            if render {
                fs.populate_render_sysfs(root)?;
            }
            Ok(())
        })
    }

    fn mount_sysfs_contents(
        &mut self,
        covered: Node,
        flags: usize,
        cpus: usize,
        populate_extra: impl FnOnce(&mut Self, Node) -> Result<()>,
    ) -> Result<()> {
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
        let result = self
            .populate_sysfs(root, cpus)
            .and_then(|()| populate_extra(self, root))
            .and_then(|()| self.seal_tmpfs(root));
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
        #[cfg(feature = "xavier-kms")]
        self.populate_input_sysfs_dirs(root)?;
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
        Ok(())
    }

    #[cfg(any(test, feature = "xavier-kms", keruba_gv11b_gr))]
    fn populate_drm_dirs(&mut self, root: Node) -> Result<()> {
        #[cfg(not(feature = "large-root"))]
        self.mkdir(root, b"bus", 0o555, 0)?;
        #[cfg(not(any(feature = "large-root", feature = "xavier-kms")))]
        for path in [b"class".as_slice(), b"dev"] {
            self.mkdir(root, path, 0o555, 0)?;
        }
        for path in [
            b"bus/platform".as_slice(),
            b"bus/platform/devices",
            b"class/drm",
            #[cfg(not(feature = "xavier-kms"))]
            b"dev/char",
            b"devices/platform",
        ] {
            self.mkdir(root, path, 0o555, 0)?;
        }
        Ok(())
    }

    #[cfg(any(test, feature = "xavier-kms", keruba_gv11b_gr))]
    fn drm_attribute(&mut self, node: Node, name: &[u8], data: &[u8]) -> Result<()> {
        self.add(
            node,
            Name::new(name)?,
            Stat {
                mode: S_IFREG | 0o444,
                ..Stat::default()
            },
            data,
        )?;
        Ok(())
    }

    #[cfg(any(test, feature = "xavier-kms", keruba_gv11b_gr))]
    fn populate_card_sysfs(&mut self, root: Node) -> Result<()> {
        let device = self.mkdir(root, b"devices/platform/15200000.nvdisplay", 0o555, 0)?;
        let drm = self.mkdir(device, b"drm", 0o555, 0)?;
        let card = self.mkdir(drm, b"card0", 0o555, 0)?;
        self.drm_attribute(
            device,
            b"uevent",
            b"DRIVER=keruba\n\
              OF_NAME=nvdisplay\n\
              OF_FULLNAME=/host1x/nvdisplay@15200000\n\
              OF_COMPATIBLE_0=nvidia,tegra194-dc\n\
              OF_COMPATIBLE_N=1\n",
        )?;
        self.drm_attribute(card, b"uevent", b"MAJOR=226\nMINOR=0\nDEVNAME=dri/card0\n")?;
        self.drm_attribute(card, b"dev", b"226:0\n")?;
        let card_path = b"../../devices/platform/15200000.nvdisplay/drm/card0";
        self.symlink(card_path, root, b"dev/char/226:0")?;
        self.symlink(card_path, root, b"class/drm/card0")?;
        self.symlink(
            b"../../../devices/platform/15200000.nvdisplay",
            root,
            b"bus/platform/devices/15200000.nvdisplay",
        )?;
        self.mkdir(root, b"bus/platform/drivers", 0o555, 0)?;
        let driver = self.mkdir(root, b"bus/platform/drivers/keruba", 0o555, 0)?;
        self.symlink(
            b"../../../../devices/platform/15200000.nvdisplay",
            driver,
            b"15200000.nvdisplay",
        )?;
        self.symlink(b"../../../bus/platform/drivers/keruba", device, b"driver")?;
        self.symlink(b"../../../bus/platform", device, b"subsystem")?;
        self.symlink(b"../../../../../class/drm", card, b"subsystem")?;
        self.symlink(b"../..", card, b"device")
    }

    /// libdrm 2.4.124 reads the platform uevent and subsystem link via
    /// /sys/dev/char/<major>:<minor>/device. Its render-node lookup lists drm/.
    /// https://gitlab.freedesktop.org/mesa/drm/-/blob/libdrm-2.4.124/xf86drm.c#L3315-3325
    /// https://gitlab.freedesktop.org/mesa/drm/-/blob/libdrm-2.4.124/xf86drm.c#L4276-4357
    #[cfg(any(test, feature = "xavier-kms", keruba_gv11b_gr))]
    fn populate_render_sysfs(&mut self, root: Node) -> Result<()> {
        // SoC identity exported by the Xavier R32 tegra_fuse driver. This
        // subtree exists only on a mount with a registered GV11B render node.
        #[cfg(not(feature = "large-root"))]
        self.mkdir(root, b"module", 0o555, 0)?;
        let fuse = self.mkdir(root, b"module/tegra_fuse", 0o555, 0)?;
        let params = self.mkdir(fuse, b"parameters", 0o555, 0)?;
        self.drm_attribute(params, b"tegra_chip_id", b"25\n")?;
        self.drm_attribute(params, b"tegra_chip_rev", b"4\n")?;
        self.drm_attribute(params, b"tegra_platform", b"silicon\n")?;
        let device = self.mkdir(root, b"devices/platform/gv11b", 0o555, 0)?;
        let drm = self.mkdir(device, b"drm", 0o555, 0)?;
        let render = self.mkdir(drm, b"renderD128", 0o555, 0)?;
        let device_uevent = b"OF_NAME=gv11b\n\
                            OF_FULLNAME=/gv11b\n\
                            OF_COMPATIBLE_0=nvidia,gv11b\n\
                            OF_COMPATIBLE_N=1\n";

        for (parent, name, data) in [
            (device, b"uevent".as_slice(), device_uevent.as_slice()),
            (
                render,
                b"uevent",
                b"MAJOR=226\nMINOR=128\nDEVNAME=dri/renderD128\n",
            ),
            (render, b"dev", b"226:128\n"),
        ] {
            self.drm_attribute(parent, name, data)?;
        }
        let render_path = b"../../devices/platform/gv11b/drm/renderD128";
        self.symlink(render_path, root, b"dev/char/226:128")?;
        self.symlink(render_path, root, b"class/drm/renderD128")?;
        self.symlink(
            b"../../../devices/platform/gv11b",
            root,
            b"bus/platform/devices/gv11b",
        )?;
        self.symlink(b"../../../bus/platform", device, b"subsystem")?;
        self.symlink(b"../../../../../class/drm", render, b"subsystem")?;
        self.symlink(b"../..", render, b"device")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registered_drm_nodes_have_separate_platform_devices() {
        let mut ram = std::vec![0; 256 * 1024];
        let mut fs = Vfs::new(&mut ram);
        #[cfg(feature = "xavier-root")]
        let mut disk = crate::ext4::tests::image(256);
        #[cfg(feature = "xavier-root")]
        fs.mount_ext4(ROOT, &mut disk, false).unwrap();
        let covered = fs.mkdir(ROOT, b"sys", 0o755, 0).unwrap();
        let dev = fs.mkdir(ROOT, b"dev", 0o755, 0).unwrap();
        fs.volatile_endpoint(dev, b"dri", S_IFDIR | 0o755, 0, 0)
            .unwrap();
        let dri = fs.chdir(dev, b"dri").unwrap();
        fs.volatile_endpoint(dri, b"card0", S_IFCHR | 0o600, 226, 0)
            .unwrap();
        fs.volatile_endpoint(dri, b"renderD128", S_IFCHR | 0o660, 226, 128)
            .unwrap();
        let card = fs.lookup(dri, b"card0", false).unwrap();
        let render = fs.lookup(dri, b"renderD128", false).unwrap();
        fs.mount_sysfs_with_drm(covered, MS_NODEV, 1, Some(card), Some(render))
            .unwrap();

        let root = fs.lookup(ROOT, b"/sys", true).unwrap();
        let params = fs.chdir(root, b"module/tegra_fuse/parameters").unwrap();
        for (name, data) in [
            (b"tegra_chip_id".as_slice(), b"25\n".as_slice()),
            (b"tegra_chip_rev", b"4\n"),
            (b"tegra_platform", b"silicon\n"),
        ] {
            let attr = fs.lookup(params, name, true).unwrap();
            assert_eq!(fs.regular(attr).unwrap(), data);
        }
        let device = fs.chdir(root, b"dev/char/226:128/device").unwrap();
        assert_eq!(fs.chdir(root, b"bus/platform/devices/gv11b"), Ok(device));
        let bus = fs.lookup(device, b"subsystem", false).unwrap();
        assert_eq!(fs.readlink(bus), Ok(&b"../../../bus/platform"[..]));
        assert_eq!(
            fs.chdir(device, b"subsystem"),
            fs.chdir(root, b"bus/platform")
        );

        let uevent = fs.lookup(device, b"uevent", true).unwrap();
        let text = fs.regular(uevent).unwrap();
        assert!(
            text.split(|&byte| byte == b'\n')
                .any(|entry| entry == b"OF_FULLNAME=/gv11b")
        );
        assert!(
            text.split(|&byte| byte == b'\n')
                .any(|entry| entry == b"OF_COMPATIBLE_N=1")
        );
        assert!(
            text.split(|&byte| byte == b'\n')
                .any(|entry| entry == b"OF_COMPATIBLE_0=nvidia,gv11b")
        );

        let drm = fs.chdir(device, b"drm").unwrap();
        let entry = fs.next_dirent(drm, 2).unwrap().unwrap();
        assert_eq!(entry.name, b"renderD128");
        assert!(fs.next_dirent(drm, entry.next).unwrap().is_none());
        let endpoint = fs.chdir(root, b"class/drm/renderD128").unwrap();
        assert_eq!(fs.chdir(root, b"dev/char/226:128"), Ok(endpoint));
        assert_eq!(fs.chdir(drm, b"renderD128"), Ok(endpoint));
        let dev = fs.lookup(endpoint, b"dev", true).unwrap();
        assert_eq!(fs.regular(dev), Ok(&b"226:128\n"[..]));
        let dev_uevent = fs.lookup(endpoint, b"uevent", true).unwrap();
        assert_eq!(
            fs.regular(dev_uevent),
            Ok(&b"MAJOR=226\nMINOR=128\nDEVNAME=dri/renderD128\n"[..])
        );

        let kms = fs.chdir(root, b"class/drm/card0").unwrap();
        assert_eq!(fs.chdir(root, b"dev/char/226:0"), Ok(kms));
        assert_eq!(
            fs.chdir(root, b"devices/platform/15200000.nvdisplay/drm/card0"),
            Ok(kms)
        );
        assert_eq!(fs.chdir(kms, b"subsystem"), fs.chdir(root, b"class/drm"));
        let kms_parent = fs.chdir(kms, b"device").unwrap();
        assert_ne!(kms_parent, device);
        assert_eq!(
            fs.chdir(root, b"bus/platform/devices/15200000.nvdisplay"),
            Ok(kms_parent)
        );
        assert_eq!(
            fs.chdir(kms_parent, b"subsystem"),
            fs.chdir(root, b"bus/platform")
        );
        assert_eq!(
            fs.chdir(kms_parent, b"driver"),
            fs.chdir(root, b"bus/platform/drivers/keruba")
        );
        assert_eq!(
            fs.chdir(root, b"bus/platform/drivers/keruba/15200000.nvdisplay"),
            Ok(kms_parent)
        );
        let kms_drm = fs.chdir(kms_parent, b"drm").unwrap();
        let entry = fs.next_dirent(kms_drm, 2).unwrap().unwrap();
        assert_eq!(entry.name, b"card0");
        assert!(fs.next_dirent(kms_drm, entry.next).unwrap().is_none());
        assert_eq!(
            fs.regular(fs.lookup(kms, b"dev", true).unwrap()),
            Ok(&b"226:0\n"[..])
        );
        assert_eq!(
            fs.regular(fs.lookup(kms, b"uevent", true).unwrap()),
            Ok(&b"MAJOR=226\nMINOR=0\nDEVNAME=dri/card0\n"[..])
        );
        let kms_event = fs.lookup(kms_parent, b"uevent", true).unwrap();
        let text = fs.regular(kms_event).unwrap();
        for attribute in [
            b"DRIVER=keruba".as_slice(),
            b"OF_FULLNAME=/host1x/nvdisplay@15200000",
            b"OF_COMPATIBLE_0=nvidia,tegra194-dc",
        ] {
            assert!(
                text.split(|&byte| byte == b'\n')
                    .any(|line| line == attribute)
            );
        }
        assert!(fs.statfs(kms).unwrap().readonly);
        assert!(fs.statfs(endpoint).unwrap().readonly);
        assert_eq!(fs.write(uevent, 0, b"replaced", false), Err(30));
    }

    #[test]
    fn sysfs_requires_each_live_registered_character_inode() {
        let mut ram = std::vec![0; 128 * 1024];
        let mut fs = Vfs::new(&mut ram);
        #[cfg(feature = "xavier-root")]
        let mut disk = crate::ext4::tests::image(256);
        #[cfg(feature = "xavier-root")]
        fs.mount_ext4(ROOT, &mut disk, false).unwrap();
        let covered = fs.mkdir(ROOT, b"sys", 0o755, 0).unwrap();
        let dev = fs.mkdir(ROOT, b"dev", 0o755, 0).unwrap();
        fs.volatile_endpoint(dev, b"dri", S_IFDIR | 0o755, 0, 0)
            .unwrap();
        let dri = fs.chdir(dev, b"dri").unwrap();
        for (name, minor, char_path, other_char) in [
            (
                b"card0".as_slice(),
                0,
                b"dev/char/226:0".as_slice(),
                b"dev/char/226:128".as_slice(),
            ),
            (b"renderD128", 128, b"dev/char/226:128", b"dev/char/226:0"),
        ] {
            let verify = |fs: &mut Vfs<'_>, node, present| {
                let (card, render) = if minor == 0 {
                    (node, None)
                } else {
                    (None, node)
                };
                fs.mount_sysfs_with_drm(covered, 0, 1, card, render)
                    .unwrap();
                let root = fs.chdir(ROOT, b"sys").unwrap();
                assert_eq!(fs.lookup(root, char_path, true).is_ok(), present);
                assert_eq!(fs.lookup(root, other_char, true), Err(ENOENT));
                assert_eq!(
                    fs.lookup(root, b"module/tegra_fuse/parameters/tegra_chip_id", true)
                        .is_ok(),
                    present && minor == 128
                );
                fs.umount_tmpfs(root).unwrap();
            };
            fs.volatile_endpoint(dri, name, S_IFCHR | 0o660, 226, minor)
                .unwrap();
            let registered = fs.lookup(dri, name, false).unwrap();
            verify(&mut fs, None, false);
            verify(&mut fs, Some(registered), true);
            fs.unlink(dri, name, false).unwrap();
            verify(&mut fs, Some(registered), false);

            fs.volatile_endpoint(dri, name, S_IFCHR | 0o660, 226, minor)
                .unwrap();
            assert_ne!(fs.lookup(dri, name, false), Ok(registered));
            verify(&mut fs, Some(registered), false);
            fs.unlink(dri, name, false).unwrap();

            for (mode, wrong_minor) in [(S_IFREG, minor), (S_IFCHR, minor ^ 128)] {
                fs.volatile_endpoint(dri, name, mode | 0o660, 226, wrong_minor)
                    .unwrap();
                let wrong = fs.lookup(dri, name, false).unwrap();
                verify(&mut fs, Some(wrong), false);
                fs.unlink(dri, name, false).unwrap();
            }
        }
    }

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
    fn xavier_sysfs_covers_ext4_and_reports_online_cpu_topology() {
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
        #[cfg(not(feature = "xavier-kms"))]
        assert!(fs.next_dirent(root, devices.next).unwrap().is_none());
        #[cfg(feature = "xavier-kms")]
        {
            let class = fs.next_dirent(root, devices.next).unwrap().unwrap();
            let dev = fs.next_dirent(root, class.next).unwrap().unwrap();
            assert_eq!(class.name, b"class");
            assert_eq!(dev.name, b"dev");
            assert!(fs.next_dirent(root, dev.next).unwrap().is_none());
        }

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
