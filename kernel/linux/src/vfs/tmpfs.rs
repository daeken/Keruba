//! Volatile mounts with separate roots and quotas. Their inodes share the
//! VFS namespace tables and RAM arena with the other filesystems.
use super::*;
use crate::layout::PAGE;
#[cfg(not(keruba_dynamic_disk))]
use crate::layout::RAM;

mod allocate;
#[cfg(keruba_dynamic_disk)]
mod mounts;
#[cfg(keruba_dynamic_disk)]
pub(super) use mounts::Mounts;

pub const S_IFSOCK: u32 = 0o140000;
pub const MS_NOATIME: usize = 1 << 10;
pub const MS_RELATIME: usize = 1 << 21;
pub const MS_STRICTATIME: usize = 1 << 24;
pub const MS_NOSYMFOLLOW: usize = 1 << 8;
pub const MS_RDONLY: usize = 1;
pub const FLAGS: usize = MS_NOSUID
    | MS_NODEV
    | MS_NOEXEC
    | MS_STRICTATIME
    | if cfg!(feature = "large-root") {
        MS_NOATIME | MS_RELATIME | MS_NOSYMFOLLOW
    } else {
        0
    };
#[cfg(not(keruba_dynamic_disk))]
pub const SLOTS: usize = if cfg!(feature = "large-root") { 16 } else { 1 };
#[cfg(not(keruba_dynamic_disk))]
const _: () = assert!(SLOTS <= u8::MAX as usize);
#[cfg(not(keruba_dynamic_disk))]
pub(super) type Slot = core::num::NonZeroU8;
#[cfg(keruba_dynamic_disk)]
pub(super) type Slot = core::num::NonZeroU32;
#[cfg(not(keruba_dynamic_disk))]
pub(super) type MountId = u32;
#[cfg(keruba_dynamic_disk)]
pub(super) type MountId = u64;
#[cfg(not(keruba_dynamic_disk))]
pub(super) type Mounts = [Option<Mount>; SLOTS];
#[cfg(not(keruba_dynamic_disk))]
pub(super) const EMPTY_MOUNTS: Mounts = [const { None }; SLOTS];
#[cfg(keruba_dynamic_disk)]
pub(super) const EMPTY_MOUNTS: Mounts = Mounts::EMPTY;

// Anonymous minors 1 through 3 belong to the RAM root, proc and devpts.
const FIRST_MINOR: u32 = 4;
const MAX_MINOR: u32 = (1 << 20) - 1;
pub(super) const FIRST_ID: MountId = FIRST_MINOR as MountId;
#[cfg(not(keruba_dynamic_disk))]
const MAX_ID: MountId = MAX_MINOR;
#[cfg(keruba_dynamic_disk)]
const MAX_ID: MountId = MountId::MAX - info::TMPFS_MOUNT_ID_BASE;

fn slot_index(slot: Slot) -> usize {
    slot.get() as usize - 1
}
const EOPNOTSUPP: i32 = 95;

#[cfg(keruba_dynamic_disk)]
#[derive(Clone, Copy)]
enum Size {
    Bytes(usize),
    Blocks(usize),
    Percent(u8),
}

#[derive(Clone, Copy, Default)]
pub struct Options {
    mode: Option<u32>,
    #[cfg(not(keruba_dynamic_disk))]
    bytes: Option<usize>,
    #[cfg(keruba_dynamic_disk)]
    size: Option<Size>,
    inodes: Option<usize>,
}

impl Options {
    pub fn parse(data: &[u8]) -> Result<Self> {
        let mut options = Self::default();
        if data.is_empty() {
            return Ok(options);
        }
        for option in data.split(|&b| b == b',') {
            let split = option.iter().position(|&b| b == b'=').ok_or(EOPNOTSUPP)?;
            options.set(&option[..split], &option[split + 1..])?;
        }
        Ok(options)
    }

    pub fn set(&mut self, key: &[u8], value: &[u8]) -> Result<()> {
        match key {
            b"mode" => {
                let mode = number(value, 8)?;
                if mode > PERMS as usize {
                    return Err(EINVAL);
                }
                self.mode = Some(mode as u32);
            }
            b"size" => {
                if let Some(percent) = value.strip_suffix(b"%") {
                    let percent = number(percent, 10)?;
                    if percent > 100 {
                        return Err(EINVAL);
                    }
                    #[cfg(keruba_dynamic_disk)]
                    {
                        self.size = Some(Size::Percent(percent as u8));
                    }
                    #[cfg(not(keruba_dynamic_disk))]
                    {
                        self.bytes = Some(RAM.len() * percent / 100);
                    }
                } else {
                    let bytes = scaled(value)?;
                    #[cfg(keruba_dynamic_disk)]
                    {
                        self.size = Some(Size::Bytes(bytes));
                    }
                    #[cfg(not(keruba_dynamic_disk))]
                    {
                        self.bytes = Some(bytes);
                    }
                }
            }
            #[cfg(keruba_dynamic_disk)]
            b"nr_blocks" => self.size = Some(Size::Blocks(scaled(value)?)),
            b"nr_inodes" => self.inodes = Some(scaled(value)?),
            _ => return Err(EOPNOTSUPP),
        }
        Ok(())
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Tmpfs,
    Devtmpfs,
    Sysfs,
    Cgroup2,
}

pub struct Mount {
    pub root: Node,
    pub kind: Kind,
    pub flags: usize,
    /// A zero limit on the dynamic profile leaves the data size unlimited.
    pub pages: usize,
    /// The dynamic profile uses zero for an unlimited mount.
    pub inodes: usize,
    #[cfg(keruba_dynamic_disk)]
    used_inodes: usize,
    #[cfg(keruba_dynamic_disk)]
    used_pages: usize,
    pub mode: u32,
    pub(super) covered: Option<Node>,
    pub(super) slot: Slot,
    id: MountId,
    readonly: bool,
    label: Name,
}

impl Mount {
    pub fn source(&self) -> &[u8] {
        self.label.bytes()
    }

    /// Stable for the life of this mount, including across slot reuse.
    pub fn id(&self) -> MountId {
        self.id
    }

    pub(super) fn minor(&self) -> u32 {
        #[cfg(keruba_dynamic_disk)]
        return self.slot.get() + FIRST_MINOR - 1;
        #[cfg(not(keruba_dynamic_disk))]
        self.id
    }

    pub fn readonly(&self) -> bool {
        self.readonly || self.flags & MS_RDONLY != 0
    }

    fn remaining_pages(&self, used: usize) -> usize {
        #[cfg(keruba_dynamic_disk)]
        if self.pages == 0 {
            return usize::MAX;
        }
        self.pages - used
    }

