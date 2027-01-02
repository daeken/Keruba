//! Bootstrap a small volatile device namespace on an ext4 root. The disk
//! keeps a real /dev directory. Only RAM inodes supply device endpoints.
use super::*;

#[cfg(any(feature = "large-root", feature = "xavier-root"))]
mod sysfs;

impl Vfs<'_> {
    pub fn install_root_devices(&mut self) -> Result<()> {
        if self.ext4_root() != Some(ROOT) {
            return Err(EINVAL);
        }
        let dev = self.child(ROOT, b"dev").ok_or(ENOENT)?;
        self.dir(dev)?;
        #[cfg(feature = "large-root")]
        {
            self.mount_tmpfs(
                dev,
                b"devtmpfs",
                MS_NOSUID | tmpfs::MS_STRICTATIME,
                tmpfs::Options::parse(b"mode=0755,size=4m")?,
            )?;
            let root = self.tmpfs_covering(dev).expect("just mounted").root;
            self.set_tmpfs_kind(root, tmpfs::Kind::Devtmpfs)?;
            if let Err(e) = self.populate_devices(root) {
                self.umount_tmpfs(root)?;
                return Err(e);
            }
            Ok(())
        }
        #[cfg(not(feature = "large-root"))]
        self.populate_devices(dev)
    }

    fn populate_devices(&mut self, dev: Node) -> Result<()> {
        for (name, mode, major, minor) in [
            (&b"console"[..], S_IFCHR | 0o600, 5, 1),
            #[cfg(not(keruba_x86))]
            (b"ttyAMA0", S_IFCHR | 0o600, 204, 64),
            #[cfg(keruba_x86)]
            (b"ttyS0", S_IFCHR | 0o600, 4, 64),
            (b"tty", S_IFCHR | 0o666, 5, 0),
            (b"null", S_IFCHR | 0o666, 1, 3),
            (b"zero", S_IFCHR | 0o666, 1, 5),
            (b"full", S_IFCHR | 0o666, 1, 7),
            #[cfg(feature = "server-root")]
            (b"kmsg", S_IFCHR | 0o644, 1, 11),
            (b"vda", S_IFBLK | 0o600, VDA_MAJOR, 0),
        ] {
            self.volatile_endpoint(dev, name, mode, major, minor)?;
        }
        // The combined disk and network image has a live VirtIO RNG. Keep
        // entropy devices and the PTY namespace in RAM, including on a
        // read-only root. A devpts mount must be able to allocate slaves.
        #[cfg(keruba_network)]
        {
            self.volatile_endpoint(dev, b"random", S_IFCHR | 0o666, 1, 8)?;
            self.volatile_endpoint(dev, b"urandom", S_IFCHR | 0o666, 1, 9)?;
            self.volatile_endpoint(dev, b"ptmx", S_IFCHR | 0o666, 5, 2)?;
            if self.child(dev, b"pts").is_none() {
                self.volatile_endpoint(dev, b"pts", S_IFDIR | 0o755, 0, 0)?;
            }
        }
        Ok(())
    }

    /// The initramfs loader walks raw archive names. Live PTY endpoints
    /// must go into the mounted /dev tree, never the covered directory.
    #[cfg(feature = "large-root")]
    pub fn insert_pty(&mut self, entry: NewcEntry<'_>) -> Result<()> {
        let Ok(pts) = self.chdir(ROOT, b"/dev/pts") else {
            return self.insert_newc(entry);
        };
        let Some(mount) = self.tmpfs_for(pts) else {
            return self.insert_newc(entry);
        };
        if mount.kind != tmpfs::Kind::Devtmpfs || entry.mode & S_IFMT != S_IFCHR {
            return Err(EINVAL);
        }
        let name = entry.path.strip_prefix(b"dev/pts/").ok_or(EINVAL)?;
        if name.is_empty() || name.contains(&b'/') || self.child(pts, name).is_some() {
            return Err(EEXIST);
        }
        self.add(
            pts,
            Name::new(name)?,
            Stat {
                mode: entry.mode,
                uid: entry.uid,
                gid: entry.gid,
                major: entry.major,
                minor: entry.minor,
                ..Stat::default()
            },
            &[],
        )
        .map(|_| ())
    }

    fn volatile_endpoint(
        &mut self,
        parent: Node,
        name: &[u8],
        mode: u32,
        major: u32,
        minor: u32,
    ) -> Result<()> {
        self.volatile_entry(
            parent,
            name,
            Stat {
                mode,
                major,
                minor,
                ..Stat::default()
            },
            &[],
        )
    }

    /// A single boot photograph. It lives only in RAM and is never part
    /// of the root image or the disk writeback set.
    #[cfg(feature = "xavier-capture")]
    pub fn install_boot_frame(&mut self, frame: &[u8]) -> Result<()> {
        let dev = self.chdir(ROOT, b"/dev")?;
        self.volatile_entry(
            dev,
            b"hdmi-boot.y4m",
            Stat {
                mode: S_IFREG | 0o400,
                ..Stat::default()
            },
            frame,
        )
    }
    /// Bind the device to this inode generation, so replacement nodes
    /// with a matching major and minor do not inherit the hardware.
    #[cfg(feature = "xavier-capture")]
    pub fn install_video(&mut self) -> Result<Node> {
        let dev = self.chdir(ROOT, b"/dev")?;
        self.volatile_endpoint(dev, b"video0", S_IFCHR | 0o600, 81, 0)?;
        self.lookup(dev, b"video0", false)
    }

    #[cfg(keruba_gv11b_gr)]
    pub fn install_nvgpu(&mut self) -> Result<crate::nvgpu::Nodes> {
        let dev = self.chdir(ROOT, b"/dev")?;
        let mut open = |name: &[u8], major, minor| {
            self.volatile_endpoint(dev, name, S_IFCHR | 0o600, major, minor)?;
            self.lookup(dev, name, false)
        };
        Ok(crate::nvgpu::Nodes {
            gpu: open(b"nvhost-ctrl-gpu", 506, 2)?,
            host: open(b"nvhost-ctrl", 242, 0)?,
            nvmap: open(b"nvmap", 10, 61)?,
            cache: open(b"l3cache", 10, 52)?,
        })
    }

    #[cfg(keruba_gv11b_gr)]
    pub fn install_render(&mut self) -> Result<Node> {
        let dev = self.chdir(ROOT, b"/dev")?;
        if self.child(dev, b"dri").is_none() {
            self.volatile_endpoint(dev, b"dri", S_IFDIR | 0o755, 0, 0)?;
        }
        let dri = self.lookup(dev, b"dri", false)?;
        self.dir(dri)?;
        self.volatile_endpoint(dri, b"renderD128", S_IFCHR | 0o600, 226, 128)?;
        self.lookup(dri, b"renderD128", false)
    }

    /// Install only on the validated display path. Keep all entries in RAM.
    #[cfg(feature = "xavier-kms")]
    pub fn install_drm(&mut self) -> Result<Node> {
        let dev = self.chdir(ROOT, b"/dev")?;
        if self.child(dev, b"dri").is_none() {
            self.volatile_endpoint(dev, b"dri", S_IFDIR | 0o755, 0, 0)?;
        }
        let dri = self.lookup(dev, b"dri", false)?;
        self.dir(dri)?;
        self.volatile_endpoint(dri, b"card0", S_IFCHR | 0o600, 226, 0)?;
        self.lookup(dri, b"card0", false)
    }

    fn volatile_entry(
        &mut self,
        parent: Node,
        name: &[u8],
        metadata: Stat,
        data: &[u8],
    ) -> Result<()> {
        self.add_volatile_entry(parent, name, metadata, data)
            .map(|_| ())
    }

    pub(in crate::vfs) fn add_volatile_entry(
        &mut self,
        parent: Node,
        name: &[u8],
        metadata: Stat,
        data: &[u8],
    ) -> Result<Node> {
        let name = Name::new(name)?;
        #[cfg(feature = "large-root")]
        if self.on_tmpfs(parent) {
            return self.add(parent, name, metadata, data);
        }
        let index = self.inode_index(parent)?;
        // Use the RAM allocation path even on a read-only root. Restore
        // all covered directory metadata before returning, including when
        // the node cannot be added. Writeback omits every volatile entry.
        let covered = self.inodes[index];
        self.inodes[index].backing = None;
        let result = self.add(parent, name, metadata, data);
        self.inodes[index] = covered;
        result
    }
}
