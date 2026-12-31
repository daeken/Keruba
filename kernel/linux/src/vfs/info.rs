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

pub const TASKS: usize = if cfg!(feature = "server-root") {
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
pub(super) const SLOTS: usize = MEMINFO + 1;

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
    Process(usize),
    Descriptors(usize),
    Stat(usize),
    Status(usize),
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

/// Namespace-local identity shared by stat, statx and proc mountinfo.
#[cfg(feature = "disk")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MountIdentity {
    pub id: u64,
    pub root: bool,
    pub major: u32,
    pub minor: u32,
}
#[cfg(feature = "disk")]
impl Vfs<'_> {
    pub fn in_devpts(&self, node: Node, pts: Option<Node>) -> bool {
        // devpts is flat. The slave nodes and ptmx are character devices,
        // so a directory-only ancestor walk would miss them.
        pts.is_some_and(|p| node == p || self.inode(node).is_ok_and(|i| i.parent == p))
    }

    pub fn mount_identity(&self, node: Node, pts: Option<Node>) -> MountIdentity {
        let (id, root, major, minor) = if self.in_proc(node) {
            (3, self.proc_root() == Some(node), 0, 2)
        } else if self.in_devpts(node, pts) {
            (5, pts == Some(node), 0, 3)
        } else if let Some(m) = self.tmpfs_for(node) {
            (16 + u64::from(m.id()), m.root == node, 0, m.id())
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
        usize::from(self.index) >= MAX_INODES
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
        let Some(i) = self.inode_index(node)?.checked_sub(MAX_INODES) else {
            return Ok(None);
        };
        if let Some(entry) = control::at(i) {
            return Ok(Some(Info::Control(entry)));
        }
        match i {
            SELF => Ok(None),
            UPTIME => Ok(Some(Info::Uptime)),
            CPUINFO => Ok(Some(Info::CpuInfo)),
            MEMINFO => Ok(Some(Info::MemInfo)),
            CPUSTAT => Ok(Some(Info::CpuStat)),
            CMDLINE => Ok(Some(Info::BootCommandLine)),
            VERSION => Ok(Some(Info::KernelVersion)),
            #[cfg(feature = "disk")]
            MOUNTS => Ok(Some(Info::Mounts)),
            #[cfg(feature = "disk")]
            FILESYSTEMS => Ok(Some(Info::Filesystems)),
            _ => {
                let task = (i - START) / WIDTH;
                Ok(Some(match (i - START) % WIDTH {
                    0 => Info::Process(task),
                    1 => Info::Descriptors(task),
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
                    _ => unreachable!(),
                }))
            }
        }
    }

    pub fn writable_proc_oom_task(&self, node: Node) -> Result<Option<usize>> {
        if node.special()
            && let Some(Info::OomScoreAdj(task)) = self.info(node)?
        {
            if self.proc_readonly() {
                return Err(30);
            }
            return Ok(Some(task));
        }
        Ok(None)
    }

    pub fn proc_root(&self) -> Option<Node> {
        self.proc_root
    }

    pub fn proc_readonly(&self) -> bool {
        self.proc_flags & MS_RDONLY != 0
    }

    pub fn mount_proc(&mut self, root: Node) -> Result<()> {
        self.mount_proc_flags(root, 0)
    }

    pub fn mount_proc_flags(&mut self, root: Node, flags: usize) -> Result<()> {
        if flags & !(MS_RDONLY | MS_NOSUID | MS_NODEV | MS_NOEXEC) != 0 {
            return Err(95);
        }
        #[cfg(feature = "disk")]
        if self.on_tmpfs(root) {
            return Err(EBUSY);
        }
        self.dir(root)?;
        if self.proc_root.is_some() || self.has_children(root) || root.special() {
            return Err(EBUSY);
        }
        self.proc_root = Some(root);
        self.proc_flags = flags;
        self.publish(SELF, 1, root, b"self", S_IFLNK | 0o777);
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
        Ok(())
    }

    #[cfg(feature = "disk")]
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
        for task in 0..TASKS {
            if self.entries[MAX_DIRENTS + START + task * WIDTH].is_some() {
                self.unpublish_task(task);
            }
        }
        self.entries[MAX_DIRENTS..].fill(None);
        for node in &mut self.inodes[MAX_INODES..] {
            *node = Inode {
                generation: node.generation,
                ..Inode::EMPTY
            };
        }
        self.proc_alias = Name::EMPTY;
        self.proc_root = None;
        self.proc_flags = 0;
        Ok(())
    }

    /// The dispatcher selects the caller before resolving any of its paths.
    pub fn set_caller(&mut self, task: usize) {
        if self.proc_root.is_some() {
            let i = MAX_DIRENTS + START + task * WIDTH;
            self.proc_alias = self.entries[i].as_ref().expect("published caller").name;
            self.inodes[MAX_INODES + SELF].metadata.size = self.proc_alias.len.into();
        }
    }

    pub fn publish_task(&mut self, task: usize, pid: i32) {
        let Some(root) = self.proc_root else { return };
        assert!(task < TASKS && pid > 0);
        let mut digits = [0; 10];
        let mut at = digits.len();
        let mut value = pid;
        while value > 0 {
            at -= 1;
            digits[at] = b'0' + (value % 10) as u8;
            value /= 10;
        }
        let start = START + task * WIDTH;
        let parent = self.publish(start, pid as u32, root, &digits[at..], S_IFDIR | 0o555);
        for (i, name) in FIELDS.iter().enumerate() {
            let mode = if i == 0 {
                S_IFDIR | 0o500
            } else if *name == b"auxv" {
                S_IFREG | 0o400
            } else if *name == b"oom_score_adj" {
                S_IFREG | 0o644
            } else {
                S_IFREG | 0o444
            };
            self.publish(start + 1 + i, pid as u32, parent, name, mode);
        }
    }

    pub fn unpublish_task(&mut self, task: usize) {
        if self.proc_root.is_none() {
            return;
        }
        let start = START + task * WIDTH;
        for slot in (start..start + WIDTH).rev() {
            let entry = self.entries[MAX_DIRENTS + slot]
                .take()
                .expect("published task");
            let i = MAX_INODES + slot;
            let inode = self.inodes[i];
            if inode.kind() == S_IFDIR {
                self.touch_dir(entry.parent, -1);
            }
            self.inodes[i] = Inode {
                generation: inode.generation,
                ..Inode::EMPTY
            };
        }
    }

    fn publish(
        &mut self,
        slot: usize,
        generation: u32,
        parent: Node,
        name: &[u8],
        mode: u32,
    ) -> Node {
        let i = MAX_INODES + slot;
        assert!(self.entries[MAX_DIRENTS + slot].is_none());
        // A remount can publish the same live pid into a retired slot.
        #[cfg(feature = "disk")]
        let generation = generation.max(
            self.inodes[i]
                .generation
                .checked_add(1)
                .expect("proc generation"),
        );
        assert!(generation > self.inodes[i].generation);
        let node = Node::new(i as u16, generation);
        let dir = mode & S_IFMT == S_IFDIR;
        let metadata = Stat {
            ino: (1 << 62) | (u64::from(generation) << 16) | i as u64,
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
        self.entries[MAX_DIRENTS + slot] = Some(DirectoryEntry {
            serial: 0, // synthetic proc nodes cannot be executed or renamed
            parent,
            node,
            name: Name::new(name).expect("short internal name"),
        });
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
        assert_eq!(fs.writable_proc_oom_task(old), Err(ENOENT));
        let new = fs.lookup(root, b"self/oom_score_adj", true).unwrap();
        assert_ne!(old, new);
        assert_eq!(fs.writable_proc_oom_task(new), Ok(Some(2)));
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
        assert_eq!(
            fs.inodes[..MAX_INODES]
                .iter()
                .filter(|i| i.metadata.mode != 0)
                .count(),
            2
        );
        assert_eq!(fs.stat(root).unwrap().nlink, TASKS as u32 + baseline_links);
        for slot in 0..TASKS {
            fs.unpublish_task(slot);
        }
        assert_eq!(fs.stat(root).unwrap().nlink, baseline_links);
    }
}