    pub(super) fn relatime(&self) -> bool {
        self.flags & (MS_NOATIME | MS_STRICTATIME) == 0
    }
}

impl Vfs<'_> {
    /// Bind a pathname to a volatile socket inode. Its name outlives the
    /// endpoint and can be managed through ordinary unlink and rename.
    pub fn bind_tmpfs_socket(&mut self, base: Node, path: &[u8], umask: u32) -> Result<Node> {
        let (parent, name, trailing) = self.parent_name(base, path)?;
        if trailing {
            return Err(EISDIR);
        }
        if !self
            .tmpfs_for(parent)
            .is_some_and(|m| matches!(m.kind, Kind::Tmpfs | Kind::Devtmpfs))
        {
            return Err(EOPNOTSUPP);
        }
        let metadata = self.new_mode(parent, S_IFSOCK, 0o777, umask)?;
        self.add(parent, name, metadata, &[])
    }

    pub fn tmpfs_mounts(&self) -> impl Iterator<Item = &Mount> {
        #[cfg(keruba_dynamic_disk)]
        let mounts = self.tmpfs.iter();
        #[cfg(not(keruba_dynamic_disk))]
        let mounts = self.tmpfs.iter().flatten();
        mounts.filter(|mount| mount.covered.is_some())
    }

    pub fn tmpfs_for(&self, node: Node) -> Option<&Mount> {
        let slot = self.inode(node).ok()?.tmpfs?;
        self.tmpfs_at_slot(slot)
    }

    fn tmpfs_at_slot(&self, slot: Slot) -> Option<&Mount> {
        #[cfg(keruba_dynamic_disk)]
        return self.tmpfs.get(slot);
        #[cfg(not(keruba_dynamic_disk))]
        self.tmpfs[slot_index(slot)].as_ref()
    }

    fn tmpfs_at_slot_mut(&mut self, slot: Slot) -> Option<&mut Mount> {
        #[cfg(keruba_dynamic_disk)]
        return self.tmpfs.get_mut(slot);
        #[cfg(not(keruba_dynamic_disk))]
        self.tmpfs[slot_index(slot)].as_mut()
    }

    pub fn tmpfs_covering(&self, node: Node) -> Option<&Mount> {
        self.tmpfs_mounts().find(|m| m.covered == Some(node))
    }

    pub fn on_tmpfs(&self, node: Node) -> bool {
        self.tmpfs_for(node).is_some()
    }

    pub fn on_detached_tmpfs(&self, node: Node) -> bool {
        self.tmpfs_for(node)
            .is_some_and(|mount| mount.covered.is_none())
    }

