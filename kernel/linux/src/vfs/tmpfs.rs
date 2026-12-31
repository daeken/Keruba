//! A single volatile mount over an ext4 directory. Its independent root and
//! inodes share the VFS tables and RAM arena with the other filesystems.
use super::*;
use crate::layout::{PAGE, RAM};

pub const MS_STRICTATIME: usize = 1 << 24;
pub const FLAGS: usize = MS_NOSUID | MS_NODEV | MS_NOEXEC | MS_STRICTATIME;
const EOPNOTSUPP: i32 = 95;

#[derive(Default)]
pub struct Options {
    mode: Option<u32>,
    bytes: Option<usize>,
    inodes: Option<usize>,
}

impl Options {
    pub fn parse(data: &[u8]) -> Result<Self> {
        let mut options = Self::default();
        if data.is_empty() {
            return Ok(options);
        }
        for option in data.split(|&b| b == b',') {
            if let Some(value) = option.strip_prefix(b"mode=") {
                let mode = number(value, 8)?;
                if mode > PERMS as usize {
                    return Err(EINVAL);
                }
                options.mode = Some(mode as u32);
            } else if let Some(value) = option.strip_prefix(b"size=") {
                let size = if let Some(percent) = value.strip_suffix(b"%") {
                    let percent = number(percent, 10)?;
                    if percent > 100 {
                        return Err(EINVAL);
                    }
                    RAM.len() * percent / 100
                } else {
                    scaled(value)?
                };
                options.bytes = Some(size);
            } else if let Some(value) = option.strip_prefix(b"nr_inodes=") {
                options.inodes = Some(scaled(value)?);
            } else {
                return Err(EOPNOTSUPP);
            }
        }
        Ok(options)
    }
}

fn number(data: &[u8], radix: usize) -> Result<usize> {
    if data.is_empty() {
        return Err(EINVAL);
    }
    data.iter().try_fold(0usize, |n, &ch| {
        let digit = usize::from(ch.wrapping_sub(b'0'));
        if digit >= radix {
            return Err(EINVAL);
        }
        n.checked_mul(radix)
            .and_then(|n| n.checked_add(digit))
            .ok_or(EOVERFLOW)
    })
}

fn scaled(data: &[u8]) -> Result<usize> {
    let (digits, shift) = match data.last().map(u8::to_ascii_lowercase) {
        Some(b'k') => (&data[..data.len() - 1], 10),
        Some(b'm') => (&data[..data.len() - 1], 20),
        Some(b'g') => (&data[..data.len() - 1], 30),
        _ => (data, 0),
    };
    number(digits, 10)?
        .checked_mul(1usize << shift)
        .ok_or(EOVERFLOW)
}

pub struct Mount {
    pub root: Node,
    pub flags: usize,
    pub pages: usize,
    pub inodes: usize,
    pub mode: u32,
    pub(super) covered: Node,
    label: Name,
}

impl Mount {
    pub fn source(&self) -> &[u8] {
        self.label.bytes()
    }
}

