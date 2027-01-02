//! Pseudo-filesystems, ext4 and volatile tmpfs.
#[cfg(all(feature = "large-root", keruba_dynamic_disk))]
extern crate alloc;
#[cfg(all(feature = "large-root", keruba_dynamic_disk))]
use alloc::vec::Vec;

use crate::{Kernel, State, Task};
use keruba_linux::{
    fd::Target,
    vfs::{self, DirectoryEntry, Node, ROOT, Result, S_IFCHR, info::Info},
};

#[cfg(feature = "large-root")]
mod api;
#[cfg(feature = "large-root")]
mod propagation;

#[derive(Default)]
pub(crate) struct Mounts {
    pts: Option<Node>,
    pub pts_flags: usize,
    #[cfg(feature = "disk")]
    pub(crate) epoch: u64,
    pub cmdline: vfs::info::CommandLine,
    #[cfg(feature = "large-root")]
    pub boot_id: Option<[u8; 16]>,
    // Root, data disk, proc, devpts and each visible tmpfs-family mount.
    #[cfg(all(feature = "large-root", not(keruba_dynamic_disk)))]
    shared: [u64; vfs::tmpfs::SLOTS + 4],
    #[cfg(all(feature = "large-root", keruba_dynamic_disk))]
    shared: Vec<u64>,
}
#[cfg(not(test))]
impl Mounts {
    pub fn new(cmdline: vfs::info::CommandLine) -> Self {
        Self {
            pts: None,
            cmdline,
            pts_flags: 0,
            #[cfg(feature = "disk")]
            epoch: 0,
            #[cfg(feature = "large-root")]
            boot_id: None,
            #[cfg(all(feature = "large-root", not(keruba_dynamic_disk)))]
            shared: [0; vfs::tmpfs::SLOTS + 4],
            #[cfg(all(feature = "large-root", keruba_dynamic_disk))]
            shared: Vec::new(),
        }
    }
}
impl Mounts {
    pub(crate) fn pts(&self) -> Option<Node> {
        self.pts
    }
    #[cfg(feature = "disk")]
    pub(crate) fn changed(&mut self) {
        self.epoch = self.epoch.wrapping_add(1);
    }
}
pub(crate) struct ProcLink {
    pub target: Target,
    pub entry: Option<DirectoryEntry>,
}

const BUSY: i32 = 16;
const UNSUPPORTED: i32 = 95;
const MS_RDONLY: usize = 1;
const MS_REMOUNT: usize = 32;
const MS_SILENT: usize = 1 << 15;
#[cfg(feature = "disk")]
const MS_RELATIME: usize = 1 << 21;

