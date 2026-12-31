//! Bootstrap a small volatile device namespace on an ext4 root. The disk
//! keeps a real /dev directory. Only RAM inodes supply device endpoints.
use super::*;

impl Vfs<'_> {
    pub fn install_root_devices(&mut self) -> Result<()> {
        if self.ext4_root() != Some(ROOT) {
            return Err(EINVAL);
        }
        let dev = self.child(ROOT, b"dev").ok_or(ENOENT)?;
        self.dir(dev)?;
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

    fn volatile_endpoint(
        &mut self,
        parent: Node,
        name: &[u8],
        mode: u32,
        major: u32,
        minor: u32,
    ) -> Result<()> {
        let name = Name::new(name)?;
        let metadata = Stat {
            mode,
            major,
            minor,
            ..Stat::default()
        };
        let index = self.inode_index(parent)?;
        // Use the RAM allocation path even on a read-only root. Restore
        // all covered directory metadata before returning, including when
        // the node cannot be added. Writeback omits every volatile entry.
        let covered = self.inodes[index];
        self.inodes[index].backing = None;
        let result = self.add(parent, name, metadata, &[]);
        self.inodes[index] = covered;
        result.map(|_| ())
    }
}