impl Vfs<'_> {
    pub fn tmpfs_mount(&self) -> Option<&Mount> {
        self.tmpfs.as_ref()
    }

    pub fn on_tmpfs(&self, node: Node) -> bool {
        self.inode(node).is_ok_and(|i| i.tmpfs)
    }

    pub fn directory_within(&self, mut node: Node, ancestor: Node) -> bool {
        while node != ancestor {
            if node == ROOT {
                return false;
            }
            let Ok(dir) = self.dir(node) else {
                return false;
            };
            node = dir.parent;
        }
        true
    }

    pub fn mount_tmpfs(
        &mut self,
        covered: Node,
        label: &[u8],
        flags: usize,
        options: Options,
    ) -> Result<()> {
        let dir = self.dir(covered)?;
        let parent = dir.parent;
        if self.tmpfs.is_some()
            || self.ext4_root() == Some(covered)
            || dir.metadata.nlink == 0
            || self
                .proc_root
                .is_some_and(|root| self.directory_within(root, covered))
        {
            return Err(EBUSY);
        }
        if !self.on_ext4(covered) || flags & !FLAGS != 0 {
            return Err(EOPNOTSUPP);
        }
        if label.contains(&0) {
            return Err(EINVAL);
        }
        let label = Name::new(if label.is_empty() { b"tmpfs" } else { label })?;
        let mode = options.mode.unwrap_or(0o1777);
        let pages = options
            .bytes
            .filter(|&n| n != 0)
            .unwrap_or(self.ram.len())
            .div_ceil(PAGE)
            .min(self.ram.len() / PAGE);
        let inodes = options
            .inodes
            .filter(|&n| n != 0)
            .unwrap_or(MAX_INODES)
            .min(MAX_INODES);
        let (index, root) = self.vacant_inode()?;
        self.inodes[index] = Inode {
            generation: root.generation.get(),
            metadata: Stat {
                ino: 1,
                mode: S_IFDIR | mode,
                nlink: 2,
                atime: self.now,
                mtime: self.now,
                ctime: self.now,
                ..Stat::default()
            },
            parent,
            tmpfs: true,
            ..Inode::EMPTY
        };
        self.tmpfs = Some(Mount {
            root,
            covered,
            label,
            flags,
            pages,
            inodes,
            mode,
        });
        Ok(())
    }

    pub fn umount_tmpfs(&mut self, root: Node) -> Result<()> {
        if self.tmpfs_mount().is_none_or(|m| m.root != root) {
            return Err(EINVAL);
        }
        if self.inodes.iter().any(|i| i.tmpfs && i.refs != 0) {
            return Err(EBUSY);
        }
        for slot in 0..MAX_DIRENTS {
            if self.entries[slot].is_some_and(|e| self.inodes[usize::from(e.parent.index)].tmpfs) {
                self.set_entry(slot, None);
            }
        }
        for (index, inode) in self.inodes[..MAX_INODES].iter_mut().enumerate() {
            if inode.tmpfs {
                if inode.kind() == S_IFREG {
                    self.pages.resize(index, 0);
                }
                *inode = Inode {
                    generation: inode.generation,
                    ..Inode::EMPTY
                };
            }
        }
        self.tmpfs = None;
        Ok(())
    }

    fn tmpfs_used(&self, except: Option<usize>) -> (usize, usize) {
        let mut inodes = 0;
        let mut pages = 0;
        for (i, inode) in self.inodes[..MAX_INODES].iter().enumerate() {
            if inode.tmpfs && Some(i) != except {
                inodes += 1;
                pages += inode.data.capacity.div_ceil(PAGE);
            }
        }
        (inodes, pages)
    }

    pub(super) fn tmpfs_capacity(&self) -> (usize, usize) {
        let m = self.tmpfs_mount().expect("mounted tmpfs");
        let (used_inodes, used_pages) = self.tmpfs_used(None);
        let ram_bytes = self.inodes.iter().map(|i| i.data.capacity).sum::<usize>();
        let ram_free = (self.ram.len() - ram_bytes) / PAGE;
        let inode_free = self.inodes[..MAX_INODES]
            .iter()
            .filter(|i| i.metadata.mode == 0 && i.generation < u32::MAX)
            .count();
        (
            (m.inodes - used_inodes).min(inode_free),
            (m.pages - used_pages).min(ram_free),
        )
    }

    pub(super) fn tmpfs_create_limit(&self, mode: u32, len: usize) -> Result<()> {
        if matches!(mode & S_IFMT, S_IFCHR | S_IFBLK) {
            return Err(EOPNOTSUPP);
        }
        let m = self.tmpfs_mount().expect("mounted tmpfs");
        let (used_inodes, used_pages) = self.tmpfs_used(None);
        if used_inodes == m.inodes || len.div_ceil(PAGE) > m.pages - used_pages {
            return Err(ENOSPC);
        }
        Ok(())
    }

    pub(super) fn tmpfs_data_limit(&self, index: usize) -> usize {
        let m = self.tmpfs_mount().expect("mounted tmpfs");
        let (_, used_pages) = self.tmpfs_used(Some(index));
        (m.pages - used_pages) * PAGE
    }
}