    pub fn directory_within(&self, mut node: Node, ancestor: Node) -> bool {
        while node != ancestor {
            if node == ROOT {
                return false;
            }
            let Ok(dir) = self.dir(node) else {
                return false;
            };
            if dir.parent == node {
                return false;
            }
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
        let parent = self.tmpfs_mount_parent(covered)?;
        if (!cfg!(feature = "large-root") && !self.on_ext4(covered)) || flags & !FLAGS != 0 {
            return Err(EOPNOTSUPP);
        }
        self.create_tmpfs(Some((covered, parent)), label, flags, options)?;
        Ok(())
    }

    fn tmpfs_mount_parent(&self, covered: Node) -> Result<Node> {
        #[cfg(feature = "xavier-kms")]
        if self.input.dynamic_sysfs(covered) {
            return Err(EBUSY);
        }
        let dir = self.dir(covered)?;
        #[cfg(all(feature = "large-root", keruba_dynamic_disk))]
        if self.proc_covering(covered).is_some() {
            return Err(EBUSY);
        }
        if covered == ROOT
            || covered.special()
            || self.on_detached_tmpfs(covered)
            || self
                .ext4_root()
                .is_some_and(|root| self.directory_within(root, covered))
            || dir.metadata.nlink == 0
            || self.tmpfs_mounts().any(|mount| {
                mount.root == covered
                    || mount
                        .covered
                        .is_some_and(|node| self.directory_within(node, covered))
            })
            || self
                .proc_root
                .is_some_and(|root| self.directory_within(root, covered))
        {
            return Err(EBUSY);
        }
        Ok(dir.parent)
    }

    fn create_tmpfs(
        &mut self,
        attachment: Option<(Node, Node)>,
        label: &[u8],
        flags: usize,
        options: Options,
    ) -> Result<Node> {
        #[cfg(not(keruba_dynamic_disk))]
        let mount_index = self.tmpfs.iter().position(Option::is_none).ok_or(EBUSY)?;
        if label.contains(&0) {
            return Err(EINVAL);
        }
        let label = Name::new(if label.is_empty() { b"tmpfs" } else { label })?;
        let mode = options.mode.unwrap_or(0o1777);
        #[cfg(keruba_dynamic_disk)]
        let pages = {
            let managed = || {
                self.heap_memory
                    .map_or(self.ram.len() as u64, |memory| memory().0)
            };
            match options.size {
                Some(Size::Bytes(bytes)) => bytes.div_ceil(PAGE),
                Some(Size::Blocks(blocks)) => blocks,
                Some(Size::Percent(percent)) => {
                    let bytes = u128::from(managed()) * u128::from(percent) / 100;
                    bytes.div_ceil(PAGE as u128) as usize
                }
                None => (managed() / PAGE as u64 / 2) as usize,
            }
        };
        #[cfg(not(keruba_dynamic_disk))]
        let pages = options
            .bytes
            .filter(|&n| n != 0)
            .unwrap_or(self.ram.len())
            .div_ceil(PAGE)
            .min(self.ram.len() / PAGE);
        #[cfg(not(keruba_dynamic_disk))]
        let inodes = options
            .inodes
            .filter(|&n| n != 0)
            .unwrap_or(MAX_INODES)
            .min(MAX_INODES);
        #[cfg(keruba_dynamic_disk)]
        let inodes = options.inodes.unwrap_or(0);
        #[cfg(keruba_dynamic_disk)]
        let slot = self.tmpfs.reserve_slot()?;
        let (index, root) = self.vacant_inode()?;
        let id = self.next_tmpfs_id;
        if id > MAX_ID {
            return Err(EOVERFLOW);
        }
        #[cfg(not(keruba_dynamic_disk))]
        let slot = Slot::new((mount_index + 1) as u8).expect("bounded tmpfs slot");
        self.publish_inode(
            index,
            Inode {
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
                parent: attachment.map_or(root, |(_, parent)| parent),
                tmpfs: Some(slot),
                ..Inode::EMPTY
            },
        );
        let mount = Mount {
            root,
            kind: Kind::Tmpfs,
            covered: attachment.map(|(covered, _)| covered),
            label,
            flags,
            pages,
            inodes,
            #[cfg(keruba_dynamic_disk)]
            used_inodes: 1,
            #[cfg(keruba_dynamic_disk)]
            used_pages: 0,
            mode,
            slot,
            id,
            readonly: false,
        };
        #[cfg(keruba_dynamic_disk)]
        self.tmpfs.insert(mount);
        #[cfg(not(keruba_dynamic_disk))]
        {
            self.tmpfs[mount_index] = Some(mount);
        }
        self.next_tmpfs_id = id + 1;
        Ok(root)
    }

    /// Mark a populated kernel-owned volatile filesystem read-only before
    /// returning to userspace.
    pub fn seal_tmpfs(&mut self, root: Node) -> Result<()> {
        self.tmpfs_at_root_mut(root)?.readonly = true;
        Ok(())
    }

    #[cfg(feature = "large-root")]
    pub fn create_detached_tmpfs(&mut self, label: &[u8], options: Options) -> Result<Node> {
        let root = self.create_tmpfs(None, label, 0, options)?;
        self.retain(root)?;
        Ok(root)
    }

    #[cfg(feature = "large-root")]
    pub fn attach_tmpfs(&mut self, root: Node, covered: Node) -> Result<()> {
        let eligible = self.tmpfs_for(root).is_some_and(|mount| {
            mount.root == root && mount.covered.is_none() && mount.kind == Kind::Tmpfs
        });
        if !eligible {
            return Err(EINVAL);
        }
        let parent = self.tmpfs_mount_parent(covered)?;
        self.tmpfs_at_root_mut(root)?.covered = Some(covered);
        self.inodes[usize::from(root.index)].parent = parent;
        Ok(())
    }

    #[cfg(feature = "large-root")]
    pub fn detach_tmpfs(&mut self, root: Node) -> Result<()> {
        if self.tmpfs_has_submounts(root) {
            return Err(EBUSY);
        }
        let mount = self.tmpfs_at_root_mut(root)?;
        if mount.kind != Kind::Tmpfs || mount.covered.is_none() {
            return Err(EINVAL);
        }
        mount.covered = None;
        self.inodes[usize::from(root.index)].parent = root;
        self.reap_detached_tmpfs(root);
        Ok(())
    }

    #[cfg(feature = "large-root")]
    pub fn set_tmpfs_flags(&mut self, root: Node, set: usize, clear: usize) -> Result<()> {
        #[cfg(any(keruba_file_alias, all(test, keruba_dynamic_disk)))]
        if set & MS_RDONLY != 0 && self.has_mapped_files(root) {
            return Err(16);
        }
        let mount = self.tmpfs_at_root_mut(root)?;
        if mount.kind != Kind::Tmpfs || (set | clear) & !(FLAGS | MS_RDONLY) != 0 {
            return Err(EINVAL);
        }
        mount.flags = (mount.flags & !clear) | set;
        Ok(())
    }

    #[cfg(feature = "large-root")]
    pub fn reconfigure_tmpfs(&mut self, root: Node, readonly: bool) -> Result<()> {
        #[cfg(any(keruba_file_alias, all(test, keruba_dynamic_disk)))]
        if readonly && self.has_mapped_files(root) {
            return Err(16);
        }
        let mount = self.tmpfs_at_root_mut(root)?;
        if mount.kind != Kind::Tmpfs {
            return Err(EINVAL);
        }
        mount.readonly = readonly;
        Ok(())
    }

    #[cfg(feature = "large-root")]
    pub fn tmpfs_has_submounts(&self, root: Node) -> bool {
        self.tmpfs_mounts().any(|mount| {
            mount
                .covered
                .is_some_and(|covered| self.directory_within(covered, root))
        }) || self
            .proc_root
            .is_some_and(|node| self.directory_within(node, root))
            || self
                .ext4_root()
                .is_some_and(|node| self.directory_within(node, root))
    }

    #[cfg(feature = "large-root")]
    pub(super) fn reap_detached_tmpfs(&mut self, root: Node) {
        let Some(mount) = self.tmpfs_for(root).filter(|m| m.covered.is_none()) else {
            return;
        };
        if !self
            .inodes
            .iter()
            .any(|i| i.tmpfs == Some(mount.slot) && i.refs != 0)
        {
            self.drop_tmpfs(mount.slot);
        }
    }

    pub fn set_tmpfs_kind(&mut self, root: Node, kind: Kind) -> Result<()> {
        self.tmpfs_at_root_mut(root)?.kind = kind;
        Ok(())
    }

    fn tmpfs_at_root_mut(&mut self, root: Node) -> Result<&mut Mount> {
        let mount = self
            .tmpfs_for(root)
            .filter(|m| m.root == root)
            .ok_or(EINVAL)?;
        self.tmpfs_at_slot_mut(mount.slot).ok_or(EINVAL)
    }

    pub fn umount_tmpfs(&mut self, root: Node) -> Result<()> {
        let mount = self
            .tmpfs_for(root)
            .filter(|m| m.root == root)
            .ok_or(EINVAL)?;
        let slot = mount.slot;
        #[cfg(all(feature = "large-root", keruba_dynamic_disk))]
        if self
            .proc_root
            .is_some_and(|node| self.directory_within(node, root))
        {
            return Err(EBUSY);
        }
        if self
            .ordinary_inodes()
            .any(|(_, i)| i.tmpfs == Some(slot) && i.refs != 0)
            || self.tmpfs_mounts().any(|other| {
                other
                    .covered
                    .is_some_and(|node| self.inode(node).is_ok_and(|i| i.tmpfs == Some(slot)))
            })
        {
            return Err(EBUSY);
        }
        self.drop_tmpfs(slot);
        Ok(())
    }

    fn drop_tmpfs(&mut self, slot: Slot) {
        self.notifications[0]
            .unmount(|node| self.inodes[usize::from(node.index)].tmpfs == Some(slot));
        for index in 0..self.entry_index_bound() {
            if self
                .entry(index)
                .is_some_and(|e| self.inodes[usize::from(e.parent.index)].tmpfs == Some(slot))
            {
                self.set_entry(index, None);
            }
        }
        #[cfg(keruba_dynamic_disk)]
        for index in 0..self.inode_index_bound() {
            if self
                .inodes
                .get(index)
                .is_some_and(|inode| inode.tmpfs == Some(slot))
            {
                self.pages.resize(index, 0);
                self.inodes.reclaim(index);
            }
        }
        #[cfg(not(keruba_dynamic_disk))]
        for (index, inode) in self.inodes[..MAX_INODES].iter_mut().enumerate() {
            if inode.tmpfs == Some(slot) {
                if inode.kind() == S_IFREG {
                    self.pages.resize(index, 0);
                }
                #[cfg(feature = "server-root")]
                self.resident.set(index, false);
                *inode = Inode {
                    generation: inode.generation,
                    ..Inode::EMPTY
                };
            }
        }
        #[cfg(keruba_dynamic_disk)]
        self.tmpfs.remove(slot);
        #[cfg(not(keruba_dynamic_disk))]
        {
            self.tmpfs[slot_index(slot)] = None;
        }
    }

    #[cfg(keruba_dynamic_disk)]
    pub(super) fn account_tmpfs(
        &mut self,
        slot: Option<Slot>,
        before: (usize, usize),
        after: (usize, usize),
    ) {
        // The unmounted root is published before its mount record is
        // installed. Initial counters include the new root directly.
        if let Some(mount) = slot.and_then(|slot| self.tmpfs_at_slot_mut(slot)) {
            mount.used_inodes = mount.used_inodes - before.0 + after.0;
            mount.used_pages = mount.used_pages - before.1.div_ceil(PAGE) + after.1.div_ceil(PAGE);
        }
    }

    #[cfg(keruba_dynamic_disk)]
    fn tmpfs_used(&self, slot: Slot, except: Option<usize>) -> (usize, usize) {
        let mount = self.tmpfs_at_slot(slot).expect("live tmpfs mount");
        if let Some(inode) = except
            .and_then(|i| self.inodes.get(i))
            .filter(|i| i.tmpfs == Some(slot))
        {
            return (
                mount.used_inodes - 1,
                mount.used_pages - inode.data.capacity.div_ceil(PAGE),
            );
        }
        (mount.used_inodes, mount.used_pages)
    }

    #[cfg(not(keruba_dynamic_disk))]
    fn tmpfs_used(&self, slot: Slot, except: Option<usize>) -> (usize, usize) {
        let mut inodes = 0;
        let mut pages = 0;
        for (i, inode) in self.ordinary_inodes() {
            if inode.tmpfs == Some(slot) && Some(i) != except {
                inodes += 1;
                pages += inode.data.capacity.div_ceil(PAGE);
            }
        }
        (inodes, pages)
    }

    pub(super) fn tmpfs_capacity(&self, m: &Mount) -> (usize, usize) {
        let (used_inodes, used_pages) = self.tmpfs_used(m.slot, None);
        #[cfg(keruba_dynamic_disk)]
        let ram_free = self.heap_memory.map_or_else(
            || (self.ram.len() - self.inodes.bytes_held()) / PAGE,
            |memory| usize::try_from(memory().1 / PAGE as u64).unwrap_or(usize::MAX),
        );
        #[cfg(not(keruba_dynamic_disk))]
        let ram_free = {
            let ram_bytes = self.inodes.iter().map(|i| i.data.capacity).sum::<usize>();
            (self.ram.len() - ram_bytes) / PAGE
        };
        #[cfg(keruba_dynamic_disk)]
        let free_inodes = if m.inodes == 0 {
            0
        } else {
            m.inodes - used_inodes
        };
        #[cfg(not(keruba_dynamic_disk))]
        let inode_free = self.inodes[..MAX_INODES]
            .iter()
            .filter(|i| i.metadata.mode == 0 && i.generation < u32::MAX)
            .count();
        #[cfg(not(keruba_dynamic_disk))]
        let free_inodes = (m.inodes - used_inodes).min(inode_free);
        let free_pages = m.remaining_pages(used_pages).min(ram_free);
        #[cfg(keruba_dynamic_disk)]
        let free_pages = if m.pages == 0 { 0 } else { free_pages };
        (free_inodes, free_pages)
    }

    #[cfg(keruba_dynamic_disk)]
    pub(super) fn check_tmpfs_new_link(&self, slot: Slot) -> Result<()> {
        let mount = self.tmpfs_at_slot(slot).expect("live mount");
        // Shmem accounts the inode once and each additional hard link as
        // an inode allocation. The initial link of a tmpfile is included.
        if mount.inodes != 0 && mount.used_inodes >= mount.inodes {
            return Err(ENOSPC);
        }
        Ok(())
    }

    pub(super) fn tmpfs_create_limit(&self, m: &Mount, mode: u32, len: usize) -> Result<()> {
        if matches!(mode & S_IFMT, S_IFCHR | S_IFBLK)
            && (m.kind != Kind::Devtmpfs || m.flags & MS_NODEV != 0)
        {
            return Err(EOPNOTSUPP);
        }
        let (used_inodes, used_pages) = self.tmpfs_used(m.slot, None);
        let quota_full = m.inodes != 0 && used_inodes >= m.inodes;
        if quota_full || len.div_ceil(PAGE) > m.remaining_pages(used_pages) {
            return Err(ENOSPC);
        }
        Ok(())
    }

    pub(super) fn tmpfs_data_limit(&self, slot: Slot, index: usize) -> usize {
        let m = self.tmpfs_at_slot(slot).expect("live mount");
        let (_, used_pages) = self.tmpfs_used(slot, Some(index));
        m.remaining_pages(used_pages).saturating_mul(PAGE)
    }
}

#[cfg(all(test, feature = "large-root"))]
mod tests {
    use super::*;