impl Kernel<'_> {
    pub(crate) fn mount(&mut self, a: [usize; 6]) -> Result<usize> {
        let flags = if a[3] & 0xffff0000 == 0xc0ed0000 {
            a[3] & 0xffff
        } else {
            a[3]
        };
        if flags & MS_REMOUNT != 0 {
            #[cfg(feature = "disk")]
            return self.remount(a, flags);
            #[cfg(not(feature = "disk"))]
            return Err(UNSUPPORTED);
        }
        let mut name = [0; 4096];
        let mut kind = [0; 32];
        let n = self.cstr(a[1], &mut name)?;
        // Mount tools may pin a directory with O_PATH and name that
        // descriptor through /proc/self/fd rather than look it up twice.
        let cwd = self.process().cwd;
        let root = match self.proc_link(cwd, &name[..n])? {
            Some(ProcLink {
                target: Target::File(node),
                ..
            }) => self.fs.chdir(node, b".")?,
            Some(_) => return Err(20),
            None => self.fs.chdir(cwd, &name[..n])?,
        };
        #[cfg(feature = "large-root")]
        if self.fs.on_detached_tmpfs(root) {
            return Err(BUSY);
        }
        // A propagation change has no filesystem type or source.
        #[cfg(feature = "large-root")]
        if flags & propagation::TYPES != 0 {
            return self.mounts.propagation(&self.fs, root, flags);
        }
        let k = self.cstr(a[2], &mut kind)?;
        #[cfg(feature = "large-root")]
        let shared = self
            .mounts
            .is_shared(self.fs.mount_identity(root, self.mounts.pts).id);
        const PROC_FLAGS: usize = vfs::MS_NOSUID | vfs::MS_NODEV | vfs::MS_NOEXEC;
        let allowed = MS_SILENT
            | match &kind[..k] {
                #[cfg(feature = "disk")]
                b"ext4" => MS_RDONLY,
                #[cfg(feature = "disk")]
                b"tmpfs" => vfs::tmpfs::FLAGS,
                b"proc" => MS_RDONLY | PROC_FLAGS,
                #[cfg(any(feature = "large-root", feature = "xavier-root"))]
                b"sysfs" => MS_RDONLY | PROC_FLAGS | MS_RELATIME,
                #[cfg(feature = "large-root")]
                b"cgroup2" => PROC_FLAGS | MS_RELATIME,
                #[cfg(feature = "large-root")]
                b"devpts" => PROC_FLAGS | MS_RELATIME,
                _ => 0,
            };
        if flags & !allowed != 0 {
            return Err(UNSUPPORTED);
        }
        let mut data = [0; 256];
        let len = if a[4] != 0 {
            self.cstr(a[4], &mut data)?
        } else {
            0
        };
        let options = &data[..len];
        let can_cover_contents = matches!(&kind[..k], b"tmpfs" | b"sysfs");
        #[cfg(all(feature = "large-root", keruba_dynamic_disk))]
        let can_cover_contents =
            can_cover_contents || (&kind[..k] == b"proc" && self.fs.proc_tmpfs_subdirectory(root));
        if !can_cover_contents && self.fs.next_dirent(root, 2)?.is_some() {
            return Err(BUSY);
        }
        #[cfg(all(feature = "large-root", keruba_dynamic_disk))]
        if shared {
            self.mounts.reserve_shared(1)?;
        }
        match &kind[..k] {
            #[cfg(feature = "disk")]
            b"ext4" => {
                if root == ROOT {
                    return Err(BUSY);
                }
                if !options.is_empty() {
                    return Err(UNSUPPORTED);
                }
                let mut source = [0; 4096];
                let len = self.cstr(a[0], &mut source)?;
                let dev = self.fs.lookup(self.process().cwd, &source[..len], true)?;
                let stat = self.fs.stat(dev)?;
                if stat.mode & vfs::S_IFMT != vfs::S_IFBLK {
                    return Err(15);
                }
                if (stat.major, stat.minor) != (vfs::disk::VDA_MAJOR, 0) {
                    return Err(19);
                }
                self.disk
                    .mount(&mut self.fs, root, flags & MS_RDONLY != 0)?;
            }
            #[cfg(feature = "disk")]
            b"tmpfs" => {
                if self
                    .mounts
                    .pts
                    .is_some_and(|pts| self.fs.directory_within(pts, root))
                {
                    return Err(BUSY);
                }
                let mut source = [0; 256];
                let len = if a[0] == 0 {
                    0
                } else {
                    self.cstr(a[0], &mut source)?
                };
                self.fs.mount_tmpfs(
                    root,
                    &source[..len],
                    flags & vfs::tmpfs::FLAGS,
                    vfs::tmpfs::Options::parse(options)?,
                )?;
            }
            #[cfg(feature = "large-root")]
            b"cgroup2" => {
                // This system has only the initial cgroup namespace. The
                // nsdelegate option places no further limits on its root.
                if !matches!(options, b"" | b"nsdelegate") {
                    return Err(UNSUPPORTED);
                }
                self.fs.mount_cgroup2(root, flags & PROC_FLAGS)?;
            }
            #[cfg(any(feature = "large-root", feature = "xavier-root"))]
            b"sysfs" => {
                if !options.is_empty() {
                    return Err(UNSUPPORTED);
                }
                #[cfg(any(feature = "xavier-kms", keruba_gv11b_gr))]
                {
                    #[cfg(feature = "xavier-kms")]
                    let card = self.files.drm.as_ref().map(|d| d.node());
                    #[cfg(not(feature = "xavier-kms"))]
                    let card = None;
                    #[cfg(keruba_gv11b_gr)]
                    let render = self.files.render.as_ref().map(|r| r.node());
                    #[cfg(not(keruba_gv11b_gr))]
                    let render = None;
                    self.fs.mount_sysfs_with_drm(
                        root,
                        flags & PROC_FLAGS,
                        self.cpus,
                        card,
                        render,
                    )?;
                }
                #[cfg(not(any(feature = "xavier-kms", keruba_gv11b_gr)))]
                self.fs.mount_sysfs(root, flags & PROC_FLAGS, self.cpus)?;
            }
            b"proc" => {
                if !options.is_empty() {
                    return Err(UNSUPPORTED);
                }
                self.fs
                    .mount_proc_flags(root, flags & (MS_RDONLY | PROC_FLAGS))?;
                for (slot, task) in self.tasks.iter().enumerate() {
                    if task.state != State::Free && task.leader() {
                        self.fs.publish_task(slot, task.tid);
                    }
                }
                // Leaders own the task directories. A worker may sit
                // in a lower slot, so publish it only on a second pass.
                for (slot, task) in self.tasks.iter().enumerate() {
                    if task.active() && !task.leader() {
                        self.fs.publish_thread(slot, task.tid, task.group.slot);
                    }
                }
                self.fs.set_caller(self.current);
            }
            b"devpts" => {
                if self.mounts.pts.is_some() {
                    return Err(BUSY);
                }
                if root != self.fs.chdir(ROOT, b"/dev/pts")? {
                    return Err(UNSUPPORTED);
                }
                #[cfg(feature = "disk")]
                if self
                    .fs
                    .tmpfs_for(root)
                    .is_some_and(|m| m.kind != vfs::tmpfs::Kind::Devtmpfs)
                {
                    return Err(UNSUPPORTED);
                }
                let mut mode = 0o620;
                let mut public = false;
                for option in options.split(|b| *b == b',') {
                    match option {
                        b"" | b"gid=5" => {}
                        b"mode=0620" | b"mode=620" => mode = 0o620,
                        b"mode=0600" | b"mode=600" => mode = 0o600,
                        b"ptmxmode=0666" | b"ptmxmode=666" => public = true,
                        _ => return Err(UNSUPPORTED),
                    }
                }
                let entry = vfs::NewcEntry {
                    path: b"dev/pts/ptmx",
                    data: &[],
                    mode: S_IFCHR | if public { 0o666 } else { 0 },
                    uid: 0,
                    gid: 0,
                    major: 5,
                    minor: 2,
                };
                #[cfg(feature = "large-root")]
                self.fs.insert_pty(entry)?;
                #[cfg(not(feature = "large-root"))]
                self.fs.insert_newc(entry)?;
                self.files.ptys.set_slave_mode(mode);
                self.mounts.pts = Some(root);
                self.mounts.pts_flags = flags & PROC_FLAGS;
            }
            _ => return Err(19),
        }
        #[cfg(feature = "large-root")]
        if shared {
            let mounted = self.fs.tmpfs_covering(root).map_or(root, |m| m.root);
            #[cfg(keruba_dynamic_disk)]
            let mounted = self.fs.proc_covering(root).unwrap_or(mounted);
            let id = self.fs.mount_identity(mounted, self.mounts.pts).id;
            self.mounts.set_shared(id, true);
        }
        #[cfg(feature = "disk")]
        self.mounts.changed();
        Ok(0)
    }

    #[cfg(feature = "disk")]
    fn remount(&mut self, a: [usize; 6], flags: usize) -> Result<usize> {
        const SUPPORTED: usize = MS_REMOUNT | MS_RDONLY | MS_SILENT | MS_RELATIME;
        if flags & !SUPPORTED != 0 {
            return Err(UNSUPPORTED);
        }
        let mut path = [0; 4096];
        // Linux copies optional source and type strings, then reconfigures
        // the filesystem already mounted at the target regardless of them.
        for pointer in [a[0], a[2]].into_iter().filter(|&p| p != 0) {
            self.cstr(pointer, &mut path)?;
        }
        if a[4] != 0 && self.cstr(a[4], &mut path)? != 0 {
            return Err(UNSUPPORTED);
        }
        let len = self.cstr(a[1], &mut path)?;
        let root = self.fs.lookup(self.process().cwd, &path[..len], true)?;
        let readonly = flags & MS_RDONLY != 0;
        let writers = readonly && self.files.has_ext4_writers(&self.fs);
        self.disk.remount(&mut self.fs, root, readonly, writers)?;
        self.mounts.changed();
        Ok(0)
    }

    #[cfg(feature = "disk")]
    pub(crate) fn umount(&mut self, a: [usize; 6]) -> Result<usize> {
        const UMOUNT_NOFOLLOW: usize = 8;
        const MNT_DETACH: usize = 2;
        let allowed = UMOUNT_NOFOLLOW
            | if cfg!(feature = "large-root") {
                MNT_DETACH
            } else {
                0
            };
        if a[1] & !allowed != 0 {
            return Err(22);
        }
        let mut name = [0; 4096];
        let n = self.cstr(a[0], &mut name)?;
        let root = self
            .fs
            .lookup(self.process().cwd, &name[..n], a[1] & UMOUNT_NOFOLLOW == 0)?;
        #[cfg(feature = "large-root")]
        if a[1] & MNT_DETACH != 0 {
            if self
                .mounts
                .pts
                .is_some_and(|pts| self.fs.directory_within(pts, root))
            {
                return Err(BUSY);
            }
            self.mounts.detach_tmpfs(&mut self.fs, root)?;
            return Ok(0);
        }
        #[cfg(feature = "large-root")]
        let id = self.fs.mount_identity(root, self.mounts.pts).id;
        if self.fs.tmpfs_for(root).is_some_and(|m| m.root == root) {
            if self
                .mounts
                .pts
                .is_some_and(|pts| self.fs.directory_within(pts, root))
            {
                return Err(BUSY);
            }
            #[cfg(feature = "large-root")]
            if self.fs.cgroup_root() == Some(root)
                && self.tasks.iter().any(|t| {
                    matches!(t.state, State::Live | State::Stopped | State::Vfork)
                        && self.processes[t.group].cgroup.is_some()
                })
            {
                return Err(BUSY);
            }
            self.fs.umount_tmpfs(root)?;
        } else if self.fs.proc_root() == Some(root) {
            for task in &self.tasks {
                let Some(fds) = self.tables.get(task.fd_table) else {
                    continue;
                };
                if self.fs.in_proc(self.processes[task.group].cwd) || (0..keruba_linux::fd::MAX_FDS).any(|fd| {
                    matches!(self.files.target(fds,fd as i32),Ok(Target::File(node)) if self.fs.in_proc(node))
                }) {return Err(BUSY)}
            }
            self.fs.umount_proc(root)?;
        } else if self.mounts.pts == Some(root) {
            return Err(UNSUPPORTED);
        } else {
            if self.mounts.pts.is_some_and(|n| self.fs.on_ext4(n)) {
                return Err(BUSY);
            }
            self.disk.umount(&mut self.fs, root)?;
        }
        #[cfg(feature = "large-root")]
        self.mounts.set_shared(id, false);
        self.mounts.changed();
        Ok(0)
    }

    pub(crate) fn mount_root(&self, node: Node) -> bool {
        #[cfg(feature = "disk")]
        if self.fs.ext4_root() == Some(node) {
            return true;
        }
        #[cfg(feature = "disk")]
        if self.fs.tmpfs_for(node).is_some_and(|m| m.root == node) {
            return true;
        }
        self.mounts.pts == Some(node) || self.fs.proc_root() == Some(node)
    }
    /// Look up the task named by this group's proc directory.
    /// A departed leader has dropped its table even if siblings remain.
    pub(crate) fn proc_fd_owner(&self, info: Option<Info>) -> Option<&Task> {
        let Some(Info::Descriptors(slot)) = info else {
            return None;
        };
        let task = &self.tasks[slot];
        (task.group == self.task().group && task.active()).then_some(task)
    }

    /// Only the final path component can be a magic link in this subset.
    pub(crate) fn proc_link(&self, base: Node, path: &[u8]) -> Result<Option<ProcLink>> {
        if self.fs.proc_root().is_none() {
            return Ok(None);
        }
        let (parent, name) = match path.iter().rposition(|b| *b == b'/') {
            Some(k) => {
                let Ok(dir) = self.fs.chdir(base, &path[..=k]) else {
                    return Ok(None);
                };
                (dir, &path[k + 1..])
            }
            None => (base, path),
        };
        let info = self.fs.info(parent)?;
        if let Some(Info::Process(slot)) = info {
            let (node, entry) = match name {
                b"exe" => {
                    // info() checked the directory's generation. All tasks in
                    // this profile share the trusted root identity. Exit drops
                    // the entry even while the zombie still has a directory.
                    let entry = self.processes[self.tasks[slot].group].exe.ok_or(2)?;
                    (entry.node(), Some(entry))
                }
                b"cwd" if self.tasks[slot].group == self.task().group => (self.process().cwd, None),
                b"root" if self.tasks[slot].group == self.task().group => (ROOT, None),
                _ => return Ok(None),
            };
            return Ok(Some(ProcLink {
                target: Target::File(node),
                entry,
            }));
        }
        let Some(owner) = self.proc_fd_owner(info) else {
            return Ok(None);
        };
        if name.is_empty()
            || (name.len() > 1 && name[0] == b'0')
            || !name.iter().all(u8::is_ascii_digit)
        {
            return Ok(None);
        }
        let fd = name
            .iter()
            .try_fold(0i32, |num, b| {
                num.checked_mul(10)?.checked_add(i32::from(b - b'0'))
            })
            .ok_or(2)?;
        let table = &self.tables[owner.fd_table];
        let target = self.files.target(table, fd).map_err(|_| 2)?;
        let entry = self.files.opened_link(table, fd).map_err(|_| 2)?;
        Ok(Some(ProcLink { target, entry }))
    }
    pub(crate) fn proc_name(&self, link: &ProcLink, out: &mut [u8]) -> Result<usize> {
        if let Some(entry) = &link.entry {
            return self.fs.path_of_entry(entry, out);
        }
        let (label, number) = match link.target {
            Target::File(n) | Target::Pty { node: n, .. } => return self.fs.path_of(n, out),
            Target::Console => {
                let path = b"/dev/console";
                out.get_mut(..path.len()).ok_or(36)?.copy_from_slice(path);
                return Ok(path.len());
            }
            Target::Event(event) => {
                let name = event.proc_name();
                out.get_mut(..name.len()).ok_or(36)?.copy_from_slice(name);
                return Ok(name.len());
            }
            Target::PipeRead(id) | Target::PipeWrite(id) => (b"pipe:[".as_slice(), id + 1),
            Target::Socket(id) => (b"socket:[".as_slice(), id + 1),
        };
        let mut digits = [0; 20];
        let mut at = digits.len();
        let mut value = number;
        loop {
            at -= 1;
            digits[at] = b'0' + (value % 10) as u8;
            value /= 10;
            if value == 0 {
                break;
            }
        }
        let end = label.len() + digits.len() - at;
        if end >= out.len() {
            return Err(36);
        }
        out[..label.len()].copy_from_slice(label);
        out[label.len()..end].copy_from_slice(&digits[at..]);
        out[end] = b']';
        Ok(end + 1)
    }
}
