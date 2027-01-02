//! VFS for the Linux personality. The optional disk profile uses
//! the same inode cache, path walker and open descriptions for ext4.
//!
//! RAM namespace storage can grow on demand. A node identifies an inode
//! incarnation. An open-file description holds a reference independent of
//! directory links. File contents can use a caller-provided arena or come
//! from the runtime heap. The disk profile can
//! also operate on ranges without a resident copy.

#[cfg(keruba_xavier_raw)]
mod block;
#[cfg(feature = "large-root")]
pub mod cgroup;
#[cfg(feature = "disk")]
pub mod disk;
#[cfg(keruba_dynamic_ram)]
mod dynamic;
#[path = "vfs/info.rs"]
pub mod info;
#[cfg(feature = "disk")]
pub mod inotify;
#[cfg(feature = "xavier-kms")]
mod input;
pub mod memfd;
#[cfg(not(keruba_dynamic_ram))]
#[path = "vfs/pages.rs"]
mod pages;
mod publish;
#[cfg(keruba_fixed_server)]
mod resident;
pub mod resolve;
#[cfg(any(keruba_file_alias, all(test, keruba_dynamic_disk)))]
mod shared;
mod space;
pub use space::FsStats;
#[cfg(keruba_dynamic_ram)]
type FsCount = u64;
#[cfg(not(keruba_dynamic_ram))]
type FsCount = u32;
#[cfg(not(keruba_dynamic_ram))]
mod tables;
#[cfg(feature = "disk")]
pub mod tmpfs;
#[cfg(not(keruba_dynamic_ram))]
use core::num::NonZeroU32 as NodeGeneration;
#[cfg(keruba_dynamic_ram)]
use core::num::NonZeroU64 as NodeGeneration;
#[cfg(keruba_dynamic_ram)]
use dynamic::{Cow, Entries, HeapFile, Inodes, Pages};
#[cfg(not(keruba_dynamic_ram))]
use pages::Pages;
#[cfg(all(keruba_separate_tables, target_os = "none"))]
pub use tables::KernelTables;

pub type Result<T> = core::result::Result<T, i32>;

const EPERM: i32 = 1;
const ENOENT: i32 = 2;
const ENXIO: i32 = 6;
const EACCES: i32 = 13;
const EBUSY: i32 = 16;
const EEXIST: i32 = 17;
const ENOTDIR: i32 = 20;
const EISDIR: i32 = 21;
const EINVAL: i32 = 22;
const ENOSPC: i32 = 28;
#[cfg(keruba_xavier_raw)]
const EROFS: i32 = 30;
#[cfg(keruba_dynamic_ram)]
const EMLINK: i32 = 31;
const ESPIPE: i32 = 29;
const ERANGE: i32 = 34;
const ENAMETOOLONG: i32 = 36;
const ENOTEMPTY: i32 = 39;
const ELOOP: i32 = 40;
const EOVERFLOW: i32 = 75;

pub const S_IFMT: u32 = 0o170000;
pub const S_IFDIR: u32 = 0o040000;
pub const S_IFREG: u32 = 0o100000;
pub const S_IFLNK: u32 = 0o120000;
pub const S_IFCHR: u32 = 0o020000;
#[cfg(any(feature = "disk", keruba_xavier_raw))]
pub const S_IFBLK: u32 = 0o060000;
const PERMS: u32 = 0o7777;
const S_ISGID: u32 = 0o2000;
const S_ISUID: u32 = 0o4000;
const NAME_MAX: usize = 255;
const PATH_MAX: usize = 4096;
const MAX_SYMLINKS: usize = 40;
pub const MS_RDONLY: usize = 1;
pub const MS_NOSUID: usize = 2;
pub const MS_NODEV: usize = 4;
pub const MS_NOEXEC: usize = 8;
// The large initrd and disk profiles admit a full applet directory
// and distribution userspace. Synthetic /proc entries have separate slots.
#[cfg(not(keruba_dynamic_ram))]
const MAX_INODES: usize = if cfg!(feature = "server-root") {
    60_000
} else if cfg!(feature = "large-root") {
    8192
} else if cfg!(keruba_separate_tables) {
    1024
} else {
    128
};
#[cfg(not(keruba_dynamic_ram))]
const MAX_DIRENTS: usize = if cfg!(feature = "server-root") {
    60_000
} else if cfg!(feature = "large-root") {
    8192
} else if cfg!(keruba_separate_tables) {
    1536
} else {
    192
};
#[cfg(not(keruba_dynamic_ram))]
const _: () = assert!(MAX_INODES + info::SLOTS <= u16::MAX as usize);

#[cfg(not(keruba_dynamic_ram))]
const PROC_INODE_BASE: usize = MAX_INODES;
#[cfg(keruba_dynamic_ram)]
const PROC_INODE_BASE: usize = 1 << (usize::BITS - 1);
// Keep reported synthetic inode numbers disjoint from heap generations.
const PROC_STAT_INODE_BASE: u64 = 1 << 62;
const _: () = assert!(info::SLOTS <= 1 << 16);

// A proc directory has only synthetic children in the dynamic RAM profile.
#[cfg(not(keruba_dynamic_ram))]
const PROC_DIRENT_BASE: usize = MAX_DIRENTS;
#[cfg(keruba_dynamic_ram)]
const PROC_DIRENT_BASE: usize = 0;

#[cfg(not(keruba_dynamic_ram))]
type InodeIndex = u16;
#[cfg(keruba_dynamic_ram)]
type InodeIndex = usize;
#[cfg(not(keruba_dynamic_ram))]
type InodeGeneration = u32;
#[cfg(keruba_dynamic_ram)]
type InodeGeneration = u64;
#[cfg(not(keruba_dynamic_ram))]
type InodeRefs = u16;
#[cfg(keruba_dynamic_ram)]
type InodeRefs = usize;
#[cfg(all(feature = "large-root", not(keruba_dynamic_ram)))]
#[path = "vfs/namespace.rs"]
mod namespace;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Node {
    index: InodeIndex,
    // A published node always has a generation. Retaining that invariant in
    // its type lets the directory table store empty slots without a tag.
    generation: NodeGeneration,
}

impl Node {
    const fn new(index: InodeIndex, generation: InodeGeneration) -> Self {
        Self {
            index,
            generation: NodeGeneration::new(generation).expect("published inode generation"),
        }
    }
}

pub const ROOT: Node = Node::new(0, 1);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Timespec {
    pub sec: i64,
    pub nsec: u32,
}

impl Timespec {
    const ZERO: Self = Self { sec: 0, nsec: 0 };
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stat {
    pub ino: u64,
    pub mode: u32,
    pub nlink: u32,
    pub uid: u32,
    pub gid: u32,
    pub size: u64,
    pub major: u32,
    pub minor: u32,
    pub atime: Timespec,
    pub mtime: Timespec,
    pub ctime: Timespec,
}

#[derive(Clone, Copy, Default)]
pub struct OpenOptions {
    pub read: bool,
    pub write: bool,
    pub create: bool,
    pub exclusive: bool,
    pub truncate: bool,
    pub directory: bool,
    pub nofollow: bool,
    pub path_only: bool,
    /// O_NOATIME without CAP_FOWNER needs ownership before any truncation.
    pub require_owner: bool,
    pub mode: u32,
    pub umask: u32,
}

pub struct NewcEntry<'a> {
    pub path: &'a [u8],
    pub data: &'a [u8],
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
    pub major: u32,
    pub minor: u32,
}

pub struct Dirent<'a> {
    pub node: Node,
    pub ino: u64,
    /// Linux d_type.
    pub kind: u8,
    pub name: &'a [u8],
    pub next: u64,
}

#[cfg(keruba_dynamic_ram)]
pub type FileBytes<'a> = Cow<'a, [u8]>;

#[cfg(keruba_dynamic_ram)]
enum FileStorage<'a> {
    Heap(&'a HeapFile),
    Borrowed(&'a [u8]),
}

/// A checked regular file borrowed for an infallible range copy.
#[cfg(keruba_dynamic_ram)]
pub struct FileView<'a> {
    storage: FileStorage<'a>,
    len: usize,
}

#[cfg(keruba_dynamic_ram)]
impl FileView<'_> {
    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn read(&self, offset: usize, output: &mut [u8]) -> usize {
        let count = self.len.saturating_sub(offset).min(output.len());
        if count != 0 {
            let output = &mut output[..count];
            match self.storage {
                FileStorage::Heap(contents) => contents.read(offset, output),
                FileStorage::Borrowed(bytes) => {
                    output.copy_from_slice(&bytes[offset..offset + count])
                }
            }
        }
        count
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Name {
    len: u8,
    bytes: [u8; NAME_MAX],
}

impl Name {
    const EMPTY: Self = Self {
        len: 0,
        bytes: [0; NAME_MAX],
    };

    fn new(bytes: &[u8]) -> Result<Self> {
        let len = u8::try_from(bytes.len()).map_err(|_| ENAMETOOLONG)?;
        let mut name = Self { len, ..Self::EMPTY };
        name.bytes[..bytes.len()].copy_from_slice(bytes);
        Ok(name)
    }

    fn bytes(&self) -> &[u8] {
        &self.bytes[..self.len as usize]
    }
}

/// A snapshot of the exact link selected when opening a regular file.
/// Its serial is unique even when the same inode acquires the same name
/// again. Only the VFS constructs links.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DirectoryEntry {
    serial: u64,
    pub(crate) parent: Node,
    pub(crate) node: Node,
    name: Name,
}

impl DirectoryEntry {
    pub fn node(&self) -> Node {
        self.node
    }

    pub fn bytes(&self) -> &[u8] {
        self.name.bytes()
    }

    pub(crate) fn same_entry(&self, other: &Self) -> bool {
        self.serial == other.serial
    }
}

#[derive(Clone, Copy, Default)]
struct Extent {
    start: usize,
    len: usize,
    capacity: usize,
}

impl Extent {
    const EMPTY: Self = Self {
        start: 0,
        len: 0,
        capacity: 0,
    };
}

#[derive(Clone, Copy)]
struct Inode {
    generation: InodeGeneration,
    // A bounded set of descriptions, tasks and detached directories own
    // these references. Retains still check overflow before assignment.
    refs: InodeRefs,
    #[cfg(keruba_dynamic_ram)]
    directory_slot: Option<core::num::NonZeroUsize>,
    // Only a non-exclusive O_TMPFILE before its first link can acquire
    // a name from zero links. Ordinary unlinked files stay unlinked.
    linkable: bool,
    metadata: Stat,
    parent: Node,
    data: Extent,
    memfd_seals: Option<memfd::Seals>,
    #[cfg(all(keruba_dynamic_disk, any(keruba_file_alias, test)))]
    shared_pins: usize,
    #[cfg(feature = "disk")]
    backing: Option<disk::Backing>,
    #[cfg(feature = "disk")]
    tmpfs: Option<tmpfs::Slot>,
    #[cfg(feature = "large-root")]
    cgroup_field: Option<cgroup::Field>,
}

impl Inode {
    const EMPTY: Self = Self {
        generation: 0,
        refs: 0,
        #[cfg(keruba_dynamic_ram)]
        directory_slot: None,
        linkable: false,
        metadata: Stat {
            ino: 0,
            mode: 0,
            nlink: 0,
            uid: 0,
            gid: 0,
            size: 0,
            major: 0,
            minor: 0,
            atime: Timespec::ZERO,
            mtime: Timespec::ZERO,
            ctime: Timespec::ZERO,
        },
        parent: ROOT,
        data: Extent::EMPTY,
        memfd_seals: None,
        #[cfg(all(keruba_dynamic_disk, any(keruba_file_alias, test)))]
        shared_pins: 0,
        #[cfg(feature = "disk")]
        backing: None,
        #[cfg(feature = "disk")]
        tmpfs: None,
        #[cfg(feature = "large-root")]
        cgroup_field: None,
    };

    fn changed(&mut self, _data: bool) {
        #[cfg(feature = "disk")]
        if let Some(backing) = &mut self.backing {
            backing.dirty = true;
            backing.contents |= _data;
        }
    }

    fn kind(&self) -> u32 {
        self.metadata.mode & S_IFMT
    }
}

enum Walk<'a> {
    Found(Node, Option<&'a DirectoryEntry>),
    Missing(Node, core::ops::Range<usize>),
}