    #[test]
    fn detached_tmpfs_is_private_until_attach_and_reclaimed_after_final_reference() {
        let mut ram = [0; 16 * PAGE];
        let mut fs = Vfs::new(&mut ram);
        let covered = fs.mkdir(ROOT, b"covered", 0o755, 0).unwrap();
        let root = fs
            .create_detached_tmpfs(b"private", Options::parse(b"mode=0700,size=8k").unwrap())
            .unwrap();
        let file = new_file(&mut fs, root, b"before");
        assert_eq!(fs.lookup(ROOT, b"covered/before", true), Err(ENOENT));
        assert_eq!(fs.chdir(root, b".."), Ok(root));
        assert_eq!(fs.tmpfs_mounts().count(), 0);
        let nested = fs.mkdir(root, b"nested", 0o755, 0).unwrap();
        assert_eq!(
            fs.mount_tmpfs(nested, b"nested", 0, Options::default()),
            Err(EBUSY)
        );
        fs.symlink(b"before", root, b"link").unwrap();
        fs.set_tmpfs_flags(root, MS_NOSYMFOLLOW | MS_NOEXEC, 0)
            .unwrap();
        assert_eq!(fs.lookup(root, b"link", true), Err(ELOOP));
        assert!(fs.lookup(root, b"link", false).is_ok());
        assert!(fs.noexec(file));
        fs.write(file, 0, b"data", false).unwrap();
        fs.reconfigure_tmpfs(root, true).unwrap();
        fs.set_tmpfs_flags(root, 0, MS_RDONLY).unwrap();
        assert_eq!(fs.write(file, 0, b"bad", false), Err(30));

        fs.attach_tmpfs(root, covered).unwrap();
        assert_eq!(fs.lookup(ROOT, b"covered/before", true), Ok(file));
        assert_eq!(fs.chdir(root, b".."), Ok(ROOT));
        assert_eq!(fs.tmpfs_mounts().count(), 1);
        fs.detach_tmpfs(root).unwrap();
        assert_eq!(fs.lookup(ROOT, b"covered/before", true), Err(ENOENT));
        assert_eq!(fs.chdir(root, b".."), Ok(root));
        fs.release(root).unwrap();
        let mut data = [0; 4];
        assert_eq!(fs.read(file, 0, &mut data), Ok(4));
        assert_eq!(&data, b"data");
        fs.release(file).unwrap();
        assert_eq!(fs.stat(root), Err(ENOENT));
        assert_eq!(fs.stat(file), Err(ENOENT));
    }

