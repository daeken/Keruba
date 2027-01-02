//! Synthetic process entries. An open descriptor can outlive removal without
//! pinning the task or referring to a successor. PIDs never repeat in a boot.
use super::*;

/// Copy the initial command line before releasing firmware-owned storage.
/// A proc read includes one newline but no terminating NUL.
#[derive(Debug, PartialEq, Eq)]
pub struct CommandLine {
    bytes: [u8; 4097],
    len: usize,
}
impl CommandLine {
    pub fn new(args: &[u8]) -> Self {
        let mut bytes = [0; 4097];
        let n = args.len().min(bytes.len() - 1);
        bytes[..n].copy_from_slice(&args[..n]);
        bytes[n] = b'\n';
        Self { bytes, len: n + 1 }
    }

    pub fn line(&self) -> &[u8] {
        &self.bytes[..self.len]
    }
}
impl Default for CommandLine {
    fn default() -> Self {
        Self::new(b"")
    }
}

// Graphics processes run several workers each on the eight-core board.
// The scheduler counts every thread even when they share a single mm.
pub const TASKS: usize = if cfg!(feature = "xavier-root") {
    64
} else if cfg!(feature = "server-root") {
    32
} else {
    16
};
const SELF: usize = 0;
const UPTIME: usize = 1;
const START: usize = 2;
const FIELDS: &[&[u8]] = &[
    b"fd",
    b"stat",
    b"status",
    b"cmdline",
    b"comm",
    b"auxv",
    b"oom_score_adj",
    #[cfg(feature = "disk")]
    b"mounts",
    #[cfg(feature = "large-root")]
    b"cgroup",
    #[cfg(feature = "large-root")]
    b"mountinfo",
    #[cfg(feature = "xavier-root")]
    b"maps",
];
const WIDTH: usize = 1 + FIELDS.len();
const CPUINFO: usize = START + WIDTH * TASKS;
const CPUSTAT: usize = CPUINFO + 1;
const CMDLINE: usize = CPUSTAT + 1;
#[cfg(feature = "disk")]
const MOUNTS: usize = CMDLINE + 1;
#[cfg(feature = "disk")]
const FILESYSTEMS: usize = MOUNTS + 1;
#[path = "info/control.rs"]
mod control;
pub use control::Control;
#[cfg(feature = "disk")]
const CONTROL_START: usize = FILESYSTEMS + 1;
#[cfg(not(feature = "disk"))]
const CONTROL_START: usize = CMDLINE + 1;
const VERSION: usize = CONTROL_START + control::COUNT;
const MEMINFO: usize = VERSION + 1;
// Each slot has a direct /proc/<tid> view and a view in its leader's
// task directory. They have different parents and stat accounting.
// Only leaders have their own task directory or appear in root listings.
const THREAD_SELF: usize = MEMINFO + 1;
const LISTS: usize = THREAD_SELF + 1;
const MEMBERS: usize = LISTS + TASKS;
const TASK_END: usize = MEMBERS + WIDTH * TASKS;
#[cfg(keruba_network)]
const NET: usize = TASK_END;
#[cfg(keruba_network)]
const NET_DEV: usize = NET + 1;
#[cfg(keruba_network)]
const NET_ROUTE: usize = NET_DEV + 1;
#[cfg(keruba_network)]
const NET_PNP: usize = NET_ROUTE + 1;
#[cfg(keruba_network)]
pub(super) const SLOTS: usize = NET_PNP + 1;
#[cfg(not(keruba_network))]
pub(super) const SLOTS: usize = TASK_END;

// Proc has a fixed, short vocabulary and decimal TIDs. It never needs
// a mutable DirectoryEntry with a 255-byte name, link serial and two
// nodes. The inode already records the generation and parent.
#[derive(Clone, Copy)]
pub(super) struct ProcName {
    len: u8,
    bytes: [u8; 15],
}
impl ProcName {
    pub(super) const EMPTY: Self = Self {
        len: 0,
        bytes: [0; 15],
    };

    fn new(name: &[u8]) -> Self {
        let mut stored = Self::EMPTY;
        assert!(!name.is_empty() && name.len() <= stored.bytes.len());
        stored.bytes[..name.len()].copy_from_slice(name);
        stored.len = name.len() as u8;
        stored
    }

    pub(super) fn get(&self) -> Option<&[u8]> {
        (self.len != 0).then_some(&self.bytes[..self.len as usize])
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Info {
    Uptime,
    #[cfg(feature = "disk")]
    Mounts,
    #[cfg(feature = "disk")]
    Filesystems,
    CpuInfo,
    MemInfo,
    CpuStat,
    BootCommandLine,
    KernelVersion,
    #[cfg(keruba_network)]
    NetDirectory,
    #[cfg(keruba_network)]
    NetDev,
    #[cfg(keruba_network)]
    NetRoute,
    #[cfg(keruba_network)]
    NetPnp,
    Process(usize),
    Descriptors(usize),
    Tasks,
    Stat(usize),
    ThreadStat(usize),
    Status(usize),
    #[cfg(feature = "xavier-root")]
    Maps(usize),
    Cmdline(usize),
    Comm(usize),
    Auxv(usize),
    OomScoreAdj(usize),
    #[cfg(feature = "large-root")]
    Cgroup(usize),
    #[cfg(feature = "large-root")]
    MountInfo,
    Control(Control),
}

#[derive(Debug, PartialEq, Eq)]
pub enum Writable {
    OomScoreAdj(usize),
    Comm(usize),
}

#[cfg(feature = "disk")]
pub(super) const TMPFS_MOUNT_ID_BASE: u64 = 16;

/// Namespace-local identity shared by stat, statx and proc mountinfo.
#[cfg(feature = "disk")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MountIdentity {
    pub id: u64,
    pub root: bool,
    pub major: u32,
    pub minor: u32,
}
impl Vfs<'_> {
    pub fn in_devpts(&self, node: Node, pts: Option<Node>) -> bool {
        // devpts is flat. The slave nodes and ptmx are character devices,
        // so a directory-only ancestor walk would miss them.
        pts.is_some_and(|p| node == p || self.inode(node).is_ok_and(|i| i.parent == p))
    }