pub struct Vfs<'a> {
    ram: &'a mut [u8],
    #[cfg(keruba_dynamic_ram)]
    heap_memory: Option<fn() -> (u64, u64)>,
    pages: Pages,
    #[cfg(keruba_fixed_server)]
    resident: resident::Extents,
    #[cfg(keruba_shared)]
    pinned: [u16; MAX_INODES],
    #[cfg(not(keruba_dynamic_ram))]
    inodes: tables::Inodes<'a>,
    #[cfg(keruba_dynamic_ram)]
    inodes: Inodes,
    #[cfg(not(keruba_dynamic_ram))]
    entries: tables::Entries<'a>,
    #[cfg(keruba_dynamic_ram)]
    entries: Entries,
    #[cfg(all(feature = "large-root", not(keruba_dynamic_ram)))]
    directory_slots: tables::DirectorySlots<'a>,
    // Only removed directories with outstanding references need a name.
    // Never charge them against the live directory entry quota.
    #[cfg(not(keruba_dynamic_ram))]
    detached: tables::Detached<'a>,
    last_entry: u64,
    #[cfg(keruba_dynamic_ram)]
    last_inode_generation: u64,
    now: Timespec,
    proc_root: Option<Node>,
    #[cfg(all(feature = "large-root", keruba_dynamic_disk))]
    proc_covered: Option<Node>,
    proc_flags: usize,
    #[cfg(not(keruba_dynamic_ram))]
    proc_names: tables::ProcNames<'a>,
    #[cfg(keruba_dynamic_ram)]
    proc_names: [info::ProcName; info::SLOTS],
    // Both proc links share a prefix. Each symlink inode carries its
    // own length. Two positive i32s and "/task/" fit in 26 bytes.
    proc_alias: [u8; 26],
    proc_caller: Option<Node>,
    #[cfg(feature = "disk")]
    tmpfs: tmpfs::Mounts,
    #[cfg(feature = "disk")]
    next_tmpfs_id: tmpfs::MountId,
    #[cfg(feature = "xavier-kms")]
    input: input::State,
    #[cfg(feature = "disk")]
    disk: Option<disk::Mount>,
    // One slot per live inode, shared by all hard links. Proc entries
    // never need slots, and no attributes occupy the file-data cache.
    #[cfg(all(feature = "disk", not(keruba_dynamic_disk)))]
    disk_attrs: tables::Attributes<'a>,
    #[cfg(all(feature = "disk", not(keruba_dynamic_disk)))]
    notifications: tables::Notifications<'a>,
    #[cfg(keruba_dynamic_disk)]
    notifications: [inotify::State; 1],
}

#[cfg(all(keruba_dynamic_ram, not(keruba_dynamic_disk)))]
impl Vfs<'static> {
    /// Use the runtime allocator for file contents as well as metadata.
    /// The callback reports total and currently free memory in bytes.
    pub fn new_heap(memory: fn() -> (u64, u64)) -> Self {
        let mut fs = Self::new(&mut []);
        fs.heap_memory = Some(memory);
        fs
    }
}

#[cfg(keruba_dynamic_disk)]
impl Vfs<'static> {
    /// Allocate file contents from the runtime heap. The callback reports
    /// total managed and currently free bytes in the shared runtime memory
    /// pool. Tmpfs uses the total to resolve defaults and percentages at mount.
    pub fn new_disk_heap(memory: fn() -> (u64, u64)) -> Self {
        let mut fs = Self::new(&mut []);
        fs.heap_memory = Some(memory);
        fs
    }
}