    fn new_file(fs: &mut Vfs<'_>, root: Node, path: &[u8]) -> Node {
        fs.open(
            root,
            path,
            OpenOptions {
                read: true,
                write: true,
                create: true,
                exclusive: true,
                mode: 0o755,
                ..OpenOptions::default()
            },
        )
        .unwrap()
    }

    fn mount(fs: &mut Vfs<'_>, parent: Node, name: &[u8], flags: usize, opts: &[u8]) -> Node {
        let covered = fs.mkdir(parent, name, 0o750, 0).unwrap();
        fs.mount_tmpfs(covered, name, flags, Options::parse(opts).unwrap())
            .unwrap();
        fs.chdir(parent, name).unwrap()
    }

    #[test]
    fn mounts_have_separate_quotas_flags_and_open_references() {
        let mut ram = [0; 16 * PAGE];
        let mut fs = Vfs::new(&mut ram);
        let run = mount(
            &mut fs,
            ROOT,
            b"run",
            MS_STRICTATIME | MS_NOEXEC,
            b"size=4k,nr_inodes=2,mode=0755",
        );
        let dev = fs.mkdir(ROOT, b"dev", 0o755, 0).unwrap();
        let shm = mount(&mut fs, dev, b"shm", MS_NOATIME, b"size=8k,nr_inodes=3");
        let tmp = mount(&mut fs, ROOT, b"tmp", MS_RELATIME, b"size=20%");
        let run_id = fs.tmpfs_for(run).unwrap().id();
        let shm_id = fs.tmpfs_for(shm).unwrap().id();
        assert_ne!(run_id, shm_id);
        assert_ne!(shm_id, fs.tmpfs_for(tmp).unwrap().id());
        assert_eq!(fs.stat(run).unwrap().mode, S_IFDIR | 0o755);
        assert_eq!(fs.statfs(run).unwrap().id, u64::from(run_id));
        assert_eq!(fs.statfs(shm).unwrap().id, u64::from(shm_id));
        assert_eq!(fs.statfs(shm).unwrap().flags, 1 << 10);
        assert_eq!(fs.statfs(tmp).unwrap().flags, 1 << 12);
        #[cfg(not(keruba_dynamic_disk))]
        assert_eq!(fs.statfs(tmp).unwrap().blocks, 16);
        #[cfg(keruba_dynamic_disk)]
        assert_eq!(fs.statfs(tmp).unwrap().blocks, 4);

        let a = new_file(&mut fs, run, b"a");
        let b = new_file(&mut fs, shm, b"b");
        assert_eq!(fs.tmpfs_for(a).unwrap().id(), run_id);
        assert_eq!(fs.tmpfs_for(b).unwrap().id(), shm_id);
        assert_eq!(fs.mkdir(run, b"full", 0o755, 0), Err(ENOSPC));
        assert_eq!(
            fs.write(a, 0, &[b'a'; PAGE + 1], false),
            Ok((PAGE, PAGE as u64))
        );
        assert_eq!(
            fs.write(b, 0, &[b'b'; 2 * PAGE], false),
            Ok((2 * PAGE, 2 * PAGE as u64))
        );
        assert_eq!(fs.statfs(run).unwrap().free_files, 0);
        assert_eq!(fs.statfs(shm).unwrap().free_files, 1);
        assert_eq!(fs.statfs(shm).unwrap().free, 0);
        assert_eq!(fs.access(a, 1), Err(EACCES));
        assert_eq!(fs.access(b, 1), Ok(()));
        assert_eq!(fs.link(a, shm, b"alias"), Err(18));
        assert_eq!(fs.rename(run, b"a", shm, b"moved"), Err(18));
        assert_eq!(fs.exchange(run, b"a", shm, b"b"), Err(18));

        let before = fs.stat(b).unwrap().atime;
        let time = Timespec { sec: 1234, nsec: 0 };
        fs.set_now(time);
        fs.accessed(a).unwrap();
        fs.accessed(b).unwrap();
        assert_eq!(fs.stat(a).unwrap().atime, time);
        assert_eq!(fs.stat(b).unwrap().atime, before);
        assert_eq!(fs.umount_tmpfs(run), Err(EBUSY));
        fs.release(a).unwrap();
        fs.umount_tmpfs(run).unwrap();
        assert_eq!(fs.stat(a), Err(ENOENT));
        assert_eq!(fs.tmpfs_for(b).unwrap().id(), shm_id);
        assert_eq!(fs.regular(b).unwrap(), &[b'b'; 2 * PAGE]);
        assert_eq!(fs.umount_tmpfs(shm), Err(EBUSY));
        fs.release(b).unwrap();
        fs.umount_tmpfs(shm).unwrap();
        assert_eq!(fs.tmpfs_mounts().count(), 1);
        assert!(fs.tmpfs_for(tmp).is_some());
    }