    #[cfg(feature = "disk")]
    pub fn mount_identity(&self, node: Node, pts: Option<Node>) -> MountIdentity {
        let (id, root, major, minor) = if self.in_proc(node) {
            (3, self.proc_root() == Some(node), 0, 2)
        } else if self.in_devpts(node, pts) {
            (5, pts == Some(node), 0, 3)
        } else if let Some(m) = self.tmpfs_for(node) {
            (
                TMPFS_MOUNT_ID_BASE + u64::from(m.id()),
                m.root == node,
                0,
                m.minor(),
            )
        } else if self.on_ext4(node) {
            (2, self.ext4_root() == Some(node), disk::VDA_MAJOR, 0)
        } else {
            (1, node == ROOT, 0, 1)
        };
        MountIdentity {
            id,
            root,
            major,
            minor,
        }
    }
}

impl Node {
    pub(super) fn special(self) -> bool {
        self.proc_slot().is_some()
    }

    pub(super) fn proc_slot(self) -> Option<usize> {
        usize::from(self.index).checked_sub(PROC_INODE_BASE)
    }
}

impl Vfs<'_> {
    pub(super) fn writable(&self, node: Node) -> Result<()> {
        #[cfg(feature = "disk")]
        if self.readonly_ext4(node) || self.tmpfs_for(node).is_some_and(|m| m.readonly()) {
            return Err(30);
        }
        if node.special() || self.proc_root == Some(node) {
            Err(30) // EROFS
        } else {
            Ok(())
        }
    }

    /// Check the generation even for an old descriptor with the same index as
    /// a newly published task.
    pub fn info(&self, node: Node) -> Result<Option<Info>> {
        self.inode(node)?;
        let Some(i) = node.proc_slot() else {
            return Ok(None);
        };
        if let Some(entry) = control::at(i) {
            return Ok(Some(Info::Control(entry)));
        }
        match i {
            SELF | THREAD_SELF => Ok(None),
            UPTIME => Ok(Some(Info::Uptime)),
            CPUINFO => Ok(Some(Info::CpuInfo)),
            MEMINFO => Ok(Some(Info::MemInfo)),
            CPUSTAT => Ok(Some(Info::CpuStat)),
            CMDLINE => Ok(Some(Info::BootCommandLine)),
            VERSION => Ok(Some(Info::KernelVersion)),
            #[cfg(keruba_network)]
            NET => Ok(Some(Info::NetDirectory)),
            #[cfg(keruba_network)]
            NET_DEV => Ok(Some(Info::NetDev)),
            #[cfg(keruba_network)]
            NET_ROUTE => Ok(Some(Info::NetRoute)),
            #[cfg(keruba_network)]
            NET_PNP => Ok(Some(Info::NetPnp)),
            #[cfg(feature = "disk")]
            MOUNTS => Ok(Some(Info::Mounts)),
            #[cfg(feature = "disk")]
            FILESYSTEMS => Ok(Some(Info::Filesystems)),
            LISTS..MEMBERS => Ok(Some(Info::Tasks)),
            _ => {
                let base = if i >= MEMBERS { MEMBERS } else { START };
                let task = (i - base) / WIDTH;
                Ok(Some(match (i - base) % WIDTH {
                    0 => Info::Process(task),
                    1 => Info::Descriptors(task),
                    2 if base == MEMBERS || !self.published_leader(task) => Info::ThreadStat(task),
                    2 => Info::Stat(task),
                    3 => Info::Status(task),
                    4 => Info::Cmdline(task),
                    5 => Info::Comm(task),
                    6 => Info::Auxv(task),
                    7 => Info::OomScoreAdj(task),
                    #[cfg(feature = "disk")]
                    8 => Info::Mounts,
                    #[cfg(feature = "large-root")]
                    9 => Info::Cgroup(task),
                    #[cfg(feature = "large-root")]
                    10 => Info::MountInfo,
                    #[cfg(feature = "xavier-root")]
                    field if field == FIELDS.len() => Info::Maps(task),
                    _ => unreachable!(),
                }))
            }
        }
    }

    pub fn writable_proc_file(&self, node: Node) -> Result<Option<Writable>> {
        if !node.special() {
            return Ok(None);
        }
        let file = match self.info(node)? {
            Some(Info::OomScoreAdj(task)) => Writable::OomScoreAdj(task),
            Some(Info::Comm(task)) => Writable::Comm(task),
            _ => return Ok(None),
        };
        if self.proc_readonly() {
            return Err(30);
        }
        Ok(Some(file))
    }

    pub fn proc_root(&self) -> Option<Node> {
        self.proc_root
    }

    pub fn proc_readonly(&self) -> bool {
        self.proc_flags & MS_RDONLY != 0
    }

    #[cfg(all(feature = "large-root", keruba_dynamic_disk))]
    pub fn proc_tmpfs_subdirectory(&self, node: Node) -> bool {
        self.tmpfs_for(node)
            .is_some_and(|mount| mount.kind == tmpfs::Kind::Tmpfs && mount.root != node)
    }

    #[cfg(all(feature = "large-root", keruba_dynamic_disk))]
    pub fn proc_covering(&self, node: Node) -> Option<Node> {
        if self.proc_covered == Some(node) {
            self.proc_root
        } else {
            None
        }
    }

    pub fn mount_proc(&mut self, root: Node) -> Result<()> {
        self.mount_proc_flags(root, 0)
    }

    pub fn mount_proc_flags(&mut self, root: Node, flags: usize) -> Result<()> {
        if flags & !(MS_RDONLY | MS_NOSUID | MS_NODEV | MS_NOEXEC) != 0 {
            return Err(95);
        }
        #[cfg(all(feature = "large-root", keruba_dynamic_disk))]
        let nested = self.proc_tmpfs_subdirectory(root);
        #[cfg(not(all(feature = "large-root", keruba_dynamic_disk)))]
        let nested = false;
        #[cfg(feature = "disk")]
        if self.on_tmpfs(root) && !nested {
            return Err(EBUSY);
        }
        self.dir(root)?;
        if self.proc_root.is_some() || (!nested && self.has_children(root)) || root.special() {
            return Err(EBUSY);
        }
        #[cfg(all(feature = "large-root", keruba_dynamic_disk))]
        let root = if nested {
            if self.tmpfs_has_submounts(root) {
                return Err(EBUSY);
            }
            let parent = self.dir(root)?.parent;
            let (index, mounted) = self.vacant_inode()?;
            // The covered tmpfs directory remains usable through any
            // existing handles. Proc owns its mount root and device.
            self.publish_inode(
                index,
                Inode {
                    generation: mounted.generation.get(),
                    metadata: Stat {
                        ino: 1,
                        mode: S_IFDIR | 0o555,
                        nlink: 2,
                        atime: self.now,
                        ctime: self.now,
                        mtime: self.now,
                        ..Stat::default()
                    },
                    parent,
                    ..Inode::EMPTY
                },
            );
            self.proc_covered = Some(root);
            mounted
        } else {
            root
        };
        self.proc_root = Some(root);
        self.proc_flags = flags;
        self.publish(SELF, 1, root, b"self", S_IFLNK | 0o777);
        self.publish(THREAD_SELF, 1, root, b"thread-self", S_IFLNK | 0o777);
        self.publish(UPTIME, 1, root, b"uptime", S_IFREG | 0o444);
        self.publish(CPUINFO, 1, root, b"cpuinfo", S_IFREG | 0o444);
        self.publish(CPUSTAT, 1, root, b"stat", S_IFREG | 0o444);
        self.publish(CMDLINE, 1, root, b"cmdline", S_IFREG | 0o444);
        self.publish(VERSION, 1, root, b"version", S_IFREG | 0o444);
        self.publish(MEMINFO, 1, root, b"meminfo", S_IFREG | 0o444);
        #[cfg(feature = "disk")]
        self.publish(MOUNTS, 1, root, b"mounts", S_IFREG | 0o444);
        #[cfg(feature = "disk")]
        self.publish(FILESYSTEMS, 1, root, b"filesystems", S_IFREG | 0o444);
        self.publish_controls(root);
        #[cfg(keruba_network)]
        {
            let net = self.publish(NET, 1, root, b"net", S_IFDIR | 0o555);
            self.publish(NET_DEV, 1, net, b"dev", S_IFREG | 0o444);
            self.publish(NET_ROUTE, 1, net, b"route", S_IFREG | 0o444);
            self.publish(NET_PNP, 1, net, b"pnp", S_IFREG | 0o444);
        }
        Ok(())
    }

    pub fn in_proc(&self, node: Node) -> bool {
        node.special() || self.proc_root == Some(node)
    }

    /// The caller checks task cwd and descriptor references, including
    /// synthetic nodes (these do not carry individual reference counts).
    #[cfg(feature = "disk")]
    pub fn umount_proc(&mut self, root: Node) -> Result<()> {
        if self.proc_root != Some(root) {
            return Err(EINVAL);
        }
        if self.dir(root)?.refs != 0 {
            return Err(EBUSY);
        }
        // Children must disappear before the owning task directory,
        // even when a worker reused a slot below its leader.
        for leader in [false, true] {
            for task in 0..TASKS {
                if self.proc_names[START + task * WIDTH].get().is_some()
                    && self.published_leader(task) == leader
                {
                    self.unpublish_task(task);
                }
            }
        }
        // Static controls were published parent-first. Retire them
        // child-first too, balancing /proc/sys's link on the mount point.
        for slot in (0..SLOTS).rev() {
            if self.proc_names[slot].get().is_some() {
                self.withdraw(slot, true);
            }
        }
        self.proc_alias.fill(0);
        self.proc_caller = None;
        self.proc_root = None;
        self.proc_flags = 0;
        #[cfg(all(feature = "large-root", keruba_dynamic_disk))]
        if self.proc_covered.take().is_some() {
            let index = self.inode_index(root).expect("mounted proc root");
            self.inodes[index].metadata.nlink = 0;
            self.reclaim(index);
        }
        Ok(())
    }

    fn published_leader(&self, task: usize) -> bool {
        self.proc_names[LISTS + task].get().is_some()
    }

    fn proc_node(&self, slot: usize) -> Node {
        let i = PROC_INODE_BASE + slot;
        Node::new(i as InodeIndex, self.inodes[i].generation)
    }

    pub(super) fn proc_entries_from(
        &self,
        parent: Node,
        from: usize,
    ) -> impl Iterator<Item = (usize, Node, &[u8])> + '_ {
        let first = from.saturating_sub(PROC_DIRENT_BASE);
        let end = if parent.special() || self.proc_root == Some(parent) {
            SLOTS
        } else {
            0
        };
        (first..end).filter_map(move |slot| {
            let name = self.proc_names[slot].get()?;
            (self.inodes[PROC_INODE_BASE + slot].parent == parent)
                .then(|| (PROC_DIRENT_BASE + slot, self.proc_node(slot), name))
        })
    }

    // A nonleader TID resolves by name at the proc root, but only a
    // group's task directory lists the individual threads.
    pub(super) fn hidden_thread(&self, _parent: Node, slot: usize) -> bool {
        #[cfg(keruba_dynamic_ram)]
        if !self.in_proc(_parent) {
            return false;
        }
        let Some(offset) = slot.checked_sub(PROC_DIRENT_BASE + START) else {
            return false;
        };
        offset < WIDTH * TASKS
            && offset.is_multiple_of(WIDTH)
            && !self.published_leader(offset / WIDTH)
    }

    /// Both aliases change together. A recycled slot has a new node
    /// generation, even on a proc remount with the same numeric TID.
    pub fn set_caller(&mut self, task: usize) {
        if self.proc_root.is_none() {
            return;
        }
        let slot = MEMBERS + task * WIDTH;
        let member = self.proc_node(slot);
        if self.proc_caller == Some(member) {
            return;
        }
        let parent = self.inodes[PROC_INODE_BASE + slot].parent;
        let leader = usize::from(parent.index) - (PROC_INODE_BASE + LISTS);
        let group = self.proc_names[START + leader * WIDTH]
            .get()
            .expect("published leader");
        let tid = self.proc_names[slot].get().expect("published caller");
        let mut len = 0;
        for part in [group, b"/task/", tid] {
            self.proc_alias[len..len + part.len()].copy_from_slice(part);
            len += part.len();
        }
        self.inodes[PROC_INODE_BASE + SELF].metadata.size = group.len() as u64;
        self.inodes[PROC_INODE_BASE + THREAD_SELF].metadata.size = len as u64;
        self.proc_caller = Some(member);
    }

    pub fn publish_task(&mut self, task: usize, pid: i32) {
        self.publish_thread(task, pid, task);
    }

    pub fn publish_thread(&mut self, task: usize, tid: i32, leader: usize) {
        let Some(root) = self.proc_root else { return };
        assert!(task < TASKS && tid > 0 && leader < TASKS);
        let mut digits = [0; 10];
        let mut at = digits.len();
        let mut value = tid;
        while value > 0 {
            at -= 1;
            digits[at] = b'0' + (value % 10) as u8;
            value /= 10;
        }
        let name = &digits[at..];
        let id = tid as u32;
        let direct = START + task * WIDTH;
        let dir = self.publish(direct, id, root, name, S_IFDIR | 0o555);
        let list = if task == leader {
            self.publish(LISTS + task, id, dir, b"task", S_IFDIR | 0o555)
        } else {
            // The direct entry is lookup-only. It contributes no link
            // to the count of processes visible at the root.
            self.touch_dir(root, -1);
            assert!(self.published_leader(leader));
            self.proc_node(LISTS + leader)
        };
        self.publish_fields(direct, id, dir);
        let member = MEMBERS + task * WIDTH;
        let view = self.publish(member, id, list, name, S_IFDIR | 0o555);
        self.publish_fields(member, id, view);
    }

    fn publish_fields(&mut self, start: usize, id: u32, parent: Node) {
        for (i, name) in FIELDS.iter().enumerate() {
            let mode = match *name {
                b"fd" => S_IFDIR | 0o500,
                b"auxv" => S_IFREG | 0o400,
                b"oom_score_adj" | b"comm" => S_IFREG | 0o644,
                _ => S_IFREG | 0o444,
            };
            self.publish(start + 1 + i, id, parent, name, mode);
        }
    }

    pub fn unpublish_task(&mut self, task: usize) {
        if self.proc_root.is_none() {
            return;
        }
        let member = MEMBERS + task * WIDTH;
        for slot in (member..member + WIDTH).rev() {
            self.withdraw(slot, true);
        }
        let leader = self.published_leader(task);
        if leader {
            self.withdraw(LISTS + task, true);
        }
        let start = START + task * WIDTH;
        for slot in (start..start + WIDTH).rev() {
            self.withdraw(slot, slot != start || leader);
        }
    }

    fn withdraw(&mut self, slot: usize, listed: bool) {
        assert!(self.proc_names[slot].get().is_some());
        self.proc_names[slot] = ProcName::EMPTY;
        let i = PROC_INODE_BASE + slot;
        let inode = self.inodes[i];
        if listed && inode.kind() == S_IFDIR {
            self.touch_dir(inode.parent, -1);
        }
        self.inodes[i] = Inode {
            generation: inode.generation,
            ..Inode::EMPTY
        };
    }

    fn publish(
        &mut self,
        slot: usize,
        generation: u32,
        parent: Node,
        name: &[u8],
        mode: u32,
    ) -> Node {
        let i = PROC_INODE_BASE + slot;
        assert!(self.proc_names[slot].get().is_none());
        // A remount can publish the same live pid into a retired slot.
        let generation = InodeGeneration::from(generation);
        #[cfg(feature = "disk")]
        let generation = generation.max(
            self.inodes[i]
                .generation
                .checked_add(1)
                .expect("proc generation"),
        );
        assert!(generation > self.inodes[i].generation);
        let node = Node::new(i as InodeIndex, generation);
        let dir = mode & S_IFMT == S_IFDIR;
        #[cfg(keruba_dynamic_ram)]
        let ino_index = slot;
        #[cfg(not(keruba_dynamic_ram))]
        let ino_index = i;
        let metadata = Stat {
            ino: PROC_STAT_INODE_BASE | (u64::from(generation) << 16) | ino_index as u64,
            mode,
            nlink: if dir { 2 } else { 1 },
            ctime: self.now,
            mtime: self.now,
            atime: self.now,
            ..Stat::default()
        };
        self.inodes[i] = Inode {
            generation,
            metadata,
            parent,
            ..Inode::EMPTY
        };
        self.proc_names[slot] = ProcName::new(name);
        if dir {
            self.touch_dir(parent, 1);
        }
        node
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_line_is_an_owned_bounded_line() {
        let mut args = *b"init=/sbin/init rw";
        let cmd = CommandLine::new(&args);
        args.fill(0);
        assert_eq!(cmd.line(), b"init=/sbin/init rw\n");
        assert_eq!(CommandLine::default().line(), b"\n");
        let cmd = CommandLine::new(&[b'a'; 5000]);
        assert_eq!(cmd.line().len(), 4097);
        assert_eq!(cmd.line().last(), Some(&b'\n'));
    }

    #[cfg(not(keruba_network))]
    #[test]
    fn proc_without_networking_has_no_network_directory() {
        let mut fs = Vfs::new(&mut []);
        let root = fs.mkdir(ROOT, b"proc", 0o555, 0).unwrap();
        fs.mount_proc(root).unwrap();
        assert_eq!(fs.lookup(root, b"net", true), Err(ENOENT));
    }

    #[cfg(keruba_network)]
    #[test]
    fn proc_net_entries_are_read_only_files_with_a_stable_parent() {
        let mut fs = Vfs::new(&mut []);
        let root = fs.mkdir(ROOT, b"proc", 0o555, 0).unwrap();
        assert_eq!(fs.lookup(ROOT, b"/proc/net", true), Err(ENOENT));
        fs.mount_proc(root).unwrap();

        let net = fs.lookup(ROOT, b"/proc/net", true).unwrap();
        assert_eq!(fs.info(net), Ok(Some(Info::NetDirectory)));
        assert_eq!(fs.stat(net).unwrap().mode, S_IFDIR | 0o555);
        assert_eq!(fs.lookup(net, b"..", true), Ok(root));

        let files = [
            (b"dev".as_slice(), Info::NetDev),
            (b"route", Info::NetRoute),
            (b"pnp", Info::NetPnp),
        ];
        let read = OpenOptions {
            read: true,
            ..OpenOptions::default()
        };
        let mut nodes = [net; 3];
        let mut cookie = 2;
        for ((name, info), node) in files.iter().zip(&mut nodes) {
            *node = fs.lookup(net, name, true).unwrap();
            assert_eq!(fs.info(*node).unwrap().as_ref(), Some(info));
            assert_eq!(fs.stat(*node).unwrap().mode, S_IFREG | 0o444);
            assert_eq!(fs.stat(*node).unwrap().size, 0);
            assert!(fs.in_proc(*node));

            let entry = fs.next_dirent(net, cookie).unwrap().unwrap();
            assert_eq!((entry.name, entry.node), (*name, *node));
            cookie = entry.next;

            assert_eq!(fs.open(net, name, read), Ok(*node));
            fs.release(*node).unwrap();
            assert_eq!(
                fs.open(
                    net,
                    name,
                    OpenOptions {
                        write: true,
                        ..read
                    }
                ),
                Err(30)
            );
        }
        assert!(fs.next_dirent(net, cookie).unwrap().is_none());

        #[cfg(feature = "disk")]
        {
            fs.umount_proc(root).unwrap();
            for (name, _) in &files {
                assert_eq!(fs.lookup(net, name, true), Err(ENOENT));
            }
            fs.mount_proc(root).unwrap();
            let new_net = fs.lookup(root, b"net", true).unwrap();
            for ((name, _), old) in files.iter().zip(nodes) {
                assert_ne!(fs.lookup(new_net, name, true).unwrap(), old);
            }
        }
    }

    #[test]
    fn thread_directories_have_independent_parents_and_invalidate_on_reuse() {
        let mut fs = Vfs::new(&mut []);
        let root = fs.mkdir(ROOT, b"proc", 0o555, 0).unwrap();
        fs.mount_proc(root).unwrap();
        fs.publish_task(4, 125);
        let links = fs.stat(root).unwrap().nlink;
        fs.publish_thread(0, 1004, 4);
        fs.set_caller(0);
        let alias = fs.lookup(root, b"thread-self", false).unwrap();
        assert_eq!(fs.stat(root).unwrap().nlink, links);
        assert_eq!(fs.stat(alias).unwrap().size, 13);
        assert_eq!(fs.readlink(alias).unwrap(), b"125/task/1004");
        let leader = fs.lookup(root, b"self", true).unwrap();
        let list = fs.lookup(leader, b"task", true).unwrap();
        assert_eq!(fs.info(list), Ok(Some(Info::Tasks)));
        assert_eq!(fs.stat(list).unwrap().nlink, 4);
        assert_eq!(fs.lookup(root, b"thread-self/..", true), Ok(list));
        assert_eq!(fs.lookup(root, b"1004/..", true), Ok(root));
        assert_eq!(fs.lookup(list, b"125/task", true), Err(ENOENT));
        let stat = fs.lookup(leader, b"stat", true).unwrap();
        assert_eq!(fs.info(stat), Ok(Some(Info::Stat(4))));
        let stat = fs.lookup(list, b"125/stat", true).unwrap();
        assert_eq!(fs.info(stat), Ok(Some(Info::ThreadStat(4))));
        let direct = fs.lookup(root, b"1004/stat", true).unwrap();
        assert_eq!(fs.info(direct), Ok(Some(Info::ThreadStat(0))));
        let old = fs
            .open(root, b"thread-self/comm", OpenOptions::default())
            .unwrap();
        assert_eq!(fs.info(old), Ok(Some(Info::Comm(0))));
        let mut buf = [0; 80];
        let n = fs.path_of(old, &mut buf).unwrap();
        assert_eq!(&buf[..n], b"/proc/125/task/1004/comm");
        let mut cookie = 0;
        let mut leaders = 0;
        while let Some(entry) = fs.next_dirent(root, cookie).unwrap() {
            assert_ne!(entry.name, b"1004");
            leaders += usize::from(entry.name == b"125");
            assert!(entry.next > cookie);
            cookie = entry.next;
        }
        assert_eq!(leaders, 1);
        fs.unpublish_task(0);
        assert_eq!(fs.stat(list).unwrap().nlink, 3);
        fs.publish_thread(0, 1005, 4);
        fs.set_caller(0);
        assert_eq!(fs.readlink(alias).unwrap(), b"125/task/1005");
        assert_eq!(fs.info(direct), Err(ENOENT));
        assert_eq!(fs.writable_proc_file(old), Err(ENOENT));
        assert_eq!(fs.path_of(old, &mut buf), Err(ENOENT));
        fs.release(old).unwrap();
        fs.set_caller(4);
        assert_eq!(fs.readlink(alias).unwrap(), b"125/task/125");
        fs.unpublish_task(0);
        fs.unpublish_task(4);
    }

    #[cfg(feature = "disk")]
    #[test]
    fn remount_with_lower_and_higher_worker_slots_preserves_no_stale_aliases() {
        let mut fs = Vfs::new(&mut []);
        let root = fs.mkdir(ROOT, b"proc", 0o555, 0).unwrap();
        let mut old = None;
        let links = fs.stat(root).unwrap().nlink;
        for flags in [0, MS_RDONLY] {
            fs.mount_proc_flags(root, flags).unwrap();
            let mounted_links = fs.stat(root).unwrap().nlink;
            fs.publish_task(2, 99);
            fs.publish_thread(1, 100, 2);
            fs.publish_thread(3, 101, 2);
            fs.set_caller(3);
            let node = fs.lookup(root, b"thread-self/comm", true).unwrap();
            if let Some(prior) = old {
                assert_ne!(node, prior);
                assert_eq!(fs.info(prior), Err(ENOENT));
                assert_eq!(fs.writable_proc_file(node), Err(30));
            } else {
                assert_eq!(fs.writable_proc_file(node), Ok(Some(Writable::Comm(3))));
            }
            assert_eq!(fs.stat(root).unwrap().nlink, mounted_links + 1);
            fs.umount_proc(root).unwrap();
            assert_eq!(fs.stat(root).unwrap().nlink, links);
            old = Some(node);
        }
    }

    #[test]
    fn a_proc_fd_never_aliases_a_replacement_pid() {
        let mut fs = Vfs::new(&mut []);
        let root = fs.mkdir(ROOT, b"proc", 0o555, 0).unwrap();
        fs.mount_proc(root).unwrap();
        fs.publish_task(2, 7);
        fs.set_caller(2);
        let alias = fs.lookup(root, b"self", false).unwrap();
        assert_eq!(fs.readlink(alias), Ok(&b"7"[..]));
        let old = fs.open(root, b"self/stat", OpenOptions::default()).unwrap();
        assert_eq!(fs.info(old), Ok(Some(Info::Stat(2))));
        assert_eq!(fs.lookup(root, b"7/stat", true), Ok(old));
        fs.unpublish_task(2);
        assert_eq!(fs.info(old), Err(ENOENT));
        fs.publish_task(2, 12);
        fs.set_caller(2);
        assert_eq!(fs.readlink(alias), Ok(&b"12"[..]));
        let new = fs.lookup(root, b"self/stat", true).unwrap();
        assert_ne!(old, new);
        assert_eq!(fs.lookup(root, b"7/stat", true), Err(ENOENT));
        assert_eq!(fs.info(old), Err(ENOENT));
        fs.release(old).unwrap();
        assert_eq!(fs.info(new), Ok(Some(Info::Stat(2))));
    }

    #[test]
    fn a_numbered_process_directory_stays_gone_after_task_slot_reuse() {
        let mut fs = Vfs::new(&mut []);
        let root = fs.mkdir(ROOT, b"proc", 0o555, 0).unwrap();
        fs.mount_proc(root).unwrap();
        fs.publish_task(0, 1);
        fs.publish_task(1, 42);
        fs.set_caller(0);
        let parent = fs.open(root, b"42", OpenOptions::default()).unwrap();
        assert_eq!(fs.info(parent), Ok(Some(Info::Process(1))));
        fs.unpublish_task(1);
        assert_eq!(fs.info(parent), Err(ENOENT));
        fs.publish_task(1, 43);
        let next = fs.lookup(root, b"43", true).unwrap();
        assert_ne!(parent, next);
        assert_eq!(fs.info(next), Ok(Some(Info::Process(1))));
        assert_eq!(fs.info(parent), Err(ENOENT));
        assert_eq!(fs.lookup(root, b"42", true), Err(ENOENT));
        fs.release(parent).unwrap();
    }

    #[test]
    fn oom_score_adjustment_is_writable_only_for_live_nodes_on_rw_proc() {
        let mut fs = Vfs::new(&mut []);
        let root = fs.mkdir(ROOT, b"proc", 0o555, 0).unwrap();
        fs.mount_proc(root).unwrap();
        fs.publish_task(2, 7);
        fs.set_caller(2);
        let writable = OpenOptions {
            write: true,
            truncate: true,
            ..OpenOptions::default()
        };
        let old = fs.open(root, b"self/oom_score_adj", writable).unwrap();
        assert_eq!(fs.lookup(root, b"7/oom_score_adj", true), Ok(old));
        assert_eq!(fs.info(old), Ok(Some(Info::OomScoreAdj(2))));
        assert_eq!(fs.stat(old).unwrap().mode, S_IFREG | 0o644);
        assert_eq!(fs.access(old, 2), Ok(()));
        assert_eq!(fs.chmod(old, 0o777), Err(30));
        fs.unpublish_task(2);
        fs.publish_task(2, 8);
        fs.set_caller(2);
        assert_eq!(fs.writable_proc_file(old), Err(ENOENT));
        let new = fs.lookup(root, b"self/oom_score_adj", true).unwrap();
        assert_ne!(old, new);
        assert_eq!(
            fs.writable_proc_file(new),
            Ok(Some(Writable::OomScoreAdj(2)))
        );
        fs.release(old).unwrap();

        let mut fs = Vfs::new(&mut []);
        let root = fs.mkdir(ROOT, b"proc", 0o555, 0).unwrap();
        fs.mount_proc_flags(root, MS_RDONLY).unwrap();
        fs.publish_task(2, 7);
        fs.set_caller(2);
        let node = fs
            .open(root, b"self/oom_score_adj", OpenOptions::default())
            .unwrap();
        assert_eq!(fs.info(node), Ok(Some(Info::OomScoreAdj(2))));
        assert_eq!(fs.access(node, 2), Err(30));
        assert_eq!(fs.open(root, b"self/oom_score_adj", writable), Err(30));
    }

    #[test]
    fn proc_nodes_preserve_read_only_operations_and_ram_slots() {
        let mut fs = Vfs::new(&mut []);
        let root = fs.mkdir(ROOT, b"proc", 0o555, 0).unwrap();
        fs.mount_proc(root).unwrap();
        let baseline_links = fs.stat(root).unwrap().nlink;
        for slot in 0..TASKS {
            fs.publish_task(slot, slot as i32 + 1);
        }
        fs.set_caller(0);
        for (name, kind) in [
            (b"cpuinfo".as_slice(), Info::CpuInfo),
            (b"stat", Info::CpuStat),
            (b"meminfo", Info::MemInfo),
            (b"cmdline", Info::BootCommandLine),
            (b"version", Info::KernelVersion),
            (b"uptime", Info::Uptime),
        ] {
            let record = fs.lookup(root, name, true).unwrap();
            assert_eq!(fs.info(record), Ok(Some(kind)));
            assert_eq!(fs.stat(record).unwrap().mode, S_IFREG | 0o444);
            assert_eq!(fs.write(record, 0, b"x", false), Err(30));
        }
        let auxv = fs.lookup(root, b"self/auxv", true).unwrap();
        assert_eq!(fs.info(auxv), Ok(Some(Info::Auxv(0))));
        assert_eq!(fs.stat(auxv).unwrap().mode, S_IFREG | 0o400);
        assert_eq!(fs.write(auxv, 0, b"x", false), Err(30));
        let node = fs.lookup(root, b"self/status", true).unwrap();
        assert_eq!(fs.write(node, 0, b"x", false), Err(30));
        assert_eq!(fs.truncate(node, 0), Err(30));
        assert_eq!(
            fs.open(
                root,
                b"1/status",
                OpenOptions {
                    write: true,
                    ..OpenOptions::default()
                }
            ),
            Err(30)
        );
        assert_eq!(fs.link(node, ROOT, b"user"), Err(30));
        assert_eq!(fs.chmod(node, 0o777), Err(30));
        assert_eq!(fs.unlink(root, b"self/status", false), Err(30));
        assert_eq!(fs.mkdir(root, b"fake", 0, 0), Err(30));
        assert_eq!(fs.rename(root, b"1", ROOT, b"fake"), Err(30));
        assert_eq!(fs.rename(ROOT, b"proc", ROOT, b"other"), Err(30));
        #[cfg(keruba_dynamic_ram)]
        let ordinary = fs.inodes.ordinary_inodes();
        #[cfg(not(keruba_dynamic_ram))]
        let ordinary = fs.inodes[..PROC_INODE_BASE].iter();
        assert_eq!(ordinary.filter(|i| i.metadata.mode != 0).count(), 2);
        assert_eq!(fs.stat(root).unwrap().nlink, TASKS as u32 + baseline_links);
        for slot in 0..TASKS {
            fs.unpublish_task(slot);
        }
        assert_eq!(fs.stat(root).unwrap().nlink, baseline_links);
    }
    #[cfg(all(feature = "large-root", keruba_dynamic_disk))]
    #[test]
    fn proc_on_tmpfs_subdirectory_has_its_own_root_and_preserves_covered_handles() {
        let mut fs = Vfs::new_disk_heap(|| (64 << 20, 64 << 20));
        let cover_run = fs.mkdir(ROOT, b"run", 0o755, 0).unwrap();
        fs.mount_tmpfs(
            cover_run,
            b"tmpfs",
            0,
            tmpfs::Options::parse(b"nr_inodes=4").unwrap(),
        )
        .unwrap();
        let run = fs.chdir(ROOT, b"run").unwrap();
        assert_eq!(fs.mount_proc(run), Err(EBUSY));
        let covered = fs.mkdir(run, b"proc", 0o700, 0).unwrap();
        let hidden = fs.mkdir(covered, b"underlying", 0o755, 0).unwrap();
        fs.retain(covered).unwrap();
        let tmpfs_id = fs.mount_identity(covered, None);
        let underlying_stat = fs.stat(covered).unwrap();
        let quota = fs.statfs(run).unwrap();
        fs.mount_proc(covered).unwrap();

        let mounted = fs.proc_root().unwrap();
        assert_ne!(mounted, covered);
        assert_eq!(fs.chdir(ROOT, b"/run/proc"), Ok(mounted));
        assert_eq!(fs.chdir(mounted, b".."), Ok(run));
        let stat = fs.stat(mounted).unwrap();
        assert_eq!((stat.ino, stat.mode), (1, S_IFDIR | 0o555));
        let device = fs.mount_identity(mounted, None);
        assert_eq!((device.major, device.minor), (0, 2));
        assert_ne!(device.id, tmpfs_id.id);
        assert_eq!(fs.statfs(mounted).unwrap().magic, 0x9fa0);
        assert_eq!(fs.statfs(run), Ok(quota));
        assert_eq!(fs.stat(covered), Ok(underlying_stat));
        assert_eq!(fs.mount_identity(covered, None), tmpfs_id);
        assert_eq!(fs.lookup(covered, b"underlying", false), Ok(hidden));
        assert_eq!(fs.lookup(mounted, b"underlying", false), Err(ENOENT));
        let created_through_handle = fs.mkdir(covered, b"created", 0o755, 0).unwrap();
        assert_eq!(fs.lookup(mounted, b"created", false), Err(ENOENT));

        fs.publish_task(0, 42);
        fs.set_caller(0);
        let self_dir = fs.chdir(ROOT, b"/run/proc/self").unwrap();
        assert_eq!(fs.chdir(mounted, b"42"), Ok(self_dir));
        let status = fs.lookup(self_dir, b"status", false).unwrap();
        assert_eq!(
            (
                fs.mount_identity(status, None).major,
                fs.mount_identity(status, None).minor
            ),
            (0, 2)
        );
        let mut path = [0; 64];
        let len = fs.getcwd(self_dir, &mut path).unwrap();
        assert_eq!(&path[..len], b"/run/proc/42\0");
        assert_eq!(fs.next_dirent(mounted, 0).unwrap().unwrap().ino, stat.ino);
        let no_xdev = resolve::Resolve::new(1, None).unwrap();
        assert!(matches!(
            fs.lookup_named_resolved(run, b"proc", true, no_xdev),
            Err(18)
        ));

        assert_eq!(fs.umount_tmpfs(run), Err(EBUSY));
        assert_eq!(fs.detach_tmpfs(run), Err(EBUSY));
        assert_eq!(fs.unlink(run, b"proc", true), Err(EBUSY));
        assert_eq!(fs.rename(run, b"proc", run, b"moved"), Err(EBUSY));
        assert_eq!(
            fs.mount_tmpfs(covered, b"other", 0, tmpfs::Options::default()),
            Err(EBUSY)
        );
        fs.retain(mounted).unwrap();
        assert_eq!(fs.umount_proc(mounted), Err(EBUSY));
        fs.release(mounted).unwrap();
        fs.umount_proc(mounted).unwrap();

        assert_eq!(fs.stat(mounted), Err(ENOENT));
        assert_eq!(fs.stat(status), Err(ENOENT));
        assert_eq!(fs.chdir(ROOT, b"/run/proc"), Ok(covered));
        assert_eq!(fs.lookup(run, b"proc/underlying", false), Ok(hidden));
        assert_eq!(
            fs.lookup(run, b"proc/created", false),
            Ok(created_through_handle)
        );
        fs.mount_proc(covered).unwrap();
        let replacement = fs.proc_root().unwrap();
        assert_ne!(replacement, mounted);
        assert_eq!(fs.stat(replacement).unwrap().ino, 1);
        fs.umount_proc(replacement).unwrap();
        fs.release(covered).unwrap();
        fs.umount_tmpfs(run).unwrap();
    }
}