impl<'a> Vfs<'a> {
    pub fn new(
        ram: &'a mut [u8],
        #[cfg(all(keruba_separate_tables, target_os = "none"))] tables: &'a mut KernelTables,
    ) -> Self {
        #[cfg(all(keruba_separate_tables, target_os = "none"))]
        let tables::Ready {
            inodes,
            entries,
            proc_names,
            detached,
            #[cfg(feature = "disk")]
            disk_attrs,
            #[cfg(all(feature = "large-root", not(keruba_dynamic_ram)))]
            directory_slots,
            #[cfg(feature = "disk")]
            notifications,
        } = tables.reset();
        #[cfg(all(keruba_separate_tables, not(target_os = "none")))]
        let (mut inodes, entries, proc_names, detached) = (
            tables::filled(Inode::EMPTY),
            tables::filled(None),
            tables::filled(info::ProcName::EMPTY),
            tables::filled(Name::EMPTY),
        );
        #[cfg(all(feature = "disk", not(keruba_dynamic_disk), not(target_os = "none")))]
        let (disk_attrs, notifications) =
            (tables::filled(None), tables::filled(inotify::State::EMPTY));
        #[cfg(not(any(keruba_separate_tables, keruba_dynamic_ram)))]
        let (mut inodes, entries, proc_names, detached) = (
            [Inode::EMPTY; MAX_INODES + info::SLOTS],
            [None; MAX_DIRENTS],
            [info::ProcName::EMPTY; info::SLOTS],
            [Name::EMPTY; MAX_INODES],
        );
        #[cfg(keruba_dynamic_ram)]
        let (mut inodes, entries, proc_names) = (
            Inodes::EMPTY,
            Entries::EMPTY,
            [info::ProcName::EMPTY; info::SLOTS],
        );
        let capacity = ram.len().min(crate::layout::FILE_ARENA);
        #[cfg(all(
            feature = "large-root",
            not(keruba_dynamic_ram),
            not(target_os = "none")
        ))]
        let directory_slots = tables::filled(namespace::SlotLinks::EMPTY);
        // tmpfs defaults until an explicit archive entry for "." or an
        // ext4 root supplies its actual metadata.
        inodes[0].generation = ROOT.generation.get();
        inodes[0].metadata.ino = 1;
        inodes[0].metadata.mode = S_IFDIR | 0o1777;
        inodes[0].metadata.nlink = 2;
        Self {
            ram: &mut ram[..capacity],
            #[cfg(keruba_dynamic_ram)]
            heap_memory: None,
            pages: Pages::EMPTY,
            #[cfg(keruba_fixed_server)]
            resident: resident::Extents::EMPTY,
            #[cfg(keruba_shared)]
            pinned: [0; MAX_INODES],
            inodes,
            entries,
            #[cfg(all(feature = "large-root", not(keruba_dynamic_ram)))]
            directory_slots,
            #[cfg(not(keruba_dynamic_ram))]
            detached,
            last_entry: 0,
            #[cfg(keruba_dynamic_ram)]
            last_inode_generation: 1,
            now: Timespec::ZERO,
            proc_root: None,
            #[cfg(all(feature = "large-root", keruba_dynamic_disk))]
            proc_covered: None,
            proc_flags: 0,
            proc_names,
            proc_alias: [0; 26],
            proc_caller: None,
            #[cfg(feature = "disk")]
            tmpfs: tmpfs::EMPTY_MOUNTS,
            #[cfg(feature = "disk")]
            next_tmpfs_id: tmpfs::FIRST_ID,
            #[cfg(feature = "xavier-kms")]
            input: input::State::new(),
            #[cfg(feature = "disk")]
            disk: None,
            #[cfg(all(feature = "disk", not(keruba_dynamic_disk)))]
            disk_attrs,
            #[cfg(all(feature = "disk", not(keruba_dynamic_disk)))]
            notifications,
            #[cfg(keruba_dynamic_disk)]
            notifications: [inotify::State::EMPTY],
        }
    }

    pub fn set_now(&mut self, now: Timespec) {
        self.now = now;
    }

    pub fn proc_flags(&self) -> usize {
        self.proc_flags
    }

    pub fn noexec(&self, node: Node) -> bool {
        if self
            .inode(node)
            .is_ok_and(|inode| inode.memfd_seals.is_some())
        {
            return true;
        }
        #[cfg(feature = "disk")]
        if let Some(mount) = self.tmpfs_for(node) {
            return mount.flags & MS_NOEXEC != 0;
        }
        (node.special() || self.proc_root == Some(node)) && self.proc_flags & MS_NOEXEC != 0
    }

    fn inode_index(&self, node: Node) -> Result<usize> {
        let index = usize::from(node.index);
        let inode = self.inodes.get(index).ok_or(ENOENT)?;
        if inode.metadata.mode == 0 || inode.generation != node.generation.get() {
            return Err(ENOENT);
        }
        Ok(index)
    }

    fn inode(&self, node: Node) -> Result<&Inode> {
        Ok(&self.inodes[self.inode_index(node)?])
    }

    #[cfg(keruba_dynamic_disk)]
    fn set_inode(&mut self, index: usize, inode: Inode) {
        self.inodes.set(index, inode);
    }

    #[cfg(not(keruba_dynamic_ram))]
    fn set_inode(&mut self, index: usize, inode: Inode) {
        #[cfg(keruba_fixed_server)]
        self.resident.set(index, inode.data.capacity != 0);
        self.inodes[index] = inode;
    }

    fn publish_inode(&mut self, index: usize, inode: Inode) {
        #[cfg(keruba_dynamic_ram)]
        {
            self.inodes.create(index, inode);
            self.last_inode_generation = inode.generation;
        }
        #[cfg(not(keruba_dynamic_ram))]
        self.set_inode(index, inode);
        #[cfg(keruba_dynamic_disk)]
        self.account_tmpfs(inode.tmpfs, (0, 0), (1, inode.data.capacity));
    }

    fn set_extent(&mut self, index: usize, extent: Extent) {
        #[cfg(keruba_dynamic_disk)]
        {
            let inode = self.inodes[index];
            self.account_tmpfs(inode.tmpfs, (1, inode.data.capacity), (1, extent.capacity));
            if self.heap_memory.is_some() && extent.capacity < inode.data.capacity {
                self.inodes.contents_mut(index).truncate(extent.capacity);
            }
        }
        #[cfg(keruba_dynamic_ram)]
        self.inodes.set(
            index,
            Inode {
                data: extent,
                ..self.inodes[index]
            },
        );
        #[cfg(keruba_fixed_server)]
        self.resident.set(index, extent.capacity != 0);
        #[cfg(not(keruba_dynamic_ram))]
        {
            self.inodes[index].data = extent;
        }
    }

    #[cfg(all(feature = "disk", not(keruba_dynamic_disk)))]
    fn next_resident_extent(&self, from: usize) -> Option<usize> {
        #[cfg(feature = "server-root")]
        return self.resident.next_from(from);
        #[cfg(not(feature = "server-root"))]
        self.inodes
            .get(from..)?
            .iter()
            .position(|inode| inode.data.capacity != 0)
            .map(|i| from + i)
    }

    #[cfg(keruba_dynamic_disk)]
    fn resident_extent_indices(&self) -> impl Iterator<Item = usize> + '_ {
        self.inodes.extents()
    }

    #[cfg(feature = "disk")]
    fn disk_attr(&self, index: usize) -> Option<&crate::ext4::Attributes> {
        #[cfg(keruba_dynamic_disk)]
        return self.inodes.attrs(index);
        #[cfg(not(keruba_dynamic_disk))]
        self.disk_attrs.get(index).and_then(Option::as_ref)
    }

    #[cfg(feature = "disk")]
    fn disk_attr_mut(&mut self, index: usize) -> &mut Option<crate::ext4::Attributes> {
        #[cfg(keruba_dynamic_disk)]
        return self.inodes.attrs_mut(index);
        #[cfg(not(keruba_dynamic_disk))]
        &mut self.disk_attrs[index]
    }

    #[cfg(feature = "disk")]
    fn ordinary_inodes(&self) -> impl Iterator<Item = (usize, &Inode)> {
        #[cfg(keruba_dynamic_disk)]
        return self.inodes.indexed();
        #[cfg(not(keruba_dynamic_disk))]
        self.inodes[..MAX_INODES].iter().enumerate()
    }

    #[cfg(feature = "disk")]
    fn inode_index_bound(&self) -> usize {
        #[cfg(keruba_dynamic_disk)]
        return self.inodes.index_bound();
        #[cfg(not(keruba_dynamic_disk))]
        {
            MAX_INODES
        }
    }

    #[cfg(feature = "disk")]
    fn entry_index_bound(&self) -> usize {
        #[cfg(keruba_dynamic_disk)]
        return self.entries.index_bound();
        #[cfg(not(keruba_dynamic_disk))]
        {
            MAX_DIRENTS
        }
    }

    #[cfg(not(keruba_dynamic_ram))]
    fn resident_extent_indices(&self) -> impl Iterator<Item = usize> + '_ {
        #[cfg(feature = "server-root")]
        return core::iter::successors(self.next_resident_extent(0), |&index| {
            self.next_resident_extent(index + 1)
        });
        #[cfg(not(feature = "server-root"))]
        self.inodes
            .iter()
            .enumerate()
            .filter_map(|(i, inode)| (inode.data.capacity != 0).then_some(i))
    }

    fn dir(&self, node: Node) -> Result<&Inode> {
        let inode = self.inode(node)?;
        if inode.kind() != S_IFDIR {
            return Err(ENOTDIR);
        }
        Ok(inode)
    }

    #[cfg(keruba_dynamic_ram)]
    fn entry_index(&self, parent: Node, name: &[u8]) -> Option<usize> {
        self.entries.lookup(parent, name)
    }

    #[cfg(not(keruba_dynamic_ram))]
    fn entry_index(&self, parent: Node, name: &[u8]) -> Option<usize> {
        self.regular_entry_slots_from(parent, 0).find(|&slot| {
            self.entries[slot]
                .as_ref()
                .is_some_and(|e| e.name.bytes() == name)
        })
    }

    fn entry(&self, slot: usize) -> Option<&DirectoryEntry> {
        #[cfg(keruba_dynamic_ram)]
        return self.entries.get(slot);
        #[cfg(not(keruba_dynamic_ram))]
        self.entries.get(slot).and_then(Option::as_ref)
    }

    #[cfg(keruba_dynamic_ram)]
    fn set_entry(&mut self, slot: usize, entry: Option<DirectoryEntry>) {
        let id = core::num::NonZeroUsize::new(slot + 1);
        self.inodes.move_child(
            self.entries.get(slot).map(|e| e.parent),
            entry.as_ref().map(|e| e.parent),
        );
        if let Some(old) = self.entries.get(slot) {
            let inode = &mut self.inodes[old.node.index];
            if inode.directory_slot == id {
                inode.directory_slot = None;
            }
        }
        if let Some(entry) = entry {
            let inode = &mut self.inodes[entry.node.index];
            if inode.kind() == S_IFDIR {
                inode.directory_slot = id;
            }
            self.entries.set(slot, entry);
        } else {
            self.entries.remove(slot, false);
        }
    }

    #[cfg(not(keruba_dynamic_ram))]
    fn set_entry(&mut self, slot: usize, entry: Option<DirectoryEntry>) {
        #[cfg(feature = "large-root")]
        self.update_directory_slots(slot, entry.as_ref().map(|e| e.parent));
        self.entries[slot] = entry;
    }

    fn regular_entry_slots_from(
        &self,
        parent: Node,
        from: usize,
    ) -> impl Iterator<Item = usize> + '_ {
        #[cfg(keruba_dynamic_ram)]
        let slots = self.entries.iteration_from(parent, from);
        #[cfg(not(any(keruba_dynamic_ram, feature = "large-root")))]
        let slots = (from..MAX_DIRENTS).filter(move |&slot| {
            self.entries[slot]
                .as_ref()
                .is_some_and(|e| e.parent == parent)
        });
        #[cfg(all(feature = "large-root", not(keruba_dynamic_ram)))]
        let slots = self.indexed_entry_slots_from(parent, from);
        slots
    }

    // Directory cookies span the ordinary table and the synthetic proc
    // names. Only an ordinary entry has a serial and can be renamed.
    fn children_from(
        &self,
        parent: Node,
        from: usize,
    ) -> impl Iterator<Item = (usize, Node, &[u8])> + '_ {
        self.regular_entry_slots_from(parent, from)
            .map(|slot| {
                let entry = self.entry(slot).expect("indexed directory entry");
                (slot, entry.node, entry.name.bytes())
            })
            .chain(self.proc_entries_from(parent, from))
    }

    fn live_entries(&self) -> impl Iterator<Item = &DirectoryEntry> {
        #[cfg(keruba_dynamic_ram)]
        return self.entries.iter();
        #[cfg(not(keruba_dynamic_ram))]
        self.entries.iter().flatten()
    }

    fn named_child(&self, parent: Node, name: &[u8]) -> Option<(Node, Option<&DirectoryEntry>)> {
        if let Some(slot) = self.entry_index(parent, name) {
            let entry = self.entry(slot).expect("indexed directory entry");
            return Some((entry.node, Some(entry)));
        }
        self.proc_entries_from(parent, 0)
            .find(|(_, _, candidate)| *candidate == name)
            .map(|(_, node, _)| (node, None))
    }

    fn child(&self, parent: Node, name: &[u8]) -> Option<Node> {
        self.named_child(parent, name).map(|(node, _)| node)
    }

    pub fn lookup(&self, base: Node, path: &[u8], follow_final: bool) -> Result<Node> {
        self.lookup_named(base, path, follow_final)
            .map(|(node, _)| node)
    }

    pub fn lookup_named(
        &self,
        base: Node,
        path: &[u8],
        follow_final: bool,
    ) -> Result<(Node, Option<DirectoryEntry>)> {
        self.lookup_named_resolved(base, path, follow_final, resolve::Resolve::default())
    }

    pub fn lookup_named_resolved(
        &self,
        base: Node,
        path: &[u8],
        follow_final: bool,
        resolve: resolve::Resolve,
    ) -> Result<(Node, Option<DirectoryEntry>)> {
        match self.walk(base, path, follow_final, false, resolve, &mut [0; PATH_MAX])? {
            Walk::Found(node, name) => Ok((node, name.copied())),
            Walk::Missing(..) => Err(ENOENT),
        }
    }

    fn walk(
        &self,
        base: Node,
        path: &[u8],
        follow_final: bool,
        allow_missing: bool,
        resolve: resolve::Resolve,
        buffer: &mut [u8; PATH_MAX],
    ) -> Result<Walk<'_>> {
        validate_path(path)?;
        buffer[..path.len()].copy_from_slice(path);
        let mut len = path.len();
        let mut cursor = 0;
        let mut current = if path[0] == b'/' {
            resolve.absolute(base)?
        } else {
            base
        };
        let mut followed = 0;

        loop {
            let start = cursor
                + buffer[cursor..len]
                    .iter()
                    .take_while(|&&byte| byte == b'/')
                    .count();
            let parent = self.dir(current)?;
            if start == len {
                return Ok(Walk::Found(current, None));
            }
            let end = start
                + buffer[start..len]
                    .iter()
                    .take_while(|&&byte| byte != b'/')
                    .count();
            let component = &buffer[start..end];
            if component.len() > NAME_MAX {
                return Err(ENAMETOOLONG);
            }
            let more = buffer[end..len].iter().any(|&byte| byte != b'/');
            let trailing = end != len;

            let mut dirent = None;
            let node = match component {
                b"." => Some(current),
                b".." => Some(resolve.parent(base, current, parent.parent)?),
                _ => self.named_child(current, component).map(|(node, entry)| {
                    dirent = entry;
                    #[cfg(all(feature = "large-root", keruba_dynamic_disk))]
                    if let Some(proc) = self.proc_covering(node) {
                        return proc;
                    }
                    #[cfg(feature = "disk")]
                    if let Some(mount) = self.tmpfs_covering(node) {
                        return mount.root;
                    }
                    node
                }),
            };
            let Some(node) = node else {
                resolve.check_magic(self, current, component, trailing || follow_final)?;
                if allow_missing && !trailing {
                    return Ok(Walk::Missing(current, start..end));
                }
                return Err(ENOENT);
            };

            resolve.check_mount(self, current, node)?;
            let inode = self.inode(node)?;
            if inode.kind() == S_IFLNK && (trailing || follow_final) {
                resolve.check_symlink()?;
                #[cfg(feature = "disk")]
                if self
                    .tmpfs_for(node)
                    .is_some_and(|mount| mount.flags & tmpfs::MS_NOSYMFOLLOW != 0)
                {
                    return Err(ELOOP);
                }
                followed += 1;
                if followed > MAX_SYMLINKS {
                    return Err(ELOOP);
                }
                let target = self.file_data(node, inode)?;
                if target.is_empty() {
                    return Err(ENOENT);
                }
                let expanded = target.len() + len - end;
                if expanded >= PATH_MAX {
                    return Err(ENAMETOOLONG);
                }
                if target[0] == b'/' {
                    let root = resolve.absolute(base)?;
                    resolve.check_mount(self, current, root)?;
                    current = root;
                }
                buffer.copy_within(end..len, target.len());
                buffer[..target.len()].copy_from_slice(target);
                len = expanded;
                cursor = 0;
                continue;
            }

            if !more {
                if trailing {
                    self.dir(node)?;
                }
                let name = dirent.filter(|e| e.serial != 0 && inode.kind() == S_IFREG);
                return Ok(Walk::Found(node, name));
            }
            current = node;
            cursor = end;
        }
    }

    fn parent_name(&self, base: Node, path: &[u8]) -> Result<(Node, Name, bool)> {
        let parts = self.split_parent(base, path)?;
        self.writable(parts.0)?;
        if matches!(parts.1.bytes(), b"." | b"..") {
            return Err(EINVAL);
        }
        Ok(parts)
    }

    fn split_parent(&self, base: Node, path: &[u8]) -> Result<(Node, Name, bool)> {
        validate_path(path)?;
        let end = path.iter().rposition(|&byte| byte != b'/').ok_or(EBUSY)? + 1;
        let trailing = end != path.len();
        let parent_end = path[..end].iter().rposition(|&byte| byte == b'/');
        let (part, parent) = match parent_end {
            Some(at) => (&path[at + 1..end], self.lookup(base, &path[..=at], true)?),
            None => (&path[..end], base),
        };
        self.dir(parent)?;
        Ok((parent, Name::new(part)?, trailing))
    }

    pub fn stat(&self, node: Node) -> Result<Stat> {
        let mut st = self.inode(node)?.metadata;
        #[cfg(feature = "disk")]
        if self.on_ext4(node) && self.proc_root != Some(node) {
            if st.mode & S_IFMT == S_IFDIR && self.inode(node)?.backing.unwrap().contents {
                st.size = self.disk_directory_size(node);
            }
            return Ok(st);
        }
        if st.mode & S_IFMT == S_IFDIR && !node.special() && self.proc_root != Some(node) {
            // The Linux shmem directory size counts dot, dot-dot and each
            // live name, independent of the number of links to its target.
            #[cfg(keruba_dynamic_ram)]
            let count = self.inodes.child_count(node.index);
            #[cfg(not(keruba_dynamic_ram))]
            let count = self.regular_entry_slots_from(node, 0).count();
            st.size = (count as u64 + 2) * 20;
        }
        Ok(st)
    }

    /// Units are 512-byte sectors. A short symlink has no data pages.
    pub fn blocks(&self, node: Node) -> Result<u64> {
        let i = self.inode_index(node)?;
        #[cfg(feature = "disk")]
        if let Some(b) = self.inodes[i].backing {
            if !b.contents {
                return Ok(b.sectors.into());
            }
            return Ok(u64::from(self.data_blocks(i)) * (crate::ext4::BLOCK_SIZE as u64 / 512));
        }
        #[cfg(keruba_dynamic_ram)]
        if !node.special() && self.inodes[i].kind() == S_IFREG && self.sparse_heap(i) {
            return Ok(self.inodes.contents(i).blocks());
        }
        Ok(match self.inodes[i].kind() {
            S_IFREG if !node.special() => self.pages.blocks(i),
            S_IFLNK if self.inodes[i].data.len >= 128 => 8,
            _ => 0,
        })
    }

    /// A running executable pins both the inode and the parent needed
    /// to render its selected name. An open file already holds its inode.
    pub fn retain_executable(&mut self, entry: &DirectoryEntry) -> Result<()> {
        self.retain(entry.node)?;
        if let Err(error) = self.retain(entry.parent) {
            self.release(entry.node)?;
            return Err(error);
        }
        Ok(())
    }

    pub fn release_executable(&mut self, entry: &DirectoryEntry) -> Result<()> {
        self.release(entry.node)?;
        self.release(entry.parent)
    }

    /// Move the parent pin only for holders of the renamed link. Both
    /// parents are live and references are bounded by the task and fd tables.
    pub fn follow_rename(&mut self, old: &mut DirectoryEntry, new: &DirectoryEntry) {
        if !old.same_entry(new) {
            return;
        }
        if old.parent != new.parent {
            self.retain(new.parent).expect("live rename destination");
            self.release(old.parent).expect("retained rename source");
        }
        *old = *new;
    }

    /// Shutdown has closed all tasks, descriptions, and terminal endpoints.
    pub fn assert_drained(&self) {
        #[cfg(keruba_shared)]
        assert!(self.pinned.iter().all(|&count| count == 0));
        #[cfg(all(keruba_dynamic_disk, any(keruba_file_alias, test)))]
        assert!(self.inodes.iter().all(|inode| inode.shared_pins == 0));
        assert!(self.inodes.iter().all(|inode| inode.refs == 0));
        #[cfg(not(keruba_dynamic_ram))]
        assert!(self.detached.iter().all(|name| name.len == 0));
        #[cfg(keruba_dynamic_ram)]
        assert!(!self.entries.has_detached());
    }

    pub fn retain(&mut self, node: Node) -> Result<()> {
        let index = self.inode_index(node)?;
        if node.special() {
            return Ok(());
        }
        let refs = &mut self.inodes[index].refs;
        *refs = refs.checked_add(1).ok_or(EOVERFLOW)?;
        Ok(())
    }

    pub fn release(&mut self, node: Node) -> Result<()> {
        if node.special() {
            return Ok(());
        }
        let index = self.inode_index(node)?;
        #[cfg(feature = "large-root")]
        let detached_root = self
            .tmpfs_for(node)
            .filter(|m| m.covered.is_none())
            .map(|m| m.root);
        let refs = &mut self.inodes[index].refs;
        *refs = refs.checked_sub(1).ok_or(EINVAL)?;
        #[cfg(feature = "disk")]
        if *refs == 0 && self.inodes[index].metadata.nlink == 0 {
            self.removed_link(index);
        }
        self.reclaim(index);
        #[cfg(feature = "large-root")]
        if let Some(root) = detached_root {
            self.reap_detached_tmpfs(root);
        }
        Ok(())
    }

    fn reclaim(&mut self, mut index: usize) {
        // Removed directories form acyclic chains ending at a live
        // ancestor. Each retained basename owns one parent reference.
        loop {
            let inode = &mut self.inodes[index];
            if inode.refs != 0 || inode.metadata.nlink != 0 {
                break;
            }
            let parent = inode.parent;
            if inode.kind() == S_IFREG {
                self.pages.resize(index, 0);
            }
            #[cfg(any(feature = "disk", not(keruba_dynamic_ram)))]
            let generation = inode.generation;
            #[cfg(feature = "disk")]
            self.notifications[0].remove_inode(Node::new(index as InodeIndex, generation));
            #[cfg(keruba_dynamic_ram)]
            {
                let entry = inode.directory_slot;
                #[cfg(keruba_dynamic_disk)]
                {
                    let (slot, capacity) = (inode.tmpfs, inode.data.capacity);
                    self.account_tmpfs(slot, (1, capacity), (0, 0));
                }
                self.inodes.reclaim(index);
                let Some(entry) = entry else { break };
                self.entries.release_detached(entry.get() - 1);
            }
            #[cfg(not(keruba_dynamic_ram))]
            {
                self.set_inode(
                    index,
                    Inode {
                        generation,
                        ..Inode::EMPTY
                    },
                );
                if self.detached[index].len == 0 {
                    break;
                }
                self.detached[index] = Name::EMPTY;
            }
            index = self.inode_index(parent).expect("retained directory parent");
            self.inodes[index].refs -= 1;
        }
    }

    pub fn open(&mut self, base: Node, path: &[u8], options: OpenOptions) -> Result<Node> {
        self.open_named(base, path, options).map(|(node, _)| node)
    }

    pub fn open_named(
        &mut self,
        base: Node,
        path: &[u8],
        options: OpenOptions,
    ) -> Result<(Node, Option<DirectoryEntry>)> {
        self.open_named_resolved(base, path, options, resolve::Resolve::default())
    }

    pub fn open_named_resolved(
        &mut self,
        base: Node,
        path: &[u8],
        options: OpenOptions,
        resolve: resolve::Resolve,
    ) -> Result<(Node, Option<DirectoryEntry>)> {
        let create = options.create && !options.path_only;
        if create && options.directory {
            return Err(EINVAL);
        }
        let follow = !(options.nofollow || create && options.exclusive);
        let mut buffer = [0; PATH_MAX];
        let walked = self.walk(base, path, follow, create, resolve, &mut buffer)?;
        let (node, name, created) = match walked {
            Walk::Found(node, name) => {
                if create && options.exclusive {
                    return Err(EEXIST);
                }
                (node, name.copied(), false)
            }
            Walk::Missing(parent, name) => {
                let mode = self.new_mode(parent, S_IFREG, options.mode, options.umask)?;
                let name = Name::new(&buffer[name])?;
                let node = self.add(parent, name, mode, &[])?;
                (
                    node,
                    Some(DirectoryEntry {
                        serial: self.last_entry,
                        parent,
                        node,
                        name,
                    }),
                    true,
                )
            }
        };
        self.open_existing(
            node,
            OpenOptions {
                truncate: options.truncate && !created,
                ..options
            },
        )?;
        #[cfg(feature = "disk")]
        if !options.path_only {
            self.notify_file(node, inotify::OPEN, name.as_ref());
        }
        Ok((node, name))
    }

    /// Reopening /proc/self/fd/N follows the retained file, even when
    /// another inode now occupies its last pathname.
    pub fn reopen(&mut self, entry: &DirectoryEntry, options: OpenOptions) -> Result<Node> {
        if options.create && options.exclusive {
            return Err(EEXIST);
        }
        if options.nofollow {
            return Err(ELOOP);
        }
        self.open_existing(entry.node, options)?;
        #[cfg(feature = "disk")]
        if !options.path_only {
            self.notify_file(entry.node, inotify::OPEN, Some(entry));
        }
        Ok(entry.node)
    }

    fn open_existing(&mut self, node: Node, options: OpenOptions) -> Result<()> {
        let inode = self.inode(node)?;
        let kind = inode.kind();
        if options.directory && kind != S_IFDIR {
            return Err(ENOTDIR);
        }
        if !options.path_only {
            #[cfg(keruba_xavier_raw)]
            if options.write || options.truncate {
                inode.check_block_write()?;
            }
            #[cfg(feature = "disk")]
            if matches!(kind, S_IFBLK | tmpfs::S_IFSOCK) {
                // These inodes are mount or socket names rather than regular I/O endpoints.
                return Err(ENXIO);
            }
            if kind == S_IFLNK {
                return Err(ELOOP);
            }
            if kind == S_IFDIR && (options.write || options.create || options.truncate) {
                return Err(EISDIR);
            }
            if options.require_owner && inode.metadata.uid != 0 {
                return Err(EPERM);
            }
            let proc_write =
                (options.write || options.truncate) && self.writable_proc_file(node)?.is_some();
            if (options.write || options.truncate) && !proc_write {
                self.writable(node)?;
            }
            let truncate = options.truncate && !proc_write;
            #[cfg(feature = "large-root")]
            let truncate = if let Some((_, field)) = self.cgroup_file(node) {
                if (options.read && !field.readable())
                    || ((options.write || options.truncate) && !field.writable())
                {
                    return Err(EACCES);
                }
                false
            } else {
                truncate
            };
            if truncate && kind == S_IFREG {
                self.truncate(node, 0)?;
            }
        }
        self.retain(node)
    }

    fn new_mode(&self, parent: Node, kind: u32, mode: u32, umask: u32) -> Result<Stat> {
        let parent = self.dir(parent)?;
        let mode = (mode & PERMS) & !(umask & 0o777);
        let inherited_gid = parent.metadata.mode & S_ISGID != 0;
        let gid = if inherited_gid {
            parent.metadata.gid
        } else {
            0
        };
        let setgid = if inherited_gid && kind == S_IFDIR {
            S_ISGID
        } else {
            0
        };
        Ok(Stat {
            mode: kind | mode | setgid,
            gid,
            ..Stat::default()
        })
    }

    fn entry_slot(&mut self, parent: Node, name: &Name) -> Result<usize> {
        self.writable(parent)?;
        self.reserve_entry_slot(parent, name)
    }

    // The ordinary caller checks write permission before reserving a slot.
    fn reserve_entry_slot(&mut self, parent: Node, name: &Name) -> Result<usize> {
        if self.dir(parent)?.metadata.nlink == 0 {
            return Err(ENOENT);
        }
        if self.child(parent, name.bytes()).is_some() {
            return Err(EEXIST);
        }
        #[cfg(keruba_dynamic_ram)]
        return self.entries.reserve_slot();
        #[cfg(not(keruba_dynamic_ram))]
        self.entries[..MAX_DIRENTS]
            .iter()
            .position(Option::is_none)
            .ok_or(ENOSPC)
    }

    fn add(&mut self, parent: Node, name: Name, metadata: Stat, data: &[u8]) -> Result<Node> {
        #[cfg(feature = "large-root")]
        if self.cgroup_group(parent) {
            if metadata.mode & S_IFMT != S_IFDIR {
                return Err(EPERM);
            }
            let node = self.add_cgroup(parent, name, metadata)?;
            self.notify_name(parent, inotify::CREATE, 0, name, true);
            return Ok(node);
        }
        let node = self.add_entry(parent, name, metadata, data)?;
        #[cfg(feature = "disk")]
        self.notify_name(
            parent,
            inotify::CREATE,
            0,
            name,
            metadata.mode & S_IFMT == S_IFDIR,
        );
        Ok(node)
    }

    fn add_entry(&mut self, parent: Node, name: Name, metadata: Stat, data: &[u8]) -> Result<Node> {
        let slot = self.entry_slot(parent, &name)?;
        self.create_inode(parent, Some((slot, name)), metadata, data)
    }

    /// A named inode starts with its directory link. An unnamed regular
    /// file starts with one retained open reference and no directory slot.
    fn create_inode(
        &mut self,
        parent: Node,
        entry: Option<(usize, Name)>,
        mut metadata: Stat,
        data: &[u8],
    ) -> Result<Node> {
        #[cfg(keruba_dynamic_ram)]
        if metadata.mode & S_IFMT == S_IFDIR {
            self.check_dir_nlink(parent, 1)?;
        }
        #[cfg(feature = "disk")]
        let tmpfs = self.inode(parent)?.tmpfs;
        #[cfg(feature = "disk")]
        if let Some(mount) = self.tmpfs_for(parent) {
            self.tmpfs_create_limit(mount, metadata.mode, data.len())?;
        }
        let (index, node) = self.vacant_inode()?;
        let generation = node.generation.get();
        #[cfg(not(keruba_dynamic_ram))]
        let (start, capacity) = (self.find_gap(data.len(), None)?, data.len());
        #[cfg(keruba_dynamic_ram)]
        let (start, capacity, contents) = if self.heap_memory.is_some() {
            #[cfg(keruba_dynamic_disk)]
            {
                let contents = HeapFile::new(data)?;
                let capacity = if self.on_ext4(parent) {
                    if self.inodes.disk_bytes_held() + data.len() > self.ext4_cache_capacity() {
                        return Err(ENOSPC);
                    }
                    if metadata.mode & S_IFMT == S_IFREG {
                        self.pages.prepare(index, data.len())?;
                    }
                    data.len()
                } else {
                    contents.resident_bytes()
                };
                (0, capacity, contents)
            }
            #[cfg(not(keruba_dynamic_disk))]
            {
                (0, 0, HeapFile::new(data)?)
            }
        } else {
            if metadata.mode & S_IFMT == S_IFREG {
                self.pages.prepare(index, data.len())?;
            }
            (
                self.find_gap(data.len(), None)?,
                data.len(),
                HeapFile::EMPTY,
            )
        };
        #[cfg(feature = "disk")]
        let disk_ino =
            self.reserve_inode(parent, entry.as_ref(), metadata.mode & S_IFMT, data.len())?;
        let serial = self.last_entry.checked_add(1).ok_or(EOVERFLOW)?;
        metadata.ino = Self::ram_inode_number(node);
        self.last_entry = serial;
        #[cfg(keruba_dynamic_ram)]
        let caller_arena = self.heap_memory.is_none();
        #[cfg(not(keruba_dynamic_ram))]
        let caller_arena = true;
        if capacity != 0 && caller_arena {
            self.ram[start..start + data.len()].copy_from_slice(data);
        }
        let dir = metadata.mode & S_IFMT == S_IFDIR;
        #[cfg(feature = "disk")]
        if let Some(ino) = disk_ino {
            metadata.ino = ino.into();
        }
        metadata.nlink = if dir { 2 } else { u32::from(entry.is_some()) };
        metadata.size = data.len() as u64;
        #[cfg(feature = "disk")]
        let track_pages = caller_arena || disk_ino.is_some();
        #[cfg(not(feature = "disk"))]
        let track_pages = caller_arena;
        if metadata.mode & S_IFMT == S_IFREG && capacity != 0 && track_pages {
            self.pages.resize(index, data.len());
            self.pages.write(index, 0, data.len());
        }
        metadata.ctime = self.now;
        metadata.mtime = self.now;
        metadata.atime = self.now;
        self.publish_inode(
            index,
            Inode {
                generation,
                refs: InodeRefs::from(entry.is_none()),
                #[cfg(keruba_dynamic_ram)]
                directory_slot: None,
                linkable: false,
                metadata,
                parent,
                memfd_seals: None,
                #[cfg(all(keruba_dynamic_disk, any(keruba_file_alias, test)))]
                shared_pins: 0,
                #[cfg(feature = "disk")]
                backing: disk_ino.map(|_| disk::Backing::NEW),
                #[cfg(feature = "disk")]
                tmpfs,
                #[cfg(feature = "large-root")]
                cgroup_field: None,
                data: Extent {
                    start,
                    len: data.len(),
                    capacity,
                },
            },
        );
        #[cfg(keruba_dynamic_ram)]
        {
            *self.inodes.contents_mut(index) = contents;
        }
        #[cfg(feature = "disk")]
        if disk_ino.is_some() {
            *self.disk_attr_mut(index) = self.new_disk_attrs(metadata.mode & S_IFMT);
        }
        #[cfg(keruba_dynamic_disk)]
        if let Some(ino) = disk_ino {
            self.record_disk_inode(ino, index);
        }
        if let Some((slot, name)) = entry {
            self.set_entry(
                slot,
                Some(DirectoryEntry {
                    serial: self.last_entry,
                    parent,
                    node,
                    name,
                }),
            );
            self.touch_dir(parent, if dir { 1 } else { 0 });
        }
        Ok(node)
    }

    #[cfg(keruba_dynamic_ram)]
    fn ram_inode_number(node: Node) -> u64 {
        node.generation.get()
    }

    #[cfg(not(keruba_dynamic_ram))]
    fn ram_inode_number(node: Node) -> u64 {
        u64::from(node.generation.get() - 1) * MAX_INODES as u64 + u64::from(node.index) + 1
    }

    fn vacant_inode(&mut self) -> Result<(usize, Node)> {
        #[cfg(keruba_dynamic_ram)]
        {
            // A globally unique inode generation lets reclaimed slabs
            // discard every old slot, including its generation field.
            let generation = self
                .last_inode_generation
                .checked_add(1)
                .filter(|&ino| ino < PROC_STAT_INODE_BASE)
                .ok_or(EOVERFLOW)?;
            return self.inodes.reserve_slot(generation);
        }
        #[cfg(not(keruba_dynamic_ram))]
        {
            let index = self.inodes[..MAX_INODES]
                .iter()
                .position(|inode| inode.metadata.mode == 0 && inode.generation < u32::MAX)
                .ok_or(ENOSPC)?;
            Ok((
                index,
                Node::new(index as u16, self.inodes[index].generation + 1),
            ))
        }
    }

    #[cfg(keruba_dynamic_ram)]
    fn check_dir_nlink(&self, node: Node, delta: i32) -> Result<()> {
        if delta > 0
            && self
                .dir(node)?
                .metadata
                .nlink
                .checked_add_signed(delta)
                .is_none()
        {
            return Err(EMLINK);
        }
        #[cfg(keruba_dynamic_disk)]
        self.check_directory_link_growth(node, delta)?;
        Ok(())
    }

    fn touch_dir(&mut self, node: Node, link_delta: i32) {
        // Live directory entries only refer to owned, occupied inode slots.
        #[cfg(feature = "disk")]
        if self.proc_root == Some(node) && self.on_ext4(node) {
            // Proc task publication must never dirty the covered directory.
            return;
        }
        let inode = &mut self.inodes[usize::from(node.index)];
        inode.changed(true);
        let metadata = &mut inode.metadata;
        metadata.nlink = metadata.nlink.saturating_add_signed(link_delta);
        metadata.mtime = self.now;
        metadata.ctime = self.now;
    }

    pub fn mkdir(&mut self, base: Node, path: &[u8], mode: u32, umask: u32) -> Result<Node> {
        let (parent, name, _) = self
            .split_parent(base, path)
            .map_err(|err| if err == EBUSY { EEXIST } else { err })?;
        // mkdir must see an existing mountpoint on a read-only parent,
        // e.g. a writable cgroup2 mounted under /sys/fs.
        if matches!(name.bytes(), b"." | b"..") || self.entry_index(parent, name.bytes()).is_some()
        {
            return Err(EEXIST);
        }
        self.writable(parent)?;
        let mode = self.new_mode(parent, S_IFDIR, mode, umask)?;
        self.add(parent, name, mode, &[])
    }

    pub fn symlink(&mut self, target: &[u8], base: Node, path: &[u8]) -> Result<()> {
        validate_path(target)?;
        let (parent, name, trailing) = self.parent_name(base, path)?;
        if trailing {
            return Err(ENOENT);
        }
        let mode = self.new_mode(parent, S_IFLNK, 0o777, 0)?;
        self.add(parent, name, mode, target)?;
        Ok(())
    }

    pub fn link(&mut self, old_node: Node, new_base: Node, new_path: &[u8]) -> Result<()> {
        self.writable(old_node)?;
        #[cfg(feature = "xavier-kms")]
        if self.input.protects(old_node) {
            return Err(EPERM);
        }
        let old_index = self.inode_index(old_node)?;
        let inode = &self.inodes[old_index];
        if inode.kind() == S_IFDIR {
            return Err(EPERM);
        }
        if inode.metadata.nlink == 0 && !inode.linkable {
            return Err(ENOENT);
        }
        #[cfg(keruba_dynamic_ram)]
        if inode.metadata.nlink == u32::MAX {
            return Err(EMLINK);
        }
        #[cfg(keruba_dynamic_disk)]
        if inode.backing.is_some() && inode.metadata.nlink >= u32::from(u16::MAX) {
            return Err(EMLINK);
        }
        let (parent, name, trailing) = self.parent_name(new_base, new_path)?;
        if trailing {
            return Err(ENOENT);
        }
        #[cfg(feature = "disk")]
        self.same_mount(old_node, parent)?;
        #[cfg(feature = "large-root")]
        if self.cgroup_group(parent) {
            return Err(EPERM);
        }
        #[cfg(keruba_dynamic_disk)]
        let extra_link = if inode.metadata.nlink != 0 {
            inode.tmpfs
        } else {
            None
        };
        let slot = self.entry_slot(parent, &name)?;
        #[cfg(keruba_dynamic_disk)]
        if let Some(slot) = extra_link {
            self.check_tmpfs_new_link(slot)?;
        }
        #[cfg(feature = "disk")]
        self.reserve_entry(parent, slot, &name, 0)?;
        self.last_entry = self.last_entry.checked_add(1).ok_or(EOVERFLOW)?;
        #[cfg(keruba_dynamic_disk)]
        self.account_tmpfs(extra_link, (0, 0), (1, 0));
        self.inodes[old_index].linkable = false;
        let metadata = &mut self.inodes[old_index].metadata;
        metadata.nlink += 1;
        metadata.ctime = self.now;
        self.inodes[old_index].changed(false);
        self.set_entry(
            slot,
            Some(DirectoryEntry {
                serial: self.last_entry,
                parent,
                node: old_node,
                name,
            }),
        );
        self.touch_dir(parent, 0);
        #[cfg(feature = "disk")]
        {
            self.notifications[0].emit(old_node, inotify::ATTRIB, 0, Name::EMPTY, false);
            self.notify_name(parent, inotify::CREATE, 0, name, false);
        }
        Ok(())
    }

    pub fn unlink(&mut self, base: Node, path: &[u8], remove_dir: bool) -> Result<()> {
        let (parent, name, trailing) = self.parent_name(base, path)?;
        let index = self.entry_index(parent, name.bytes()).ok_or(ENOENT)?;
        let entry = self.entry(index).copied().ok_or(ENOENT)?;
        #[cfg(feature = "disk")]
        self.check_removal(entry)?;
        self.writable(entry.node)?;
        let dir = self.inode(entry.node)?.kind() == S_IFDIR;
        if (trailing || remove_dir) && !dir {
            return Err(ENOTDIR);
        }
        if dir && !remove_dir {
            return Err(EISDIR);
        }
        if dir {
            self.check_directory_removal(entry.node)?;
        }
        #[cfg(feature = "disk")]
        self.check_last_link(entry.node)?;
        #[cfg(feature = "disk")]
        {
            self.notify_name(parent, inotify::DELETE, 0, entry.name, dir);
            if !dir {
                self.notifications[0].emit(entry.node, inotify::ATTRIB, 0, Name::EMPTY, false);
            }
        }
        self.remove_entry(index, entry, dir);
        Ok(())
    }

    fn has_children(&self, dir: Node) -> bool {
        self.children_from(dir, 0).next().is_some()
    }

    fn check_directory_removal(&self, dir: Node) -> Result<()> {
        #[cfg(feature = "large-root")]
        if self.cgroup_group(dir) {
            return if self.group_has_children(dir) {
                Err(EBUSY)
            } else {
                Ok(())
            };
        }
        if self.has_children(dir) {
            return Err(ENOTEMPTY);
        }
        Ok(())
    }

    fn remove_entry(&mut self, index: usize, entry: DirectoryEntry, dir: bool) {
        #[cfg(feature = "large-root")]
        if dir && self.cgroup_group(entry.node) {
            self.remove_cgroup_files(entry.node);
        }
        let entry_inode = usize::from(entry.node.index);
        let detached = dir && self.inodes[entry_inode].refs != 0;
        if detached {
            // Each retained directory name owns a parent reference.
            self.retain(entry.parent).expect("live directory parent");
            #[cfg(not(keruba_dynamic_ram))]
            {
                self.detached[entry_inode] = entry.name;
            }
        }
        #[cfg(keruba_dynamic_ram)]
        if detached {
            self.inodes.move_child(Some(entry.parent), None);
            self.entries.remove(index, true);
        } else {
            self.set_entry(index, None);
        }
        #[cfg(not(keruba_dynamic_ram))]
        self.set_entry(index, None);
        #[cfg(keruba_dynamic_disk)]
        if !dir && self.inodes[entry_inode].metadata.nlink > 1 {
            self.account_tmpfs(self.inodes[entry_inode].tmpfs, (1, 0), (0, 0));
        }
        let metadata = &mut self.inodes[entry_inode].metadata;
        metadata.nlink = if dir { 0 } else { metadata.nlink - 1 };
        metadata.ctime = self.now;
        #[cfg(feature = "disk")]
        self.removed_link(entry_inode);
        self.touch_dir(entry.parent, if dir { -1 } else { 0 });
        self.reclaim(entry_inode);
    }

    /// On success, publish the new name to callers retaining this particular
    /// link. A replaced destination keeps its old identity and last name.
    pub fn rename(
        &mut self,
        old_base: Node,
        old_path: &[u8],
        new_base: Node,
        new_path: &[u8],
    ) -> Result<Option<DirectoryEntry>> {
        let (old_parent, old_name, old_trailing) = self.parent_name(old_base, old_path)?;
        let old_slot = self
            .entry_index(old_parent, old_name.bytes())
            .ok_or(ENOENT)?;
        let old = self.entry(old_slot).copied().ok_or(ENOENT)?;
        #[cfg(feature = "disk")]
        self.check_removal(old)?;
        self.writable(old.node)?;
        let old_index = self.inode_index(old.node)?;
        let dir = self.inodes[old_index].kind() == S_IFDIR;
        let (new_parent, new_name, new_trailing) = self.parent_name(new_base, new_path)?;
        #[cfg(feature = "disk")]
        self.same_mount(old_parent, new_parent)?;
        #[cfg(feature = "large-root")]
        if self.cgroup_group(old.node) {
            return Err(EPERM);
        }
        if !dir && (old_trailing || new_trailing) {
            return Err(ENOTDIR);
        }
        if self.dir(new_parent)?.metadata.nlink == 0 {
            return Err(ENOENT);
        }
        let dest = self.entry_index(new_parent, new_name.bytes());
        if let Some(dest) = dest {
            let replacement = self.entry(dest).copied().ok_or(ENOENT)?;
            #[cfg(feature = "disk")]
            self.check_removal(replacement)?;
            self.writable(replacement.node)?;
            if old.node == replacement.node {
                return Ok(None);
            }
            let replacement_dir = self.inode(replacement.node)?.kind() == S_IFDIR;
            if dir && !replacement_dir {
                return Err(ENOTDIR);
            }
            if !dir && replacement_dir {
                return Err(EISDIR);
            }
            if replacement_dir && self.has_children(replacement.node) {
                return Err(ENOTEMPTY);
            }
        }

        if dir {
            self.check_move(old.node, new_parent)?;
            #[cfg(keruba_dynamic_ram)]
            if old_parent != new_parent && dest.is_none() {
                self.check_dir_nlink(new_parent, 1)?;
            }
        }

        #[cfg(feature = "disk")]
        self.reserve_rename(old_slot, old_parent, new_parent, &new_name, dest)?;

        if let Some(dest) = dest {
            let replacement = self.entry(dest).copied().ok_or(ENOENT)?;
            #[cfg(feature = "disk")]
            self.check_last_link(replacement.node)?;
            self.remove_entry(dest, replacement, dir);
        }
        self.set_entry(
            old_slot,
            Some(DirectoryEntry {
                serial: old.serial,
                parent: new_parent,
                node: old.node,
                name: new_name,
            }),
        );
        if dir {
            self.inodes[old_index].parent = new_parent;
        }
        self.inodes[old_index].metadata.ctime = self.now;
        self.inodes[old_index].changed(dir && old_parent != new_parent);
        self.touch_dir(old_parent, if dir { -1 } else { 0 });
        self.touch_dir(new_parent, if dir { 1 } else { 0 });
        #[cfg(feature = "disk")]
        self.notify_move(old, *self.entry(old_slot).expect("renamed entry"), dir);
        Ok(if self.inodes[old_index].kind() == S_IFREG {
            self.entry(old_slot).copied()
        } else {
            None
        })
    }

    pub fn chdir(&self, base: Node, path: &[u8]) -> Result<Node> {
        let node = self.lookup(base, path, true)?;
        self.dir(node)?;
        Ok(node)
    }

    pub fn getcwd(&self, node: Node, buf: &mut [u8]) -> Result<usize> {
        self.directory_path(node, buf, false)
    }

    fn directory_path(
        &self,
        mut node: Node,
        buf: &mut [u8],
        include_detached: bool,
    ) -> Result<usize> {
        let mut index = buf.len().checked_sub(1).ok_or(ERANGE)?;
        buf[index] = 0;
        if node == ROOT {
            index = index.checked_sub(1).ok_or(ERANGE)?;
            buf[index] = b'/';
        }
        while node != ROOT {
            #[cfg(all(feature = "large-root", keruba_dynamic_disk))]
            if self.proc_root == Some(node)
                && let Some(covered) = self.proc_covered
            {
                node = covered;
            }
            #[cfg(feature = "disk")]
            if let Some(mount) = self.tmpfs_for(node).filter(|m| m.root == node) {
                node = mount.covered.ok_or(ENOENT)?;
            }
            let parent = self.dir(node)?.parent;
            #[cfg(keruba_dynamic_ram)]
            let name = if let Some(slot) = node.proc_slot() {
                self.proc_names[slot].get()
            } else {
                self.inode(node)?
                    .directory_slot
                    .and_then(|slot| self.entries.dir_name(slot.get() - 1, include_detached))
            }
            .ok_or(ENOENT)?;
            #[cfg(not(keruba_dynamic_ram))]
            let name = self
                .children_from(parent, 0)
                .find(|(_, target, _)| *target == node)
                .map(|(_, _, name)| name)
                .or_else(|| {
                    self.detached
                        .get(usize::from(node.index))
                        .filter(|name| include_detached && name.len != 0)
                        .map(Name::bytes)
                })
                .ok_or(ENOENT)?;
            let end = index;
            index = index.checked_sub(name.len() + 1).ok_or(ERANGE)?;
            buf[index] = b'/';
            buf[index + 1..end].copy_from_slice(name);
            node = parent;
        }
        let len = buf.len() - index;
        buf.copy_within(index.., 0);
        Ok(len)
    }

    /// One current directory entry for a retained inode. Directories have
    /// unique parents. A multiply-linked file uses its first live name.
    pub fn path_of(&self, node: Node, buf: &mut [u8]) -> Result<usize> {
        let inode = self.inode(node)?;
        if inode.kind() == S_IFDIR {
            return self.getcwd(node, buf).map(|n| n - 1);
        }
        if let Some(slot) = node.proc_slot() {
            let name = self.proc_names[slot].get().ok_or(ENOENT)?;
            return self.entry_path(inode.parent, name, buf, false);
        }
        let entry = self.live_entries().find(|e| e.node == node).ok_or(ENOENT)?;
        self.entry_path(entry.parent, entry.name.bytes(), buf, false)
    }

    /// A proc fd link names the opened alias for its whole lifetime.
    pub fn path_of_entry(&self, entry: &DirectoryEntry, buf: &mut [u8]) -> Result<usize> {
        self.inode(entry.node)?;
        let deleted = !self.live_entries().any(|e| e.same_entry(entry));
        self.entry_path(entry.parent, entry.name.bytes(), buf, deleted)
    }

    fn entry_path(
        &self,
        parent: Node,
        name: &[u8],
        buf: &mut [u8],
        deleted: bool,
    ) -> Result<usize> {
        let mut pos = self.directory_path(parent, buf, deleted)? - 1;
        if pos > 1 {
            *buf.get_mut(pos).ok_or(ERANGE)? = b'/';
            pos += 1
        }
        let end = pos + name.len();
        buf.get_mut(pos..end).ok_or(ERANGE)?.copy_from_slice(name);
        if deleted {
            let suffix = b" (deleted)";
            buf.get_mut(end..end + suffix.len())
                .ok_or(ERANGE)?
                .copy_from_slice(suffix);
            return Ok(end + suffix.len());
        }
        Ok(end)
    }

    /// Walk a batch of directory entries with one cookie-tree seek.
    #[cfg(keruba_dynamic_ram)]
    pub fn dirents_from(
        &self,
        node: Node,
        cookie: u64,
    ) -> Result<impl Iterator<Item = Result<Dirent<'_>>> + '_> {
        let parent = self.dir(node)?.parent;
        let dots = [(node, b".".as_slice(), 1), (parent, b"..".as_slice(), 2)]
            .into_iter()
            .skip(cookie.min(2) as usize);
        let children = usize::try_from(cookie.saturating_sub(2))
            .ok()
            .into_iter()
            .flat_map(move |from| self.children_from(node, from))
            .filter(move |(slot, _, _)| !self.hidden_thread(node, *slot))
            .map(|(slot, target, name)| (target, name, slot as u64 + 3));
        Ok(dots.chain(children).map(move |(target, name, next)| {
            let inode = self.inode(target)?;
            Ok(Dirent {
                node: target,
                ino: inode.metadata.ino,
                kind: (inode.kind() >> 12) as u8,
                name,
                next,
            })
        }))
    }

    #[cfg(keruba_dynamic_ram)]
    pub fn next_dirent(&self, node: Node, cookie: u64) -> Result<Option<Dirent<'_>>> {
        self.dirents_from(node, cookie)?.next().transpose()
    }

    #[cfg(not(keruba_dynamic_ram))]
    pub fn next_dirent(&self, node: Node, cookie: u64) -> Result<Option<Dirent<'_>>> {
        let parent = self.dir(node)?.parent;
        let (node, name, next) = match cookie {
            0 => (node, b".".as_slice(), 1),
            1 => (parent, b"..".as_slice(), 2),
            offset => {
                let Ok(offset) = usize::try_from(offset - 2) else {
                    return Ok(None);
                };
                let Some((index, target, name)) = self
                    .children_from(node, offset)
                    .find(|(slot, _, _)| !self.hidden_thread(node, *slot))
                else {
                    return Ok(None);
                };
                (target, name, index as u64 + 3)
            }
        };
        let inode = self.inode(node)?;
        Ok(Some(Dirent {
            node,
            ino: inode.metadata.ino,
            kind: (inode.kind() >> 12) as u8,
            name,
            next,
        }))
    }

    pub fn chmod(&mut self, node: Node, mode: u32) -> Result<()> {
        self.writable(node)?;
        let index = self.inode_index(node)?;
        let inode = &self.inodes[index];
        if inode.kind() == S_IFLNK {
            return Err(EINVAL);
        }
        // A chmod of the access bits would require rewriting the stored ACL.
        #[cfg(feature = "server-root")]
        if (inode.metadata.mode ^ mode) & 0o777 != 0
            && self
                .disk_attr(index)
                .is_some_and(crate::ext4::Attributes::has_acl)
        {
            return Err(95);
        }
        if inode
            .memfd_seals
            .is_some_and(|seals| !seals.allows_mode(mode, inode.metadata.mode))
        {
            return Err(EPERM);
        }
        let inode = &mut self.inodes[index];
        inode.metadata.mode = inode.kind() | (mode & PERMS);
        inode.metadata.ctime = self.now;
        inode.changed(false);
        #[cfg(feature = "disk")]
        self.notify_file(node, inotify::ATTRIB, None);
        Ok(())
    }

    pub fn chown(&mut self, node: Node, uid: Option<u32>, gid: Option<u32>) -> Result<()> {
        self.writable(node)?;
        let index = self.inode_index(node)?;
        let inode = &mut self.inodes[index];
        if let Some(uid) = uid {
            inode.metadata.uid = uid;
        }
        if let Some(gid) = gid {
            inode.metadata.gid = gid;
        }
        if inode.kind() == S_IFREG && (uid.is_some() || gid.is_some()) {
            inode.metadata.mode &= !S_ISUID;
            if inode.metadata.mode & 0o010 != 0 {
                inode.metadata.mode &= !S_ISGID;
            }
        }
        inode.metadata.ctime = self.now;
        inode.changed(false);
        #[cfg(feature = "disk")]
        self.notify_file(node, inotify::ATTRIB, None);
        Ok(())
    }

    pub fn access(&self, node: Node, mask: u32) -> Result<()> {
        let inode = self.inode(node)?;
        if mask & !7 != 0 {
            return Err(EINVAL);
        }
        if mask & 2 != 0 {
            #[cfg(keruba_xavier_raw)]
            inode.check_block_write()?;
            if self.writable_proc_file(node)?.is_none() {
                self.writable(node)?;
            }
        }
        if mask & 1 != 0
            && inode.kind() != S_IFDIR
            && (inode.metadata.mode & 0o111 == 0 || self.noexec(node))
        {
            return Err(EACCES);
        }
        Ok(())
    }

    pub fn set_times(
        &mut self,
        node: Node,
        atime: Option<Timespec>,
        mtime: Option<Timespec>,
    ) -> Result<()> {
        if atime.is_some_and(|time| time.nsec >= 1_000_000_000)
            || mtime.is_some_and(|time| time.nsec >= 1_000_000_000)
        {
            return Err(EINVAL);
        }
        self.writable(node)?;
        let index = self.inode_index(node)?;
        #[cfg(feature = "disk")]
        if self.inodes[index].backing.is_some() && (atime.is_some() || mtime.is_some()) {
            for time in atime.into_iter().chain(mtime).chain([self.now]) {
                crate::ext4::Time {
                    sec: time.sec,
                    nsec: time.nsec,
                }
                .validate()?;
            }
        }
        let metadata = &mut self.inodes[index].metadata;
        if let Some(atime) = atime {
            metadata.atime = atime;
        }
        if let Some(mtime) = mtime {
            metadata.mtime = mtime;
        }
        if atime.is_some() || mtime.is_some() {
            metadata.ctime = self.now;
            self.inodes[index].changed(false);
            #[cfg(feature = "disk")]
            self.notify_file(node, inotify::ATTRIB, None);
        }
        Ok(())
    }

    fn data(&self, inode: &Inode) -> &[u8] {
        if inode.kind() == S_IFLNK && inode.metadata.ino & (1 << 62) != 0 {
            return &self.proc_alias[..inode.metadata.size as usize];
        }
        let extent = inode.data;
        &self.ram[extent.start..extent.start + extent.len]
    }

    #[cfg(feature = "disk")]
    fn extent_bytes(&self, index: usize) -> &[u8] {
        let inode = &self.inodes[index];
        #[cfg(keruba_dynamic_disk)]
        if self.heap_memory.is_some() {
            return &self.inodes.contents(index).dense()[..inode.data.len];
        }
        self.data(inode)
    }

    fn extent_bytes_mut(&mut self, index: usize) -> &mut [u8] {
        #[cfg(keruba_dynamic_disk)]
        if self.heap_memory.is_some() {
            return self.inodes.contents_mut(index).dense_mut();
        }
        let extent = self.inodes[index].data;
        &mut self.ram[extent.start..extent.start + extent.capacity]
    }

    #[cfg(keruba_dynamic_ram)]
    fn sparse_heap(&self, _index: usize) -> bool {
        #[cfg(keruba_dynamic_disk)]
        if self.inodes[_index].backing.is_some() {
            return false;
        }
        self.heap_memory.is_some()
    }

    #[cfg(keruba_dynamic_ram)]
    fn sparse_page_limit(&self, _index: usize) -> usize {
        #[cfg(keruba_dynamic_disk)]
        if let Some(slot) = self.inodes[_index].tmpfs {
            return self.tmpfs_data_limit(slot, _index) / crate::layout::PAGE;
        }
        usize::MAX
    }

    fn file_data(&self, _node: Node, inode: &Inode) -> Result<&[u8]> {
        #[cfg(keruba_dynamic_ram)]
        if !_node.special() && self.sparse_heap(_node.index) {
            return self
                .inodes
                .contents(_node.index)
                .contiguous(inode.data.len)
                .ok_or(ENOSPC);
        }
        #[cfg(keruba_dynamic_disk)]
        if self.heap_memory.is_some() && !_node.special() {
            return Ok(self.extent_bytes(_node.index));
        }
        Ok(self.data(inode))
    }

    /// Borrow resident regular bytes. Heap-backed sparse files can use
    /// file_bytes for a contiguous copy or read_at for a bounded range.

    pub fn regular(&self, node: Node) -> Result<&[u8]> {
        let inode = self.inode(node)?;
        check_regular(inode)?;
        if node.special() {
            return Err(ENXIO);
        }
        #[cfg(feature = "large-root")]
        if inode.cgroup_field.is_some() {
            return Err(ENXIO);
        }
        #[cfg(feature = "disk")]
        if inode.unloaded() {
            return Err(ENOSPC);
        }
        self.file_data(node, inode)
    }

    /// Borrow dense files and materialize sparse contents only if a
    /// consumer such as the executable loader needs a contiguous view.
    #[cfg(keruba_dynamic_ram)]
    pub fn file_bytes(&self, node: Node) -> Result<FileBytes<'_>> {
        let file = self.file_view(node)?;
        match file.storage {
            FileStorage::Borrowed(bytes) => Ok(Cow::Borrowed(bytes)),
            FileStorage::Heap(contents) => {
                if let Some(bytes) = contents.contiguous(file.len) {
                    return Ok(Cow::Borrowed(bytes));
                }
                let mut bytes = dynamic::zeroed(file.len)?;
                contents.read(0, &mut bytes);
                Ok(Cow::Owned(bytes))
            }
        }
    }

    #[cfg(keruba_dynamic_ram)]
    pub fn file_view(&self, node: Node) -> Result<FileView<'_>> {
        let inode = self.inode(node)?;
        check_regular(inode)?;
        if node.special() {
            return Err(ENXIO);
        }
        #[cfg(feature = "disk")]
        if inode.unloaded() {
            return Err(ENOSPC);
        }
        let storage = if self.sparse_heap(usize::from(node.index)) {
            FileStorage::Heap(self.inodes.contents(node.index))
        } else {
            FileStorage::Borrowed(self.file_data(node, inode)?)
        };
        Ok(FileView {
            storage,
            len: inode.data.len,
        })
    }

    /// Validate the object and order RAM stores. The syscall layer also
    /// flushes the volume when the requested backing store is persistent.
    pub fn sync(&self, node: Option<Node>) -> Result<()> {
        if let Some(node) = node {
            let kind = self.inode(node)?.kind();
            if !matches!(kind, S_IFREG | S_IFDIR) || node.special() {
                return Err(EINVAL);
            }
        }
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
        Ok(())
    }

    pub fn accessed(&mut self, node: Node) -> Result<()> {
        self.record_read(node, false)
    }

    pub fn record_read(&mut self, node: Node, noatime: bool) -> Result<()> {
        check_regular(self.inode(node)?)?;
        if node.special() {
            return Err(ENXIO);
        }
        #[cfg(feature = "disk")]
        self.notify_file(node, inotify::ACCESS, None);
        if noatime {
            return Ok(());
        }
        #[cfg(feature = "disk")]
        {
            let mount = self.tmpfs_for(node);
            if self.readonly_ext4(node)
                || mount.is_some_and(|m| m.readonly() || m.flags & tmpfs::MS_NOATIME != 0)
            {
                return Ok(());
            }
            if self.on_ext4(node) || mount.is_some_and(tmpfs::Mount::relatime) {
                // Relatime permits one update after a change and refreshes
                // at least once a day when a file continues to be read.
                let m = self.inode(node)?.metadata;
                let newer = |x: Timespec| (m.atime.sec, m.atime.nsec) > (x.sec, x.nsec);
                if newer(m.ctime)
                    && newer(m.mtime)
                    && self.now.sec.saturating_sub(m.atime.sec) < 86400
                {
                    return Ok(());
                }
            }
        }
        let inode = &mut self.inodes[usize::from(node.index)];
        inode.metadata.atime = self.now;
        inode.changed(false);
        Ok(())
    }

    pub fn readlink(&self, node: Node) -> Result<&[u8]> {
        let inode = self.inode(node)?;
        if inode.kind() != S_IFLNK {
            return Err(EINVAL);
        }
        self.file_data(node, inode)
    }

    pub fn read(&mut self, node: Node, offset: u64, buf: &mut [u8]) -> Result<usize> {
        self.read_with_options(node, offset, buf, false)
    }

    pub fn read_with_options(
        &mut self,
        node: Node,
        offset: u64,
        buf: &mut [u8],
        noatime: bool,
    ) -> Result<usize> {
        let count = self.read_at(node, offset, buf)?;
        if count != 0 {
            self.record_read(node, noatime)?;
        }
        Ok(count)
    }

    /// Read regular bytes without recording access. Only EOF limits the
    /// number of bytes returned, including when the range crosses a hole.
    #[cfg(keruba_dynamic_ram)]
    pub fn read_at(&self, node: Node, offset: u64, buf: &mut [u8]) -> Result<usize> {
        let file = self.file_view(node)?;
        Ok(usize::try_from(offset)
            .ok()
            .map_or(0, |at| file.read(at, buf)))
    }

    #[cfg(not(keruba_dynamic_ram))]
    pub fn read_at(&self, node: Node, offset: u64, buf: &mut [u8]) -> Result<usize> {
        let data = self.regular(node)?;
        let Some(offset) = usize::try_from(offset)
            .ok()
            .filter(|&offset| offset < data.len())
        else {
            return Ok(0);
        };
        let count = (data.len() - offset).min(buf.len());
        buf[..count].copy_from_slice(&data[offset..offset + count]);
        Ok(count)
    }

    pub fn write(
        &mut self,
        node: Node,
        offset: u64,
        buf: &[u8],
        append: bool,
    ) -> Result<(usize, u64)> {
        self.writable(node)?;
        let index = self.inode_index(node)?;
        let inode = &self.inodes[index];
        #[cfg(keruba_xavier_raw)]
        inode.check_block_write()?;
        check_regular(inode)?;
        #[cfg(feature = "large-root")]
        if inode.cgroup_field.is_some() {
            return Err(ENXIO);
        }
        #[cfg(feature = "disk")]
        if inode.unloaded() {
            return Err(ENOSPC);
        }
        let offset = if append { inode.metadata.size } else { offset };
        if buf.is_empty() {
            return Ok((0, offset));
        }
        self.check_memfd_write(index, offset, buf.len())?;
        let offset = usize::try_from(offset).map_err(|_| ENOSPC)?;
        #[cfg(keruba_dynamic_ram)]
        if self.sparse_heap(index) {
            let end = offset
                .checked_add(buf.len())
                .ok_or(ENOSPC)?
                .min(i64::MAX as usize);
            if end <= offset {
                return Err(ENOSPC);
            }
            let page_limit = self.sparse_page_limit(index);
            let count =
                self.inodes
                    .contents_mut(index)
                    .write(offset, &buf[..end - offset], page_limit)?;
            let next = offset + count;
            self.set_len(index, self.inodes[index].data.len.max(next));
            #[cfg(feature = "disk")]
            self.notify_file(node, inotify::MODIFY, None);
            return Ok((count, next as u64));
        }
        let limit = self.data_length_limit(index);
        #[cfg(keruba_dynamic_disk)]
        if self.heap_memory.is_some() && inode.backing.is_some() && offset >= limit {
            return Err(27); // EFBIG
        }
        let end = offset.checked_add(buf.len()).ok_or(ENOSPC)?.min(limit);
        if offset >= end {
            return Err(ENOSPC);
        }
        #[cfg(feature = "disk")]
        let end = self.disk_write_limit(index, offset, end)?;
        let requested = inode.data.len.max(end);
        let max_len = self.grow_extent(index, requested, offset + 1)?;
        let end = end.min(max_len);
        let count = end - offset;
        let old_len = self.inodes[index].data.len;
        let bytes = self.extent_bytes_mut(index);
        bytes[old_len..old_len.max(offset)].fill(0);
        bytes[offset..end].copy_from_slice(&buf[..count]);
        self.set_len(index, old_len.max(end));
        self.pages.write(index, offset, end);
        #[cfg(feature = "disk")]
        self.notify_file(node, inotify::MODIFY, None);
        Ok((count, end as u64))
    }

    pub fn truncate(&mut self, node: Node, len: u64) -> Result<()> {
        self.writable(node)?;
        let index = self.inode_index(node)?;
        #[cfg(keruba_xavier_raw)]
        self.inodes[index].check_block_write()?;
        check_regular(&self.inodes[index])?;
        if self.inodes[index]
            .memfd_seals
            .is_some_and(|seals| !seals.allows_resize(len, self.inodes[index].metadata.size))
        {
            return Err(EPERM);
        }
        #[cfg(feature = "large-root")]
        if self.inodes[index].cgroup_field.is_some() {
            return Err(ENXIO);
        }
        let len = usize::try_from(len).map_err(|_| ENOSPC)?;
        // This eager file cache cannot invalidate live aliases on shrink.
        #[cfg(any(keruba_file_alias, all(test, keruba_dynamic_disk)))]
        if (len as u64) < self.inodes[index].metadata.size && self.has_shared_pages(node) {
            return Err(16);
        }
        let old_len = self.inodes[index].data.len;
        #[cfg(keruba_dynamic_ram)]
        if self.sparse_heap(index) {
            if len > i64::MAX as usize {
                return Err(ENOSPC);
            }
            if len < old_len {
                self.inodes.contents_mut(index).truncate(len);
            }
            self.set_len(index, len);
            #[cfg(feature = "disk")]
            self.notify_file(node, inotify::MODIFY, None);
            return Ok(());
        }
        #[cfg(feature = "disk")]
        if len != 0 && self.inodes[index].unloaded() {
            return Err(ENOSPC);
        }
        if len > old_len {
            self.grow_extent(index, len, len)?;
            self.extent_bytes_mut(index)[old_len..len].fill(0);
        } else if len == 0 {
            self.set_extent(index, Extent::EMPTY);
        } else {
            let limit = (len < old_len).then_some(len);
            #[cfg(feature = "disk")]
            let limit = if self.inodes[index].tmpfs.is_some() {
                Some(len.next_multiple_of(crate::layout::PAGE))
            } else {
                limit
            };
            if let Some(limit) = limit {
                let extent = self.inodes[index].data;
                self.set_extent(
                    index,
                    Extent {
                        capacity: extent.capacity.min(limit),
                        ..extent
                    },
                );
            }
        }
        self.set_len(index, len);
        #[cfg(feature = "disk")]
        self.notify_file(node, inotify::MODIFY, None);
        Ok(())
    }

    fn set_len(&mut self, index: usize, len: usize) {
        #[cfg(keruba_dynamic_ram)]
        let sparse = self.sparse_heap(index);
        #[cfg(not(keruba_dynamic_ram))]
        let sparse = false;
        #[cfg(keruba_dynamic_disk)]
        if sparse {
            let inode = self.inodes[index];
            let capacity = self.inodes.contents(index).resident_bytes();
            if capacity != inode.data.capacity {
                self.account_tmpfs(inode.tmpfs, (1, inode.data.capacity), (1, capacity));
                self.inodes.set(
                    index,
                    Inode {
                        data: Extent {
                            capacity,
                            ..inode.data
                        },
                        ..inode
                    },
                );
            }
        }
        let inode = &mut self.inodes[index];
        if !sparse {
            #[cfg(not(feature = "disk"))]
            let page_len = len;
            #[cfg(feature = "disk")]
            let page_len = inode.tmpfs.map_or(len, |_| inode.data.capacity);
            self.pages.resize(index, page_len);
        }
        inode.changed(true);
        inode.data.len = len;
        inode.metadata.size = len as u64;
        inode.metadata.mtime = self.now;
        inode.metadata.ctime = self.now;
    }

    // Truncate requires the requested length. A write can use a shorter gap
    // if it still reaches the first byte being written.
    fn grow_extent(&mut self, index: usize, requested: usize, minimum: usize) -> Result<usize> {
        #[cfg(feature = "disk")]
        let requested = if let Some(slot) = self.inodes[index].tmpfs {
            requested.min(self.tmpfs_data_limit(slot, index))
        } else {
            requested
        };
        if requested < minimum {
            return Err(ENOSPC);
        }
        if self.inodes[index].data.capacity >= requested {
            #[cfg(keruba_dynamic_ram)]
            self.pages.prepare(index, requested)?;
            return Ok(requested);
        }
        #[cfg(keruba_dynamic_disk)]
        if self.heap_memory.is_some() {
            return self.grow_heap_extent(index, requested, minimum);
        }
        let (start, capacity) = self.growth_space(index, requested);
        #[cfg(feature = "disk")]
        let (start, capacity) = if capacity < requested {
            self.reclaim_cache(index, requested);
            self.growth_space(index, requested)
        } else {
            (start, capacity)
        };
        let old = self.inodes[index].data;
        if capacity < minimum {
            return Err(ENOSPC);
        }
        #[cfg(keruba_dynamic_ram)]
        self.pages.prepare(index, capacity)?;
        if capacity > old.capacity {
            if start != old.start {
                self.ram.copy_within(old.start..old.start + old.len, start);
            }
            self.set_extent(
                index,
                Extent {
                    start,
                    len: old.len,
                    capacity,
                },
            );
        }
        Ok(capacity)
    }

    fn data_length_limit(&self, _index: usize) -> usize {
        #[cfg(keruba_dynamic_disk)]
        if self.heap_memory.is_some() {
            return if self.inodes[_index].backing.is_some() {
                crate::ext4::MAX_FILE_BYTES as usize
            } else {
                isize::MAX as usize
            };
        }
        self.ram.len()
    }

    #[cfg(keruba_dynamic_disk)]
    fn grow_heap_extent(
        &mut self,
        index: usize,
        requested: usize,
        minimum: usize,
    ) -> Result<usize> {
        if minimum > self.data_length_limit(index) {
            return Err(if self.inodes[index].backing.is_some() {
                27
            } else {
                ENOSPC
            });
        }
        let old = self.inodes[index].data;
        let mut available = requested.min(self.data_length_limit(index));
        if self.inodes[index].backing.is_some() {
            self.reclaim_cache(index, available);
            available = available.min(self.ext4_cache_space(index));
        }
        if available < minimum {
            return Err(ENOSPC);
        }
        self.pages.prepare(index, available)?;
        let capacity = self
            .inodes
            .contents_mut(index)
            .grow_dense(available, minimum)?;
        self.set_extent(index, Extent { capacity, ..old });
        Ok(capacity)
    }

    fn growth_space(&self, index: usize, requested: usize) -> (usize, usize) {
        // Prefer to grow in place. Only sort the other extents when moving
        // the contents might help.
        let start = self.inodes[index].data.start;
        if let Some(end) = start
            .checked_add(requested)
            .filter(|&n| n <= self.ram.len())
        {
            #[cfg(keruba_dynamic_ram)]
            let overlaps = {
                let following = self.inodes.next_extent((start, index + 1));
                let at_start = self.inodes.next_extent((0, 0));
                // A file with no current allocation reserves from byte zero.
                let other = if self.inodes[index].data.capacity == 0 {
                    at_start
                } else {
                    following
                };
                other.is_some_and(|i| self.inodes[i].data.start < end)
            };
            #[cfg(not(keruba_dynamic_ram))]
            let overlaps = self.resident_extent_indices().any(|i| {
                let data = self.inodes[i].data;
                i != index && data.start < end && start < data.start + data.capacity
            });
            if !overlaps {
                return (start, requested);
            }
        }
        let (position, available) = self.gap_for(requested, Some(index));
        (position, available.min(requested))
    }

    fn find_gap(&self, len: usize, ignore: Option<usize>) -> Result<usize> {
        if len == 0 {
            return Ok(0);
        }
        if len > self.ram.len() {
            return Err(ENOSPC);
        }
        let (start, available) = self.gap_for(len, ignore);
        (available >= len).then_some(start).ok_or(ENOSPC)
    }

    // Return the first full fit or the earliest largest gap for a short
    // write. Sort only live indices, using 2 bytes per slot. Rechecking
    // every inode at each extent made large symlink directories costly
    // to build and reload even when all the data was packed in order.
    fn gap_for(&self, requested: usize, ignore: Option<usize>) -> (usize, usize) {
        #[cfg(keruba_dynamic_ram)]
        {
            let end = self
                .inodes
                .last_extent()
                .map_or(0, |extent| extent.start + extent.capacity);
            if self.inodes.bytes_held() == end && ignore.is_none() {
                return (end, self.ram.len() - end);
            }
            return self.first_gap(
                requested,
                self.inodes.extents().filter(|&i| Some(i) != ignore),
            );
        }
        #[cfg(not(keruba_dynamic_ram))]
        {
            let mut order = [0u16; MAX_INODES + info::SLOTS];
            let used = self.ordered_extents(&mut order, ignore);
            self.first_gap(requested, used.iter().copied().map(usize::from))
        }
    }

    fn first_gap(&self, requested: usize, used: impl Iterator<Item = usize>) -> (usize, usize) {
        let mut start = 0;
        let mut best = (0, 0);
        for i in used {
            let extent = self.inodes[i].data;
            let available = extent.start - start;
            if available >= requested {
                return (start, available);
            }
            if available > best.1 {
                best = (start, available);
            }
            start = extent.start + extent.capacity;
        }
        let tail = self.ram.len() - start;
        if tail > best.1 { (start, tail) } else { best }
    }

    #[cfg(not(keruba_dynamic_ram))]
    fn ordered_extents<'s>(
        &self,
        order: &'s mut [u16; MAX_INODES + info::SLOTS],
        ignore: Option<usize>,
    ) -> &'s [u16] {
        let mut count = 0;
        for i in self.resident_extent_indices() {
            if Some(i) != ignore {
                order[count] = i as u16;
                count += 1;
            }
        }
        let used = &mut order[..count];
        used.sort_unstable_by_key(|&i| self.inodes[usize::from(i)].data.start);
        used
    }

    pub fn seek(&self, node: Node, offset: u64, delta: i64, whence: i32) -> Result<u64> {
        let inode = self.inode(node)?;
        #[cfg(keruba_xavier_raw)]
        if inode.kind() == S_IFBLK {
            return Err(ENXIO);
        }
        if inode.kind() == S_IFCHR {
            return Err(ESPIPE);
        }
        let base = match whence {
            0 => 0,
            1 => offset,
            2 => self.stat(node)?.size,
            3 | 4 if inode.kind() == S_IFREG => {
                if delta < 0 {
                    return Err(EINVAL);
                }
                if delta as u64 >= inode.metadata.size {
                    return Err(ENXIO);
                }
                #[cfg(feature = "disk")]
                if inode.unloaded() {
                    return Err(ENOSPC);
                }
                #[cfg(keruba_dynamic_ram)]
                if self.sparse_heap(usize::from(node.index)) {
                    return self.inodes.contents(node.index).seek(
                        delta as usize,
                        inode.data.len,
                        whence == 3,
                    );
                }
                return self.pages.seek(
                    usize::from(node.index),
                    delta as usize,
                    inode.data.len,
                    whence == 3,
                );
            }
            _ => return Err(EINVAL),
        };
        base.checked_add_signed(delta)
            .filter(|&offset| offset <= i64::MAX as u64)
            .ok_or(EINVAL)
    }

    /// Add one archive entry. Missing parent directories can be supplied
    /// later with their real metadata. Archive paths never follow symlinks.
    pub fn insert_newc(&mut self, entry: NewcEntry<'_>) -> Result<()> {
        validate_path(entry.path)?;
        if entry.path[0] == b'/' {
            return Err(EINVAL);
        }
        let kind = entry.mode & S_IFMT;
        if kind != S_IFDIR
            && (entry.path.ends_with(b"/")
                || entry.path.rsplit(|&byte| byte == b'/').next() == Some(b"."))
        {
            return Err(ENOTDIR);
        }
        match kind {
            S_IFREG => {}
            S_IFLNK => validate_path(entry.data)?,
            S_IFDIR | S_IFCHR if entry.data.is_empty() => {}
            #[cfg(feature = "disk")]
            S_IFBLK
                if entry.data.is_empty() && (entry.major, entry.minor) == (disk::VDA_MAJOR, 0) => {}
            _ => return Err(EINVAL),
        }
        let metadata = Stat {
            mode: kind | (entry.mode & PERMS),
            uid: entry.uid,
            gid: entry.gid,
            major: entry.major,
            minor: entry.minor,
            ..Stat::default()
        };
        let mut components = entry
            .path
            .split(|&byte| byte == b'/')
            .filter(|part| !part.is_empty() && *part != b".")
            .peekable();
        let mut parent = ROOT;
        if components.peek().is_none() {
            if kind != S_IFDIR {
                return Err(EISDIR);
            }
            self.update_archive_dir(ROOT, metadata)?;
            return Ok(());
        }
        for part in components.clone() {
            if part == b".." {
                return Err(EINVAL);
            }
            Name::new(part)?;
        }
        while let Some(part) = components.next() {
            let name = Name::new(part)?;
            if components.peek().is_none() {
                match self.child(parent, part) {
                    Some(node) if kind == S_IFDIR => self.update_archive_dir(node, metadata)?,
                    Some(_) => return Err(EEXIST),
                    None => {
                        self.add(parent, name, metadata, entry.data)?;
                    }
                }
                return Ok(());
            }
            parent = match self.child(parent, part) {
                Some(node) => {
                    self.dir(node)?;
                    node
                }
                None => {
                    let mode = self.new_mode(parent, S_IFDIR, 0o755, 0)?;
                    self.add(parent, name, mode, &[])?
                }
            };
        }
        Ok(())
    }

    fn update_archive_dir(&mut self, node: Node, metadata: Stat) -> Result<()> {
        self.dir(node)?;
        self.writable(node)?;
        let index = self.inode_index(node)?;
        let old = &mut self.inodes[index].metadata;
        old.mode = metadata.mode;
        old.uid = metadata.uid;
        old.gid = metadata.gid;
        Ok(())
    }
}

fn validate_path(path: &[u8]) -> Result<()> {
    if path.is_empty() {
        return Err(ENOENT);
    }
    if path.len() >= PATH_MAX {
        return Err(ENAMETOOLONG);
    }
    if path.contains(&0) {
        return Err(EINVAL);
    }
    Ok(())
}

fn check_regular(inode: &Inode) -> Result<()> {
    match inode.kind() {
        S_IFREG => Ok(()),
        S_IFDIR => Err(EISDIR),
        S_IFCHR => Err(ENXIO),
        #[cfg(keruba_xavier_raw)]
        S_IFBLK => Err(ENXIO),
        _ => Err(EINVAL),
    }
}

#[cfg(test)]
#[path = "vfs/tests.rs"]
mod tests;