    #[test]
    fn nested_mounts_reveal_covered_entries_and_pin_the_parent_mount() {
        let mut fs = Vfs::new(&mut []);
        let state = fs.mkdir(ROOT, b"state", 0o755, 0).unwrap();
        let run = mount(&mut fs, state, b"run", 0, b"");
        assert_eq!(
            fs.mount_tmpfs(state, b"would-hide-run", 0, Options::default()),
            Err(EBUSY)
        );
        let covered = fs.mkdir(run, b"nested", 0o700, 0).unwrap();
        let hidden = fs.mkdir(covered, b"existing", 0o700, 0).unwrap();
        fs.mount_tmpfs(covered, b"nested", 0, Options::default())
            .unwrap();
        let nested = fs.chdir(run, b"nested").unwrap();
        assert_eq!(fs.chdir(nested, b".."), Ok(run));
        assert_eq!(fs.chdir(nested, b"existing"), Err(ENOENT));
        assert_eq!(fs.unlink(run, b"nested", true), Err(EBUSY));
        assert_eq!(fs.umount_tmpfs(run), Err(EBUSY));
        assert_eq!(fs.umount_tmpfs(covered), Err(EINVAL));
        assert_eq!(
            fs.mount_tmpfs(nested, b"another", 0, Options::default()),
            Err(EBUSY)
        );
        let inside = fs.mkdir(nested, b"inside", 0o755, 0).unwrap();
        let mut path = [0; 64];
        let len = fs.getcwd(inside, &mut path).unwrap();
        assert_eq!(&path[..len], b"/state/run/nested/inside\0");
        fs.umount_tmpfs(nested).unwrap();
        assert_eq!(fs.chdir(run, b"nested/existing"), Ok(hidden));
        assert_eq!(fs.stat(inside), Err(ENOENT));
        fs.umount_tmpfs(run).unwrap();
        assert_eq!(fs.tmpfs_mounts().count(), 0);
    }

    #[test]
    #[cfg(not(keruba_dynamic_disk))]
    fn bounded_slots_recycle_without_reusing_a_mount_identity() {
        let mut fs = Vfs::new(&mut []);
        let mountpoints: Vec<_> = (0..=SLOTS)
            .map(|i| {
                fs.mkdir(ROOT, format!("mnt{i}").as_bytes(), 0o750, 0)
                    .unwrap()
            })
            .collect();
        for &node in &mountpoints[..SLOTS] {
            fs.mount_tmpfs(node, b"", 0, Options::default()).unwrap();
        }
        let first = fs.chdir(ROOT, b"mnt0").unwrap();
        let max_old = fs.tmpfs_mounts().map(Mount::id).max().unwrap();
        assert_eq!(
            fs.mount_tmpfs(mountpoints[SLOTS], b"", 0, Options::default()),
            Err(EBUSY)
        );
        fs.umount_tmpfs(first).unwrap();
        fs.mount_tmpfs(mountpoints[SLOTS], b"", 0, Options::default())
            .unwrap();
        assert_eq!(fs.tmpfs_mounts().count(), SLOTS);
        assert!(fs.tmpfs_covering(mountpoints[SLOTS]).unwrap().id() > max_old);
        assert!(fs.tmpfs_for(first).is_none());
    }

    #[test]
    fn typed_mounts_can_be_populated_then_sealed_readonly() {
        let mut ram = [0; PAGE];
        let mut fs = Vfs::new(&mut ram);
        let sys = mount(&mut fs, ROOT, b"sys", MS_NODEV | MS_NOEXEC, b"mode=0755");
        fs.set_tmpfs_kind(sys, Kind::Sysfs).unwrap();
        let attr = new_file(&mut fs, sys, b"online");
        fs.write(attr, 0, b"0\n", false).unwrap();
        assert_eq!(fs.seal_tmpfs(attr), Err(EINVAL));
        fs.seal_tmpfs(sys).unwrap();
        assert_eq!(fs.statfs(attr).unwrap().magic, 0x62656572);
        assert!(fs.statfs(attr).unwrap().readonly);
        assert_eq!(fs.regular(attr), Ok(&b"0\n"[..]));
        assert_eq!(fs.write(attr, 0, b"1", false), Err(30));
        assert_eq!(fs.chmod(attr, 0o600), Err(30));
        assert_eq!(fs.mkdir(sys, b"read-only", 0o755, 0), Err(30));
    }
}

#[cfg(all(test, keruba_dynamic_disk))]
mod dynamic_tests {
    use super::*;

    fn mounted(options: &[u8]) -> (Vfs<'static>, Node) {
        mounted_with_memory(options, || (1 << 45, 1 << 44))
    }

    fn mounted_with_memory(options: &[u8], memory: fn() -> (u64, u64)) -> (Vfs<'static>, Node) {
        let mut fs = Vfs::new_disk_heap(memory);
        let mut disk = crate::ext4::tests::image(256);
        let root = fs.mkdir(ROOT, b"disk", 0o755, 0).unwrap();
        fs.mount_ext4(root, &mut disk, false).unwrap();
        let covered = fs.mkdir(root, b"run", 0o755, 0).unwrap();
        fs.mount_tmpfs(covered, b"tmpfs", 0, Options::parse(options).unwrap())
            .unwrap();
        let tmp = fs.chdir(root, b"run").unwrap();
        (fs, tmp)
    }

    fn create(fs: &mut Vfs<'_>, dir: Node, name: &[u8]) -> Result<Node> {
        fs.open(
            dir,
            name,
            OpenOptions {
                read: true,
                write: true,
                create: true,
                exclusive: true,
                mode: 0o600,
                ..OpenOptions::default()
            },
        )
    }

    #[cfg(feature = "large-root")]
    #[test]
    fn tmpfs_unmount_waits_for_nested_mounts_and_shared_aliases() {
        let mut fs = Vfs::new_disk_heap(|| (64 << 20, 64 << 20));
        let covered = fs.mkdir(ROOT, b"run", 0o755, 0).unwrap();
        fs.mount_tmpfs(covered, b"tmpfs", 0, Options::default())
            .unwrap();
        let run = fs.chdir(ROOT, b"run").unwrap();
        let nested_cover = fs.mkdir(run, b"nested", 0o755, 0).unwrap();
        fs.mount_tmpfs(nested_cover, b"nested", 0, Options::default())
            .unwrap();
        let nested = fs.chdir(run, b"nested").unwrap();
        assert_eq!(fs.umount_tmpfs(run), Err(EBUSY));
        assert_eq!(fs.detach_tmpfs(run), Err(EBUSY));
        assert_ne!(nested, nested_cover);
        fs.umount_tmpfs(nested).unwrap();

        let file = create(&mut fs, run, b"mapped").unwrap();
        fs.write(file, 0, b"bytes", false).unwrap();
        fs.pin_shared(file, 1).unwrap();
        fs.release(file).unwrap();
        assert_eq!(fs.reconfigure_tmpfs(run, true), Err(EBUSY));
        assert_eq!(fs.set_tmpfs_flags(run, MS_RDONLY, 0), Err(EBUSY));
        assert_eq!(fs.umount_tmpfs(run), Err(EBUSY));
        fs.unpin_shared(file);
        fs.reconfigure_tmpfs(run, true).unwrap();
        assert!(fs.statfs(run).unwrap().readonly);
        assert_eq!(fs.write(file, 0, b"bytes", false), Err(30));
        fs.umount_tmpfs(run).unwrap();
        assert_eq!(fs.chdir(ROOT, b"run"), Ok(covered));
    }

    #[test]
    fn many_tmpfs_mounts_keep_their_paths_and_reuse_device_slots() {
        const COUNT: usize = 260;
        let mut fs = Vfs::new_disk_heap(|| (64 << 20, 64 << 20));
        let mut disk = crate::ext4::tests::image(1024);
        let root = fs.mkdir(ROOT, b"disk", 0o755, 0).unwrap();
        fs.mount_ext4(root, &mut disk, false).unwrap();
        fs.next_tmpfs_id = u64::from(MAX_MINOR) - 2;
        let quota = Options::parse(b"nr_inodes=4,size=4k").unwrap();
        let mut mounts = std::vec::Vec::new();
        let mut minors = std::collections::BTreeSet::new();
        for n in 0..COUNT {
            let name = std::format!("m{n}");
            let covered = fs.mkdir(root, name.as_bytes(), 0o755, 0).unwrap();
            if n == 1 {
                let original = create(&mut fs, covered, b"original").unwrap();
                fs.release(original).unwrap();
            }
            fs.mount_tmpfs(covered, name.as_bytes(), 0, quota).unwrap();
            let node = fs.chdir(root, name.as_bytes()).unwrap();
            let identity = fs.mount_identity(node, None);
            assert!(minors.insert(identity.minor));
            assert_eq!(fs.statfs(node).unwrap().free_files, 3);
            assert_eq!(fs.chdir(node, b".."), Ok(root));
            mounts.push((name, covered, node, identity));
        }
        assert_eq!(fs.tmpfs_mounts().count(), COUNT);
        assert_eq!(fs.umount_ext4(root, &mut disk, &mut []), Err(EBUSY));
        let (_, covered, middle, old_id) = &mounts[1];
        let (_, _, last, last_id) = mounts.last().unwrap();
        assert!(last_id.minor > u32::from(u8::MAX));
        assert!(last_id.id > u64::from(MAX_MINOR));

        let inside = fs.mkdir(*middle, b"inside", 0o755, 0).unwrap();
        let file = create(&mut fs, inside, b"held").unwrap();
        fs.write(file, 0, b"data", false).unwrap();
        assert_eq!(fs.statfs(*middle).unwrap().free, 0);
        assert_eq!(fs.statfs(*last).unwrap().free, 1);
        assert_eq!(fs.link(file, *last, b"foreign"), Err(18));
        assert_eq!(fs.lookup(ROOT, b"disk/m1/inside/held", false), Ok(file));
        let mut path = [0; 64];
        let len = fs.getcwd(inside, &mut path).unwrap();
        assert_eq!(&path[..len], b"/disk/m1/inside\0");
        assert_eq!(fs.umount_tmpfs(*middle), Err(EBUSY));
        fs.release(file).unwrap();
        fs.umount_tmpfs(*middle).unwrap();
        assert_eq!(fs.stat(*middle), Err(ENOENT));
        assert_eq!(fs.stat(file), Err(ENOENT));
        assert_eq!(fs.chdir(root, b"m1"), Ok(*covered));
        assert!(fs.lookup(root, b"m1/original", false).is_ok());

        fs.mount_tmpfs(*covered, b"replacement", 0, quota).unwrap();
        let replacement = fs.chdir(root, b"m1").unwrap();
        let replacement_id = fs.mount_identity(replacement, None);
        assert_ne!(replacement, *middle);
        assert_eq!(replacement_id.minor, old_id.minor);
        assert!(replacement_id.id > last_id.id);
        assert_eq!(fs.statfs(replacement).unwrap().free_files, 3);
        assert_eq!(fs.statfs(replacement).unwrap().free, 1);
        assert_eq!(fs.tmpfs_mounts().count(), COUNT);

        for (n, (name, _, node, identity)) in mounts.iter().enumerate() {
            if n != 1 {
                assert_eq!(fs.chdir(root, name.as_bytes()), Ok(*node));
                assert_eq!(fs.mount_identity(*node, None), *identity);
                fs.umount_tmpfs(*node).unwrap();
            }
        }
        fs.umount_tmpfs(replacement).unwrap();
        assert_eq!(fs.tmpfs_mounts().count(), 0);
        assert!(fs.on_ext4(root));
    }

    #[test]
    fn failed_mount_reservations_leave_the_cover_and_id_available() {
        let mut fs = Vfs::new_disk_heap(|| (64 << 20, 64 << 20));
        let mut disk = crate::ext4::tests::image(256);
        let root = fs.mkdir(ROOT, b"disk", 0o755, 0).unwrap();
        fs.mount_ext4(root, &mut disk, false).unwrap();
        let covered = fs.mkdir(root, b"covered", 0o755, 0).unwrap();
        let id = fs.next_tmpfs_id;
        for reservations in [0, 1] {
            dynamic::fail_after(reservations);
            assert_eq!(
                fs.mount_tmpfs(covered, b"test", 0, Options::default()),
                Err(ENOSPC)
            );
            assert_eq!(fs.tmpfs_mounts().count(), 0);
            assert_eq!(fs.chdir(root, b"covered"), Ok(covered));
            assert_eq!(fs.next_tmpfs_id, id);
        }
        let generation = fs.last_inode_generation;
        fs.last_inode_generation = PROC_STAT_INODE_BASE - 1;
        assert_eq!(
            fs.mount_tmpfs(covered, b"test", 0, Options::default()),
            Err(EOVERFLOW)
        );
        assert_eq!(fs.chdir(root, b"covered"), Ok(covered));
        assert_eq!(fs.next_tmpfs_id, id);
        fs.last_inode_generation = generation;

        fs.mount_tmpfs(covered, b"test", 0, Options::default())
            .unwrap();
        let node = fs.chdir(root, b"covered").unwrap();
        assert_eq!(fs.tmpfs_for(node).unwrap().id(), id);
        assert_eq!(fs.tmpfs_for(node).unwrap().minor(), FIRST_MINOR);
    }

    #[test]
    fn size_options_resolve_against_total_managed_memory_at_mount() {
        let memory = || ((33 * PAGE) as u64, (7 * PAGE) as u64);
        for (options, pages) in [
            (b"".as_slice(), 16),
            (b"size=25%", 9),
            (b"size=100%", 33),
            (b"size=4m", 1024),
            (b"size=25%,nr_blocks=2", 2),
            (b"nr_blocks=2,size=25%", 9),
        ] {
            let (fs, tmp) = mounted_with_memory(options, memory);
            let stats = fs.statfs(tmp).unwrap();
            assert_eq!((stats.blocks, stats.free), (pages, pages.min(7)));
            assert_eq!((stats.files, stats.free_files), (0, 0));
            let root = fs.statfs(ROOT).unwrap();
            assert_eq!((root.blocks, root.free), (33, 7));
        }
        assert_eq!(Options::parse(b"size=101%").err(), Some(EINVAL));
        let wide = std::format!("nr_blocks={}", usize::MAX);
        let (mut fs, tmp) = mounted_with_memory(wide.as_bytes(), memory);
        assert_eq!(fs.statfs(tmp).unwrap().blocks, u64::MAX);
        let file = create(&mut fs, tmp, b"file").unwrap();
        assert_eq!(fs.write(file, 0, b"one page", false), Ok((8, 8)));
    }

    #[test]
    fn zero_blocks_are_unlimited_but_a_finite_quota_still_applies() {
        let memory = || ((33 * PAGE) as u64, (7 * PAGE) as u64);
        for options in [b"size=0".as_slice(), b"size=0%", b"nr_blocks=0"] {
            let (mut fs, tmp) = mounted_with_memory(options, memory);
            let stats = fs.statfs(tmp).unwrap();
            assert_eq!((stats.blocks, stats.free, stats.available), (0, 0, 0));
            let file = create(&mut fs, tmp, b"unlimited").unwrap();
            let offset = 8u64 << 30;
            assert_eq!(fs.write(file, offset, b"x", false), Ok((1, offset + 1)));
            assert_eq!(fs.blocks(file), Ok(8));
        }

        let (mut fs, tmp) = mounted_with_memory(b"nr_blocks=1", memory);
        let file = create(&mut fs, tmp, b"limited").unwrap();
        assert_eq!(fs.write(file, 0, b"x", false), Ok((1, 1)));
        assert_eq!(fs.write(file, PAGE as u64, b"y", false), Err(ENOSPC));
        let stats = fs.statfs(tmp).unwrap();
        assert_eq!((stats.blocks, stats.free), (1, 0));
    }

    #[test]
    fn inode_and_block_counts_use_the_full_statfs_abi_width() {
        for data in [b"".as_slice(), b"nr_inodes=0"] {
            let (mut fs, tmp) = mounted(data);
            let stats = fs.statfs(tmp).unwrap();
            assert_eq!((stats.files, stats.free_files), (0, 0));
            assert_eq!(stats.blocks, 1 << 32);
            assert_eq!(stats.free, 1 << 32);
            assert_eq!(fs.statfs(ROOT).unwrap().blocks, 1 << 33);
            let file = create(&mut fs, tmp, b"unlimited").unwrap();
            fs.link(file, tmp, b"alias").unwrap();
            assert_eq!(fs.statfs(tmp), Ok(stats));
        }
        let option = std::format!("nr_inodes={}", usize::MAX);
        let (mut fs, tmp) = mounted(option.as_bytes());
        let stats = fs.statfs(tmp).unwrap();
        assert_eq!((stats.files, stats.free_files), (u64::MAX, u64::MAX - 1));
        let file = create(&mut fs, tmp, b"wide").unwrap();
        fs.link(file, tmp, b"alias").unwrap();
        assert_eq!(fs.statfs(tmp).unwrap().free_files, u64::MAX - 3);
    }

    #[test]
    fn tmpfs_quota_charges_additional_links_and_last_open_inode() {
        let (mut fs, tmp) = mounted(b"nr_inodes=3");
        let free = |fs: &Vfs<'_>| fs.statfs(tmp).unwrap().free_files;
        assert_eq!(free(&fs), 2);
        let file = create(&mut fs, tmp, b"file").unwrap();
        assert_eq!(free(&fs), 1);
        fs.link(file, tmp, b"alias").unwrap();
        assert_eq!(free(&fs), 0);
        assert_eq!(fs.link(file, tmp, b"alias"), Err(EEXIST));
        assert_eq!(fs.link(file, tmp, b"extra"), Err(ENOSPC));
        assert_eq!(create(&mut fs, tmp, b"other"), Err(ENOSPC));
        fs.unlink(tmp, b"alias", false).unwrap();
        assert_eq!(free(&fs), 1);

        let temporary = fs
            .tmpfile(
                tmp,
                OpenOptions {
                    write: true,
                    directory: true,
                    mode: 0o600,
                    ..OpenOptions::default()
                },
            )
            .unwrap()
            .node();
        assert_eq!(free(&fs), 0);
        fs.link(temporary, tmp, b"replacement").unwrap();
        assert_eq!(free(&fs), 0);
        fs.rename(tmp, b"file", tmp, b"replacement").unwrap();
        assert_eq!(fs.stat(temporary).unwrap().nlink, 0);
        assert_eq!(free(&fs), 0);
        fs.release(temporary).unwrap();
        assert_eq!(free(&fs), 1);
        fs.unlink(tmp, b"replacement", false).unwrap();
        assert_eq!(free(&fs), 1);
        fs.release(file).unwrap();
        assert_eq!(free(&fs), 2);
    }

    #[test]
    fn tmpfs_link_counts_and_namespace_exceed_sixteen_bits() {
        const COUNT: usize = u16::MAX as usize + 1;
        let (mut fs, tmp) = mounted(b"");
        let directory = fs.mkdir(tmp, b"dirs", 0o755, 0).unwrap();
        let aliases = fs.mkdir(tmp, b"links", 0o755, 0).unwrap();
        let file = create(&mut fs, aliases, b"file").unwrap();
        for n in 0..COUNT {
            let name = std::format!("n{n}");
            fs.mkdir(directory, name.as_bytes(), 0o755, 0).unwrap();
            fs.link(file, aliases, name.as_bytes()).unwrap();
        }
        assert_eq!(fs.stat(directory).unwrap().nlink, COUNT as u32 + 2);
        assert_eq!(fs.stat(file).unwrap().nlink, COUNT as u32 + 1);
        let wide = fs.lookup(directory, b"n65535", false).unwrap();
        assert!(fs.stat(wide).unwrap().ino > u16::MAX.into());
        assert_eq!(fs.statfs(tmp).unwrap().free_files, 0);

        fs.rename(directory, b"n65535", tmp, b"moved").unwrap();
        assert_eq!(fs.stat(directory).unwrap().nlink, COUNT as u32 + 1);
        assert_eq!(fs.lookup(tmp, b"moved", false), Ok(wide));
        fs.unlink(aliases, b"n65535", false).unwrap();
        assert_eq!(fs.stat(file).unwrap().nlink, COUNT as u32);
        fs.release(file).unwrap();
        fs.umount_tmpfs(tmp).unwrap();
        assert_eq!(fs.stat(file), Err(ENOENT));
        assert_eq!(fs.stat(wide), Err(ENOENT));
    }
}
