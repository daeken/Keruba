//! AArch64 Linux filesystem syscall entry points.

use crate::Kernel;
use keruba_linux::{
    fd,
    vfs::{self, resolve::Resolve},
};

mod openat2;
#[cfg(all(test, not(any(feature = "disk", keruba_network))))]
mod proc_fd_tests;
#[cfg(feature = "disk")]
mod xattr;

const EPERM: i32 = 1;
const ENOENT: i32 = 2;
const ENXIO: i32 = 6;
const EBADF: i32 = 9;
const EACCES: i32 = 13;
const EFAULT: i32 = 14;
const EEXIST: i32 = 17;
const ENOTDIR: i32 = 20;
const EISDIR: i32 = 21;
const EINVAL: i32 = 22;
const ESPIPE: i32 = 29;
const ERANGE: i32 = 34;
const ENAMETOOLONG: i32 = 36;
const ENOSYS: i32 = 38;
const EOPNOTSUPP: i32 = 95;

const AT_FDCWD: i32 = -100;
const AT_SYMLINK_NOFOLLOW: u32 = 0x100;
const AT_REMOVEDIR: u32 = 0x200;
const AT_EACCESS: u32 = 0x200;
const AT_SYMLINK_FOLLOW: u32 = 0x400;
const AT_NO_AUTOMOUNT: u32 = 0x800;
const AT_EMPTY_PATH: u32 = 0x1000;
const AT_STATX_SYNC_TYPE: u32 = 0x6000;
const STAT_FLAGS: u32 = AT_SYMLINK_NOFOLLOW | AT_NO_AUTOMOUNT | AT_EMPTY_PATH | AT_STATX_SYNC_TYPE;

const O_CREAT: u32 = 0o100;
const O_EXCL: u32 = 0o200;
const O_NOCTTY: u32 = 0o400;
const O_TRUNC: u32 = 0o1000;
pub(crate) const O_DSYNC: u32 = 0o10000;
const O_DIRECTORY: u32 = 0o40000;
const O_NOFOLLOW: u32 = 0o100000;
const O_DIRECT: u32 = fd::O_DIRECT;
const O_LARGEFILE: u32 = 0o400000;
const O_NOATIME: u32 = fd::O_NOATIME;
const O_SYNC_BIT: u32 = 0o4000000;
pub(crate) const O_PATH: u32 = 0o10000000;
const O_TMPFILE_BIT: u32 = 0o20000000;
const OPEN_ONLY: u32 = O_CREAT | O_EXCL | O_NOCTTY | O_TRUNC;

const PATH_MAX: usize = 4096;
const D_NAME: usize = 19;
const DIRENT_MAX: usize = 280;
const STATX_BASIC_STATS: u32 = 0x7ff;
const STATX_MNT_ID: u32 = 0x1000;
const STATX_ATTR_MOUNT_ROOT: u64 = 0x2000;
const STATX_RESERVED: u32 = 0x8000_0000;
const UTIME_NOW: i64 = 0x3fff_ffff;
const UTIME_OMIT: i64 = 0x3fff_fffe;
const RENAME_NOREPLACE: u32 = 1;
const RENAME_EXCHANGE: u32 = 2;

impl Kernel<'_> {
    pub(crate) fn fs_call(&mut self, num: usize, a: [usize; 6]) -> Result<usize, i32> {
        match num {
            17 => self.fs_getcwd(a[0], a[1]),
            34 => self.fs_mkdirat(a[0] as i32, a[1], a[2] as u32),
            35 => self.fs_unlinkat(a[0] as i32, a[1], a[2] as u32),
            36 => self.fs_symlinkat(a[0], a[1] as i32, a[2]),
            37 => self.fs_linkat(a[0] as i32, a[1], a[2] as i32, a[3], a[4] as u32),
            38 => self.fs_renameat(a[0] as i32, a[1], a[2] as i32, a[3], 0),
            45 => self.fs_truncate(a[0], a[1] as i64),
            46 => self.fs_ftruncate(a[0] as i32, a[1] as i64),
            #[cfg(feature = "disk")]
            47 => {
                let fd = a[0] as i32;
                let flags = self.fs_data_fd(fd)?;
                if !matches!(flags & fd::O_ACCMODE, 1 | 2) {
                    return Err(EBADF);
                }
                let node = self.fs_fd_node(fd, ESPIPE)?;
                self.fs.set_now(self.now());
                if self.fs.on_tmpfs(node) {
                    #[cfg(keruba_file_alias)]
                    let previous = self.fs.stat(node)?.size as usize;
                    self.fs
                        .fallocate_tmpfs(node, a[1] as u32, a[2] as i64, a[3] as i64)?;
                    #[cfg(keruba_file_alias)]
                    self.memory
                        .update_shared(&self.fs, node, previous..usize::MAX);
                    return Ok(0);
                }
                #[cfg(keruba_file_alias)]
                let previous = self.fs.stat(node)?.size as usize;
                self.fs.fallocate_ext4(
                    node,
                    a[1] as u32,
                    a[2] as i64,
                    a[3] as i64,
                    self.disk.media,
                    self.disk.staging,
                )?;
                #[cfg(keruba_file_alias)]
                self.memory.update_shared(
                    &self.fs,
                    node,
                    previous..self.fs.stat(node)?.size as usize,
                );
                Ok(0)
            }
            48 => self.fs_accessat(a[0] as i32, a[1], a[2] as u32, 0),
            49 => {
                let mut path = [0; PATH_MAX];
                let len = self.cstr(a[0], &mut path)?;
                self.fs_cwd(self.fs.chdir(self.process().cwd, &path[..len])?)
            }
            50 => self.fs_cwd(self.fs_fd_node(a[0] as i32, ENOTDIR)?),
            52 => {
                let fd = a[0] as i32;
                self.fs_data_fd(fd)?;
                self.fs_chmod(self.fs_fd_node(fd, EOPNOTSUPP)?, a[1] as u32)
            }
            53 => self.fs_chmodat(a[0] as i32, a[1], a[2] as u32, 0),
            54 => self.fs_chownat(a[0] as i32, a[1], a[2] as u32, a[3] as u32, a[4] as u32),
            55 => {
                let fd = a[0] as i32;
                self.fs_data_fd(fd)?;
                self.fs_chown(self.fs_fd_node(fd, EOPNOTSUPP)?, a[1] as u32, a[2] as u32)
            }
            56 => self.fs_openat(a[0] as i32, a[1], a[2] as u32, a[3] as u32),
            61 => self.fs_getdents(a[0] as i32, a[1], a[2] as u32 as usize, DirentLayout::Wide),
            62 => self.fs_lseek(a[0] as i32, a[1] as i64, a[2] as i32),
            78 => self.fs_readlinkat(a[0] as i32, a[1], a[2], a[3] as i32),
            79 => {
                let stat = self.fs_statat(a[0] as i32, a[1], a[3] as u32)?;
                self.copyout(a[2], &stat_bytes(stat))?;
                Ok(0)
            }
            80 => {
                let stat = self.fs_fd_stat(a[0] as i32)?;
                self.copyout(a[1], &stat_bytes(stat))?;
                Ok(0)
            }
            81..=83 | 267 => {
                // sync and syncfs apply to a whole backing store. For
                // syncfs the descriptor still has to name a live object.
                let fd = a[0] as i32;
                if num != 81 {
                    self.fs_data_fd(fd)?;
                }
                let node = if matches!(num, 82 | 83) {
                    Some(self.fs_fd_node(fd, EINVAL)?)
                } else {
                    None
                };
                self.fs.sync(node)?;
                #[cfg(feature = "disk")]
                if num == 81
                    || (num == 267
                        && self
                            .fs_fd_node(fd, EINVAL)
                            .is_ok_and(|n| self.fs.on_ext4(n)))
                    || node.is_some_and(|n| self.fs.on_ext4(n))
                {
                    #[cfg(keruba_file_alias)]
                    self.memory
                        .sync_disk_pages(&mut self.fs, &mut self.disk, node)?;
                    self.disk.sync(&mut self.fs)?;
                }
                Ok(0)
            }
            88 => self.fs_utimensat(a[0] as i32, a[1], a[2], a[3] as u32),
            166 => {
                let umask = &mut self.process_mut().umask;
                let old = *umask;
                *umask = a[0] as u32 & 0o777;
                Ok(old as usize)
            }
            276 => self.fs_renameat(a[0] as i32, a[1], a[2] as i32, a[3], a[4] as u32),
            291 => {
                if a[3] as u32 & STATX_RESERVED != 0 {
                    return Err(EINVAL);
                }
                let stat = self.fs_statat(a[0] as i32, a[1], a[2] as u32)?;
                self.copyout(a[4], &statx_bytes(stat))?;
                Ok(0)
            }
            437 => self.fs_openat2(a[0] as i32, a[1], a[2], a[3]),
            439 => self.fs_accessat(a[0] as i32, a[1], a[2] as u32, a[3] as u32),
            452 => self.fs_chmodat(a[0] as i32, a[1], a[2] as u32, a[3] as u32),
            _ => Err(ENOSYS),
        }
    }

    fn fs_getcwd(&mut self, address: usize, size: usize) -> Result<usize, i32> {
        let mut path = [0; PATH_MAX];
        let len = self
            .fs
            .getcwd(self.process().cwd, &mut path)
            .map_err(|err| if err == ERANGE { ENAMETOOLONG } else { err })?;
        if len > size {
            return Err(ERANGE);
        }
        self.copyout(address, &path[..len])?;
        Ok(len)
    }

    fn fs_cwd(&mut self, node: vfs::Node) -> Result<usize, i32> {
        if self.fs.stat(node)?.mode & vfs::S_IFMT != vfs::S_IFDIR {
            return Err(ENOTDIR);
        }
        let old = self.process().cwd;
        if old != node {
            self.fs.retain(node)?;
            if let Err(err) = self.fs.release(old) {
                self.fs.release(node)?;
                return Err(err);
            }
            self.process_mut().cwd = node;
        }
        Ok(0)
    }

    fn fs_openat(
        &mut self,
        dirfd: i32,
        address: usize,
        flags: u32,
        mode: u32,
    ) -> Result<usize, i32> {
        self.fs_openat_resolved(dirfd, address, flags, mode, Resolve::default())
    }

    fn fs_openat_resolved(
        &mut self,
        dirfd: i32,
        address: usize,
        flags: u32,
        mode: u32,
        resolve: Resolve,
    ) -> Result<usize, i32> {
        let (mut options, saved_flags) = open_flags(flags, mode, self.process().umask)?;
        options.require_owner =
            saved_flags & O_NOATIME != 0 && !self.task().caps.has(crate::system::caps::FOWNER);
        let mut input = [0; PATH_MAX];
        let (base, path) = self.fs_path_at(dirfd, address, &mut input)?;
        let base = if resolve.in_root() && path.starts_with(b"/") {
            self.at(dirfd, b".")?
        } else {
            base
        };
        self.files
            .check_install(self.fds(), self.process().nofile)?;

        self.fs.set_now(self.now());
        let magic = if resolve.unrestricted() {
            self.proc_link(base, path)?
        } else {
            None
        };
        let (node, name) = if saved_flags & O_TMPFILE_BIT != 0 {
            let directory = match magic {
                Some(link) => match link.target {
                    fd::Target::File(dir) if !options.nofollow => dir,
                    _ => return Err(ENOTDIR),
                },
                None => {
                    self.fs
                        .lookup_named_resolved(base, path, !options.nofollow, resolve)?
                        .0
                }
            };
            let name = self.fs.tmpfile(directory, options)?;
            (name.node(), Some(name))
        } else if let Some(link) = magic {
            if options.create && options.exclusive {
                return Err(EEXIST);
            }
            if options.nofollow {
                return Err(40);
            }
            if matches!(
                link.target,
                fd::Target::PipeRead(_)
                    | fd::Target::PipeWrite(_)
                    | fd::Target::Socket(_)
                    | fd::Target::Event(_)
            ) {
                return Err(ENXIO);
            }
            if let Some(entry) = link.entry {
                (self.fs.reopen(&entry, options)?, Some(entry))
            } else {
                let mut resolved = [0u8; PATH_MAX];
                let n = self.proc_name(&link, &mut resolved)?;
                self.fs.open_named(base, &resolved[..n], options)?
            }
        } else {
            self.fs.open_named_resolved(base, path, options, resolve)?
        };
        let result = self.install_open_node(node, name, flags, saved_flags, options.path_only);
        match result {
            Ok(fd) => Ok(fd as usize),
            Err(err) => {
                self.fs.release(node)?;
                Err(err)
            }
        }
    }

    /// The path open has retained the VFS node. A PTY open holds a
    /// separate endpoint reference, shared by all duplicates of this OFD.
    fn install_open_node(
        &mut self,
        node: vfs::Node,
        name: Option<vfs::DirectoryEntry>,
        flags: u32,
        saved_flags: u32,
        path_only: bool,
    ) -> Result<i32, i32> {
        #[cfg(feature = "disk")]
        if !path_only && self.fs.ext4_fits(node, None) {
            self.disk.cache(&mut self.fs, node)?;
        }
        let limit = self.process().nofile;
        if let Some(link) = name {
            return self.files.install_file(
                &mut self.tables[self.tasks[self.current].fd_table],
                limit,
                &mut self.fs,
                link,
                saved_flags,
                flags & fd::O_CLOEXEC != 0,
            );
        }
        let stat = self.fs.stat(node)?;
        let mut target = fd::Target::File(node);
        let serial = !path_only
            && stat.mode & vfs::S_IFMT == vfs::S_IFCHR
            && (stat.major, stat.minor) == keruba_linux::tty::SERIAL;
        if !path_only && stat.mode & vfs::S_IFMT == vfs::S_IFCHR {
            let sid = self.process().sid;
            match (stat.major, stat.minor) {
                #[cfg(keruba_network)]
                (1, 8 | 9) => {}
                #[cfg(feature = "xavier-capture")]
                (81, 0) if self.video_for(target).is_some() => {}
                #[cfg(feature = "xavier-kms")]
                (226, 0) if self.drm_for(target).is_some() => {}
                #[cfg(feature = "xavier-kms")]
                (10, 223) | (13, _) if self.files.input.matches(target) => {}
                #[cfg(keruba_gv11b_gr)]
                (226, 128)
                    if self
                        .files
                        .render
                        .as_ref()
                        .is_some_and(|r| r.matches(target)) => {}
                #[cfg(keruba_gv11b_gr)]
                _ if self
                    .files
                    .nvgpu
                    .as_ref()
                    .is_some_and(|driver| driver.endpoint(target).is_some()) => {}
                (1, 3 | 5 | 7) | (5, 1) | keruba_linux::tty::SERIAL => {}
                #[cfg(feature = "server-root")]
                (1, 11) => {}
                (5, 0) if !self.process().has_ctty => return Err(ENXIO),
                (5, 0) if sid != 0 && sid == self.tty.session => {}
                (5, 0) => {
                    let id = self.files.ptys.controlling(sid).ok_or(ENXIO)?;
                    let slave = self.files.ptys.slave_node(id)?;
                    self.files.ptys.slave(id, slave)?;
                    target = fd::Target::Pty {
                        node,
                        id,
                        master: false,
                    };
                }
                (5, 2) => {
                    let id = self.files.ptys.master(&mut self.fs)?;
                    target = fd::Target::Pty {
                        node,
                        id,
                        master: true,
                    };
                }
                (136, minor) => {
                    let id = minor as usize;
                    self.files.ptys.slave(id, node)?;
                    target = fd::Target::Pty {
                        node,
                        id,
                        master: false,
                    };
                }
                _ => return Err(ENXIO),
            }
        }
        let installed = self.files.install(
            &mut self.tables[self.tasks[self.current].fd_table],
            limit,
            target,
            saved_flags,
            flags & fd::O_CLOEXEC != 0,
        );
        if installed.is_err() {
            if let fd::Target::Pty { master, id, .. } = target {
                self.files.ptys.close(id, master, &mut self.fs)?;
            }
            return installed;
        }
        #[cfg(feature = "disk")]
        if !path_only {
            #[cfg(feature = "server-root")]
            if stat.mode & vfs::S_IFMT == vfs::S_IFCHR && (stat.major, stat.minor) == (1, 11) {
                self.files.kmsg_seek(
                    &self.tables[self.tasks[self.current].fd_table],
                    installed?,
                    0,
                    0,
                )?;
            }
            use vfs::info::Info;
            let source = match self.fs.info(node) {
                Ok(Some(Info::Mounts)) => Some(fd::ProcSource::Mounts),
                #[cfg(feature = "large-root")]
                Ok(Some(Info::MountInfo)) => Some(fd::ProcSource::Mounts),
                #[cfg(feature = "large-root")]
                Ok(Some(Info::Control(vfs::info::Control::Hostname))) => {
                    Some(fd::ProcSource::Hostname)
                }
                _ => None,
            };
            if let Some(source) = source {
                self.files.watch_proc(
                    &self.tables[self.tasks[self.current].fd_table],
                    installed?,
                    source,
                    self.proc_poll_epochs(),
                )?;
            }
        }
        // A session leader acquires an unowned serial port or PTY slave on
        // open. Neither /dev/console nor a lookup via /dev/tty can assign it.
        let sid = self.process().sid;
        let pgid = self.process().pgid;
        if flags & O_NOCTTY == 0
            && self.process().pid == sid
            && sid > 0
            && sid != self.tty.session
            && self.files.ptys.controlling(sid).is_none()
        {
            let tty = match target {
                fd::Target::Pty {
                    master: false, id, ..
                } => self.files.ptys.tty_mut(id).expect("open slave"),
                _ if serial => &mut self.tty,
                _ => return installed,
            };
            if tty.session == 0 {
                tty.session = sid;
                tty.fg = pgid;
                self.processes.set_session_tty(sid, true);
            }
        }
        installed
    }

    pub(crate) fn open_peer(&mut self, id: usize, flags: u32) -> Result<usize, i32> {
        if flags & !(fd::O_ACCMODE | O_NOCTTY | fd::O_NONBLOCK | fd::O_CLOEXEC) != 0 {
            return Err(EINVAL);
        }
        self.files
            .check_install(self.fds(), self.process().nofile)?;
        let node = self.files.ptys.slave_node(id)?;
        self.fs.retain(node)?;
        match self.install_open_node(node, None, flags, (flags & !OPEN_ONLY) | O_LARGEFILE, false) {
            Ok(fd) => Ok(fd as usize),
            Err(e) => {
                self.fs.release(node)?;
                Err(e)
            }
        }
    }

    fn fs_mkdirat(&mut self, dirfd: i32, address: usize, mode: u32) -> Result<usize, i32> {
        let mut input = [0; PATH_MAX];
        let (base, path) = self.fs_path_at(dirfd, address, &mut input)?;
        self.fs.set_now(self.now());
        self.fs.mkdir(base, path, mode, self.process().umask)?;
        Ok(0)
    }

    fn fs_unlinkat(&mut self, dirfd: i32, address: usize, flags: u32) -> Result<usize, i32> {
        valid_flags(flags, AT_REMOVEDIR)?;
        let mut input = [0; PATH_MAX];
        let (base, path) = self.fs_path_at(dirfd, address, &mut input)?;
        if self
            .fs
            .lookup(base, path, false)
            .is_ok_and(|n| self.mount_root(n))
        {
            return Err(16);
        }
        self.fs.set_now(self.now());
        #[cfg(feature = "large-root")]
        if flags & AT_REMOVEDIR != 0
            && let Ok(group) = self.fs.lookup(base, path, false)
            && self.fs.cgroup_group(group)
            && self.cgroup_populated(group)
        {
            return Err(16);
        }
        self.fs.unlink(base, path, flags & AT_REMOVEDIR != 0)?;
        Ok(0)
    }

    fn fs_symlinkat(&mut self, target: usize, dirfd: i32, name: usize) -> Result<usize, i32> {
        let mut source = [0; PATH_MAX];
        let source_len = self.cstr(target, &mut source)?;
        let mut input = [0; PATH_MAX];
        let (base, name) = self.fs_path_at(dirfd, name, &mut input)?;
        self.fs.set_now(self.now());
        self.fs.symlink(&source[..source_len], base, name)?;
        Ok(0)
    }

    fn fs_linkat(
        &mut self,
        from_fd: i32,
        from: usize,
        to_fd: i32,
        to: usize,
        flags: u32,
    ) -> Result<usize, i32> {
        valid_flags(flags, AT_EMPTY_PATH | AT_SYMLINK_FOLLOW)?;
        let mut old = [0; PATH_MAX];
        let len = self.cstr(from, &mut old)?;
        let source = &old[..len];
        let node = if source.is_empty() {
            if flags & AT_EMPTY_PATH == 0 {
                return Err(ENOENT);
            }
            self.fs_empty_node(from_fd, EPERM)?
        } else {
            let base = self.at(from_fd, source)?;
            let follow = flags & AT_SYMLINK_FOLLOW != 0;
            if follow && let Some(link) = self.proc_link(base, source)? {
                match link.target {
                    fd::Target::File(node) => node,
                    _ => return Err(EPERM),
                }
            } else {
                self.fs.lookup(base, source, follow)?
            }
        };
        let mut new = [0; PATH_MAX];
        let (base, dest) = self.fs_path_at(to_fd, to, &mut new)?;
        self.fs.set_now(self.now());
        self.fs.link(node, base, dest)?;
        Ok(0)
    }

    fn fs_renameat(
        &mut self,
        from_fd: i32,
        from: usize,
        to_fd: i32,
        to: usize,
        flags: u32,
    ) -> Result<usize, i32> {
        if !matches!(flags, 0 | RENAME_NOREPLACE | RENAME_EXCHANGE) {
            return Err(EINVAL);
        }
        let mut old = [0; PATH_MAX];
        let (old_base, source) = self.fs_path_at(from_fd, from, &mut old)?;
        let mut new = [0; PATH_MAX];
        let (new_base, dest) = self.fs_path_at(to_fd, to, &mut new)?;
        if self
            .fs
            .lookup(old_base, source, false)
            .is_ok_and(|n| self.mount_root(n))
            || self
                .fs
                .lookup(new_base, dest, false)
                .is_ok_and(|n| self.mount_root(n))
        {
            return Err(16);
        }
        if flags & RENAME_NOREPLACE != 0 {
            self.fs.lookup(old_base, source, false)?;
            match self.fs.lookup(new_base, dest, false) {
                Ok(_) => return Err(EEXIST),
                Err(ENOENT) => {}
                Err(err) => return Err(err),
            }
        }
        self.fs.set_now(self.now());
        if flags == RENAME_EXCHANGE {
            if let Some(updates) = self.fs.exchange(old_base, source, new_base, dest)? {
                for name in updates {
                    self.follow_file_rename(name);
                }
            }
        } else if let Some(name) = self.fs.rename(old_base, source, new_base, dest)? {
            self.follow_file_rename(name);
        }
        Ok(0)
    }

    fn follow_file_rename(&mut self, name: vfs::DirectoryEntry) {
        self.files.renamed(&mut self.fs, name);
        for entry in self.processes.iter_mut().filter_map(|p| p.exe.as_mut()) {
            self.fs.follow_rename(entry, &name);
        }
    }

    fn fs_path_at<'p>(
        &self,
        fd: i32,
        address: usize,
        input: &'p mut [u8; PATH_MAX],
    ) -> Result<(vfs::Node, &'p [u8]), i32> {
        let len = self.cstr(address, input)?;
        if len == 0 {
            return Err(ENOENT);
        }
        let path = &input[..len];
        Ok((self.at(fd, path)?, path))
    }

    fn fs_fd_node(&self, fd: i32, other: i32) -> Result<vfs::Node, i32> {
        match self.fd_target(fd)? {
            fd::Target::File(node) | fd::Target::Pty { node, .. } => Ok(node),
            _ => Err(other),
        }
    }

    fn fs_empty_node(&self, fd: i32, other: i32) -> Result<vfs::Node, i32> {
        if fd == AT_FDCWD {
            Ok(self.process().cwd)
        } else {
            self.fs_fd_node(fd, other)
        }
    }

    fn fs_data_fd(&self, fd: i32) -> Result<u32, i32> {
        let flags = self.files.getfl(self.fds(), fd)?;
        if flags & O_PATH != 0 {
            return Err(EBADF);
        }
        Ok(flags)
    }

    fn fs_at_node(&self, fd: i32, name: usize, flags: u32) -> Result<vfs::Node, i32> {
        let mut path = [0; PATH_MAX];
        let len = self.cstr(name, &mut path)?;
        let path = &path[..len];
        if path.is_empty() {
            if flags & AT_EMPTY_PATH == 0 {
                return Err(ENOENT);
            }
            return self.fs_empty_node(fd, EOPNOTSUPP);
        }
        self.fs
            .lookup(self.at(fd, path)?, path, flags & AT_SYMLINK_NOFOLLOW == 0)
    }

    fn fs_accessat(&self, fd: i32, name: usize, mode: u32, flags: u32) -> Result<usize, i32> {
        valid_flags(flags, AT_SYMLINK_NOFOLLOW | AT_EMPTY_PATH | AT_EACCESS)?;
        if mode & !7 != 0 {
            return Err(EINVAL);
        }
        // This Linux profile has one effective and real identity, root.
        let mut path = [0; PATH_MAX];
        let len = self.cstr(name, &mut path)?;
        let path = &path[..len];
        if path.is_empty() {
            if flags & AT_EMPTY_PATH == 0 {
                return Err(ENOENT);
            }
            if fd == AT_FDCWD {
                self.fs.access(self.process().cwd, mode)?;
            } else {
                let stat = self.fs_fd_stat(fd)?.metadata;
                if mode & 1 != 0
                    && stat.mode & vfs::S_IFMT != vfs::S_IFDIR
                    && stat.mode & 0o111 == 0
                {
                    return Err(EACCES);
                }
            }
            return Ok(0);
        }
        let node = self
            .fs
            .lookup(self.at(fd, path)?, path, flags & AT_SYMLINK_NOFOLLOW == 0)?;
        self.fs.access(node, mode)?;
        Ok(0)
    }

    fn fs_chmod(&mut self, node: vfs::Node, mode: u32) -> Result<usize, i32> {
        let stat = self.fs.stat(node)?;
        if stat.uid != 0 {
            self.task().caps.require(crate::system::caps::FOWNER)?;
        }
        if stat.mode & vfs::S_IFMT == vfs::S_IFLNK {
            return Err(EOPNOTSUPP);
        }
        self.fs.set_now(self.now());
        self.fs.chmod(node, mode)?;
        Ok(0)
    }

    fn fs_chmodat(&mut self, fd: i32, name: usize, mode: u32, flags: u32) -> Result<usize, i32> {
        valid_flags(flags, AT_SYMLINK_NOFOLLOW | AT_EMPTY_PATH)?;
        self.fs_chmod(self.fs_at_node(fd, name, flags)?, mode)
    }

    fn fs_chown(&mut self, node: vfs::Node, uid: u32, gid: u32) -> Result<usize, i32> {
        let stat = self.fs.stat(node)?;
        if stat.uid != 0
            || (uid != u32::MAX && uid != stat.uid)
            || (gid != u32::MAX
                && gid != stat.gid
                && gid != 0
                && !self.task().groups.ids().contains(&gid))
        {
            self.task().caps.require(crate::system::caps::CHOWN)?;
        }
        self.fs.set_now(self.now());
        self.fs.chown(
            node,
            (uid != u32::MAX).then_some(uid),
            (gid != u32::MAX).then_some(gid),
        )?;
        Ok(0)
    }

    fn fs_chownat(
        &mut self,
        fd: i32,
        name: usize,
        uid: u32,
        gid: u32,
        flags: u32,
    ) -> Result<usize, i32> {
        valid_flags(flags, AT_SYMLINK_NOFOLLOW | AT_EMPTY_PATH)?;
        self.fs_chown(self.fs_at_node(fd, name, flags)?, uid, gid)
    }

    fn fs_truncate(&mut self, address: usize, len: i64) -> Result<usize, i32> {
        if len < 0 {
            return Err(EINVAL);
        }
        let node = self.fs_at_node(AT_FDCWD, address, 0)?;
        match self.fs.stat(node)?.mode & vfs::S_IFMT {
            vfs::S_IFREG => {}
            vfs::S_IFDIR => return Err(EISDIR),
            _ => return Err(EINVAL),
        }
        self.fs.set_now(self.now());
        #[cfg(keruba_file_alias)]
        let previous = self.fs.stat(node)?.size as usize;
        #[cfg(feature = "disk")]
        self.disk.truncate(&mut self.fs, node, len as u64)?;
        #[cfg(keruba_file_alias)]
        self.memory
            .update_shared(&self.fs, node, previous..len as usize);
        #[cfg(not(feature = "disk"))]
        self.fs.truncate(node, len as u64)?;
        Ok(0)
    }

    fn fs_ftruncate(&mut self, fd: i32, len: i64) -> Result<usize, i32> {
        if len < 0 {
            return Err(EINVAL);
        }
        let flags = self.fs_data_fd(fd)?;
        let node = self.fs_fd_node(fd, EINVAL)?;
        if !matches!(flags & fd::O_ACCMODE, 1 | 2)
            || self.fs.stat(node)?.mode & vfs::S_IFMT != vfs::S_IFREG
        {
            return Err(EINVAL);
        }
        self.fs.set_now(self.now());
        #[cfg(keruba_file_alias)]
        let previous = self.fs.stat(node)?.size as usize;
        #[cfg(feature = "disk")]
        self.disk.truncate(&mut self.fs, node, len as u64)?;
        #[cfg(keruba_file_alias)]
        self.memory
            .update_shared(&self.fs, node, previous..len as usize);
        #[cfg(not(feature = "disk"))]
        self.fs.truncate(node, len as u64)?;
        Ok(0)
    }

    fn fs_readlinkat(&mut self, fd: i32, name: usize, out: usize, size: i32) -> Result<usize, i32> {
        if size <= 0 {
            return Err(EINVAL);
        }
        let mut buffer = [0; PATH_MAX];
        let len = self.cstr(name, &mut buffer)?;
        let path = &buffer[..len];
        if !path.is_empty()
            && let Some(link) = self.proc_link(self.at(fd, path)?, path)?
        {
            let n = self.proc_name(&link, &mut buffer)?.min(size as usize);
            self.copyout(out, &buffer[..n])?;
            return Ok(n);
        }
        let node = if path.is_empty() {
            self.fs_empty_node(fd, ENOENT)?
        } else {
            self.fs.lookup(self.at(fd, path)?, path, false)?
        };
        let data = self.fs.readlink(node).map_err(|err| {
            if path.is_empty() && err == EINVAL {
                ENOENT
            } else {
                err
            }
        })?;
        let len = (size as usize).min(data.len());
        buffer[..len].copy_from_slice(&data[..len]);
        self.copyout(out, &buffer[..len])?;
        Ok(len)
    }

    fn fs_lseek(&mut self, fd: i32, offset: i64, whence: i32) -> Result<usize, i32> {
        self.fs_data_fd(fd)?;
        if !(0..=4).contains(&whence) {
            return Err(EINVAL);
        }
        let node = self.fs_fd_node(fd, ESPIPE)?;
        #[cfg(keruba_gv11b_gr)]
        if let Some((_, buffer)) = self.files.dma_buf(self.fds(), fd)? {
            return match (offset, whence) {
                (0, 0) => Ok(0),
                (0, 2) => Ok(buffer.layout.size as usize),
                _ => Err(EINVAL),
            };
        }
        #[cfg(keruba_gv11b_gr)]
        if self.files.nvgpu_service(self.fds(), fd)?.is_some()
            || self.files.render_client(self.fds(), fd)?.is_some()
        {
            return Err(ESPIPE);
        }
        #[cfg(feature = "xavier-kms")]
        if self.drm_for(fd::Target::File(node)).is_some()
            || self.files.input_ofd(self.fds(), fd)?.is_some()
        {
            return Err(ESPIPE);
        }
        #[cfg(feature = "xavier-capture")]
        if self.video_for(fd::Target::File(node)).is_some() {
            return Err(ESPIPE);
        }
        let stat = self.fs.stat(node)?;
        #[cfg(feature = "server-root")]
        if stat.mode & vfs::S_IFMT == vfs::S_IFCHR && (stat.major, stat.minor) == (1, 11) {
            return self.files.kmsg_seek(
                &self.tables[self.tasks[self.current].fd_table],
                fd,
                offset,
                whence,
            );
        }
        let new_pos = if stat.mode & vfs::S_IFMT == vfs::S_IFCHR
            && matches!((stat.major, stat.minor), (1, 3 | 5 | 7))
        {
            0
        } else {
            let old_pos = self.files.offset(self.fds(), fd)?;
            #[cfg(feature = "disk")]
            let pos = if whence >= 3 && self.fs.ext4_unloaded(node) {
                self.fs
                    .seek_ext4_range(node, self.disk.media, offset, whence == 3)?
            } else {
                self.fs.seek(node, old_pos, offset, whence)?
            };
            #[cfg(keruba_xavier_raw)]
            let pos = if let Some(device) = self.blocks.get(node) {
                device.seek(old_pos, offset, whence)?
            } else {
                self.fs.seek(node, old_pos, offset, whence)?
            };
            #[cfg(not(any(feature = "disk", keruba_xavier_raw)))]
            let pos = self.fs.seek(node, old_pos, offset, whence)?;
            pos
        };
        self.files
            .set_offset(&self.tables[self.tasks[self.current].fd_table], fd, new_pos)?;
        Ok(new_pos as usize)
    }

    fn fs_getdents(
        &mut self,
        fd: i32,
        out: usize,
        size: usize,
        layout: DirentLayout,
    ) -> Result<usize, i32> {
        self.fs_data_fd(fd)?;
        let node = self.fs_fd_node(fd, ENOTDIR)?;
        let mut cookie = self.files.offset(self.fds(), fd)?;
        let mut used = 0usize;
        // Magic fd links come from the directory owner's table. Cookies 0
        // and 1 still name "." and "..". A later read resumes at the next
        // descriptor number even after closes.
        let owner = self
            .proc_fd_owner(self.fs.info(node)?)
            .map(|task| (task.tid, task.fd_table));
        #[cfg(keruba_dynamic_ram)]
        let mut entries = self.fs.dirents_from(node, cookie)?;
        loop {
            let ((bytes, len), next) = if let Some((tid, table)) = owner
                && cookie >= 2
            {
                let Some(n) = (cookie - 2..fd::MAX_FDS as u64)
                    .find(|&n| self.files.target(&self.tables[table], n as i32).is_ok())
                else {
                    break;
                };
                let next = n + 3;
                (descriptor_dirent(layout, tid, n), next)
            } else {
                #[cfg(keruba_dynamic_ram)]
                let entry = entries.next().transpose()?;
                #[cfg(not(keruba_dynamic_ram))]
                let entry = self.fs.next_dirent(node, cookie)?;
                let Some(entry) = entry else {
                    break;
                };
                (
                    dirent_bytes(layout, entry.ino, entry.next, entry.kind, entry.name),
                    entry.next,
                )
            };
            if len > size - used {
                if used == 0 {
                    return Err(EINVAL);
                }
                break;
            }
            let space = self.spaces[self.tasks[self.current].mm].space();
            let result = out
                .checked_add(used)
                .ok_or(EFAULT)
                .and_then(|addr| self.memory.write(space, addr, &bytes[..len]));
            match result {
                Ok(()) => {
                    used += len;
                    cookie = next;
                }
                Err(err) if used == 0 => return Err(err),
                Err(_) => break,
            }
        }
        self.files
            .set_offset(&self.tables[self.tasks[self.current].fd_table], fd, cookie)?;
        Ok(used)
    }

    #[cfg(keruba_x86)]
    pub(crate) fn getdents_x86(&mut self, fd: i32, out: usize, size: usize) -> Result<usize, i32> {
        self.fs_getdents(fd, out, size, DirentLayout::Legacy)
    }

    fn fs_statat(&self, fd: i32, address: usize, flags: u32) -> Result<AbiStat, i32> {
        valid_flags(flags, STAT_FLAGS)?;
        if flags & AT_STATX_SYNC_TYPE == AT_STATX_SYNC_TYPE {
            return Err(EINVAL);
        }
        let mut path = [0; PATH_MAX];
        let len = if address == 0 && flags & AT_EMPTY_PATH != 0 {
            0
        } else {
            self.cstr(address, &mut path)?
        };
        let node = if len == 0 {
            if flags & AT_EMPTY_PATH == 0 {
                return Err(ENOENT);
            }
            if fd != AT_FDCWD {
                return self.fs_fd_stat(fd);
            }
            self.process().cwd
        } else {
            let path = &path[..len];
            if let Some(link) = self.proc_link(self.at(fd, path)?, path)? {
                if flags & AT_SYMLINK_NOFOLLOW != 0 {
                    return Ok(AbiStat::special(5, 1, vfs::S_IFLNK | 0o700, (0, 0)));
                }
                return self.target_stat(link.target);
            }
            self.fs
                .lookup(self.at(fd, path)?, path, flags & AT_SYMLINK_NOFOLLOW == 0)?
        };
        self.node_stat(node)
    }

    fn node_stat(&self, node: vfs::Node) -> Result<AbiStat, i32> {
        let stat = AbiStat::ram(self.fs.stat(node)?, self.fs.blocks(node)?);
        #[cfg(feature = "disk")]
        let stat = {
            let mount = self.fs.mount_identity(node, self.mounts.pts());
            AbiStat {
                device_major: mount.major,
                device_minor: mount.minor,
                mount: Some((mount.id, mount.root)),
                ..stat
            }
        };
        Ok(stat)
    }

    pub(crate) fn fs_statfs(&mut self, num: usize, a: [usize; 6]) -> Result<usize, i32> {
        let node = if num == 44 {
            self.fs_fd_node(a[0] as i32, EINVAL)?
        } else {
            let mut path = [0; PATH_MAX];
            let len = self.cstr(a[0], &mut path)?;
            self.fs.lookup(self.process().cwd, &path[..len], true)?
        };
        let stats = if self.fs.in_devpts(node, self.mounts.pts()) {
            vfs::FsStats {
                magic: 0x1cd1,
                flags: self.mounts.pts_flags as u64,
                ..Default::default()
            }
        } else {
            self.fs.statfs(node)?
        };
        self.copyout(a[1], &statfs_bytes(stats))?;
        Ok(0)
    }

    fn fs_fd_stat(&self, fd: i32) -> Result<AbiStat, i32> {
        self.target_stat(self.fd_target(fd)?)
    }
    fn target_stat(&self, target: fd::Target) -> Result<AbiStat, i32> {
        let stat = match target {
            fd::Target::File(node) | fd::Target::Pty { node, .. } => self.node_stat(node)?,
            fd::Target::Console => AbiStat::special(4, 1, vfs::S_IFCHR | 0o600, (5, 1)),
            fd::Target::PipeRead(id) | fd::Target::PipeWrite(id) => {
                AbiStat::special(2, id as u64 + 1, 0o010000 | 0o600, (0, 0))
            }
            fd::Target::Socket(id) => AbiStat::special(3, id as u64 + 1, 0o140000 | 0o777, (0, 0)),
            fd::Target::Event(fd::EventTarget::Pid(id)) => AbiStat::special(
                6,
                self.files.pidfd_pid(id)? as u64 + 1,
                vfs::S_IFREG | 0o700,
                (0, 0),
            ),
            fd::Target::Event(_) => AbiStat::special(5, 1, 0o600, (0, 0)),
        };
        Ok(stat)
    }

    fn fs_utimensat(
        &mut self,
        fd: i32,
        name: usize,
        times: usize,
        flags: u32,
    ) -> Result<usize, i32> {
        let now = self.now();
        let (atime, mtime) = if times == 0 {
            (Some(now), Some(now))
        } else {
            let mut bytes = [0; 32];
            self.copyin(times, &mut bytes)?;
            let atime = decode_time(&bytes[..16], now)?;
            let mtime = decode_time(&bytes[16..], now)?;
            (atime, mtime)
        };
        self.fs_set_times(fd, name, flags, atime, mtime, now)
    }

    #[cfg(keruba_x86)]
    pub(crate) fn utime_x86(
        &mut self,
        fd: i32,
        name: usize,
        times: usize,
        timeval: bool,
    ) -> Result<usize, i32> {
        let now = self.now();
        let (atime, mtime) = if times == 0 {
            (now, now)
        } else if timeval {
            let mut bytes = [0; 32];
            self.copyin(times, &mut bytes)?;
            (decode_timeval(&bytes[..16])?, decode_timeval(&bytes[16..])?)
        } else {
            let mut bytes = [0; 16];
            self.copyin(times, &mut bytes)?;
            (
                vfs::Timespec {
                    sec: i64::from_le_bytes(bytes[..8].try_into().unwrap()),
                    nsec: 0,
                },
                vfs::Timespec {
                    sec: i64::from_le_bytes(bytes[8..].try_into().unwrap()),
                    nsec: 0,
                },
            )
        };
        self.fs_set_times(fd, name, 0, Some(atime), Some(mtime), now)
    }

    fn fs_set_times(
        &mut self,
        fd: i32,
        name: usize,
        flags: u32,
        atime: Option<vfs::Timespec>,
        mtime: Option<vfs::Timespec>,
        now: vfs::Timespec,
    ) -> Result<usize, i32> {
        if atime.is_none() && mtime.is_none() {
            return Ok(0);
        }
        valid_flags(flags, AT_SYMLINK_NOFOLLOW | AT_EMPTY_PATH)?;
        let node = if name == 0 && fd != AT_FDCWD {
            if flags != 0 {
                return Err(EINVAL);
            }
            self.fs_data_fd(fd)?;
            self.fs_fd_node(fd, EOPNOTSUPP)?
        } else {
            self.fs_at_node(fd, name, flags)?
        };
        self.fs.set_now(now);
        self.fs.set_times(node, atime, mtime)?;
        Ok(0)
    }
}

// These four bits occupy different slots in the native x86 and arm64 ABIs.
// O_TMPFILE includes O_DIRECTORY, so its directory bit is translated too.
#[cfg(keruba_x86)]
const OPEN_FLAGS_X86: [(u32, u32); 4] = [
    (0o200000, O_DIRECTORY),
    (0o400000, O_NOFOLLOW),
    (0o40000, O_DIRECT),
    (0o100000, O_LARGEFILE),
];

#[cfg(keruba_x86)]
pub(crate) fn from_x86_open(flags: usize) -> usize {
    translate_open(flags, OPEN_FLAGS_X86)
}

#[cfg(keruba_x86)]
pub(crate) fn to_x86_open(flags: usize) -> usize {
    translate_open(
        flags,
        OPEN_FLAGS_X86.map(|(native, common)| (common, native)),
    )
}

#[cfg(keruba_x86)]
fn translate_open(flags: usize, order: [(u32, u32); 4]) -> usize {
    let mask = (O_DIRECTORY | O_NOFOLLOW | O_DIRECT | O_LARGEFILE) as usize;
    let mut translated = flags & !mask;
    for (src, dest) in order {
        if flags & src as usize != 0 {
            translated |= dest as usize;
        }
    }
    translated
}

fn valid_flags(flags: u32, allowed: u32) -> Result<(), i32> {
    if flags & !allowed != 0 {
        return Err(EINVAL);
    }
    Ok(())
}

fn open_flags(mut flags: u32, mode: u32, umask: u32) -> Result<(vfs::OpenOptions, u32), i32> {
    if flags & O_PATH != 0 {
        flags &= O_PATH | O_DIRECTORY | O_NOFOLLOW;
        return Ok((
            vfs::OpenOptions {
                path_only: true,
                directory: flags & O_DIRECTORY != 0,
                nofollow: flags & O_NOFOLLOW != 0,
                ..vfs::OpenOptions::default()
            },
            flags,
        ));
    }
    if flags & O_TMPFILE_BIT != 0
        && (flags & (O_DIRECTORY | O_CREAT) != O_DIRECTORY
            || !matches!(flags & fd::O_ACCMODE, 1 | 2))
    {
        return Err(EINVAL);
    }
    if flags & O_DIRECT != 0 {
        return Err(EINVAL);
    }
    // Legacy openat ignores unknown bits. Its persistent flags describe the
    // open file description, while the caller retains O_CLOEXEC per descriptor.
    let persistent = fd::O_ACCMODE
        | fd::O_APPEND
        | fd::O_NONBLOCK
        | O_DSYNC
        | O_TMPFILE_BIT
        | O_DIRECTORY
        | O_NOFOLLOW
        | O_LARGEFILE
        | O_NOATIME
        | O_SYNC_BIT;
    flags &= persistent | OPEN_ONLY;
    if flags & O_SYNC_BIT != 0 {
        flags |= O_DSYNC;
    }
    let access = flags & fd::O_ACCMODE;
    Ok((
        vfs::OpenOptions {
            read: matches!(access, 0 | 2),
            write: matches!(access, 1 | 2),
            create: flags & O_CREAT != 0,
            exclusive: flags & O_EXCL != 0,
            truncate: flags & O_TRUNC != 0,
            directory: flags & O_DIRECTORY != 0,
            nofollow: flags & O_NOFOLLOW != 0,
            path_only: false,
            require_owner: false,
            mode,
            umask,
        },
        (flags & persistent) | O_LARGEFILE,
    ))
}

#[derive(Clone, Copy)]
struct AbiStat {
    metadata: vfs::Stat,
    device_major: u32,
    device_minor: u32,
    mount: Option<(u64, bool)>,
    blocks: u64,
}

impl AbiStat {
    fn ram(metadata: vfs::Stat, blocks: u64) -> Self {
        Self {
            metadata,
            device_major: 0,
            device_minor: 1,
            mount: None,
            blocks,
        }
    }

    fn special(device_minor: u32, ino: u64, mode: u32, dev: (u32, u32)) -> Self {
        Self {
            metadata: vfs::Stat {
                ino,
                mode,
                nlink: 1,
                major: dev.0,
                minor: dev.1,
                ..vfs::Stat::default()
            },
            device_major: 0,
            device_minor,
            mount: None,
            blocks: 0,
        }
    }
}

fn put<const N: usize>(out: &mut [u8], at: usize, bytes: [u8; N]) {
    out[at..at + N].copy_from_slice(&bytes);
}

fn encoded_device(major: u32, minor: u32) -> u64 {
    u64::from((minor & 0xff) | ((major & 0xfff) << 8) | ((minor & 0xfff00) << 12))
}

// Both LP64 ABIs use 64-bit words and a pair of 32-bit integers for f_fsid.
// Include ST_VALID alongside the effective flags of this mount.
fn statfs_bytes(s: vfs::FsStats) -> [u8; 120] {
    let mut out = [0; 120];
    let words = [
        u64::from(s.magic),
        4096,
        s.blocks.into(),
        s.free.into(),
        s.available.into(),
        s.files.into(),
        s.free_files.into(),
        s.id,
        255,
        4096,
        0x20 | s.flags | u64::from(s.readonly),
    ];
    for (slot, value) in words.into_iter().enumerate() {
        put(&mut out, 8 * slot, value.to_le_bytes());
    }
    out
}

const STAT_SIZE: usize = if cfg!(keruba_x86) { 144 } else { 128 };

fn stat_bytes(stat: AbiStat) -> [u8; STAT_SIZE] {
    let mut out = [0; STAT_SIZE];
    let st = stat.metadata;
    put(
        &mut out,
        0,
        encoded_device(stat.device_major, stat.device_minor).to_le_bytes(),
    );
    put(&mut out, 8, st.ino.to_le_bytes());
    let rdev = encoded_device(st.major, st.minor).to_le_bytes();
    if cfg!(keruba_x86) {
        put(&mut out, 16, u64::from(st.nlink).to_le_bytes());
        put(&mut out, 24, st.mode.to_le_bytes());
        put(&mut out, 28, st.uid.to_le_bytes());
        put(&mut out, 32, st.gid.to_le_bytes());
        put(&mut out, 40, rdev);
        put(&mut out, 56, 4096u64.to_le_bytes());
    } else {
        put(&mut out, 16, st.mode.to_le_bytes());
        put(&mut out, 20, st.nlink.to_le_bytes());
        put(&mut out, 24, st.uid.to_le_bytes());
        put(&mut out, 28, st.gid.to_le_bytes());
        put(&mut out, 32, rdev);
        put(&mut out, 56, 4096i32.to_le_bytes());
    }
    put(&mut out, 48, st.size.to_le_bytes());
    put(&mut out, 64, stat.blocks.to_le_bytes());
    for (at, time) in [(72, st.atime), (88, st.mtime), (104, st.ctime)] {
        put(&mut out, at, time.sec.to_le_bytes());
        put(&mut out, at + 8, u64::from(time.nsec).to_le_bytes());
    }
    out
}

fn statx_bytes(stat: AbiStat) -> [u8; 256] {
    let mut out = [0; 256];
    let st = stat.metadata;
    let mut mask = STATX_BASIC_STATS;
    if let Some((id, root)) = stat.mount {
        mask |= STATX_MNT_ID;
        put(&mut out, 144, id.to_le_bytes());
        put(&mut out, 56, STATX_ATTR_MOUNT_ROOT.to_le_bytes());
        if root {
            put(&mut out, 8, STATX_ATTR_MOUNT_ROOT.to_le_bytes());
        }
    }
    put(&mut out, 0, mask.to_le_bytes());
    put(&mut out, 4, 4096u32.to_le_bytes());
    put(&mut out, 16, st.nlink.to_le_bytes());
    put(&mut out, 20, st.uid.to_le_bytes());
    put(&mut out, 24, st.gid.to_le_bytes());
    put(&mut out, 28, (st.mode as u16).to_le_bytes());
    put(&mut out, 32, st.ino.to_le_bytes());
    put(&mut out, 40, st.size.to_le_bytes());
    put(&mut out, 48, stat.blocks.to_le_bytes());
    for (at, time) in [(64, st.atime), (96, st.ctime), (112, st.mtime)] {
        put(&mut out, at, time.sec.to_le_bytes());
        put(&mut out, at + 8, time.nsec.to_le_bytes());
    }
    put(&mut out, 128, st.major.to_le_bytes());
    put(&mut out, 132, st.minor.to_le_bytes());
    put(&mut out, 136, stat.device_major.to_le_bytes());
    put(&mut out, 140, stat.device_minor.to_le_bytes());
    out
}

#[derive(Clone, Copy)]
enum DirentLayout {
    Wide,
    #[cfg(keruba_x86)]
    Legacy,
}

fn descriptor_dirent(layout: DirentLayout, pid: i32, fd: u64) -> ([u8; DIRENT_MAX], usize) {
    let mut digits = [0; 20];
    let mut i = digits.len();
    let mut n = fd;
    loop {
        i -= 1;
        digits[i] = b'0' + (n % 10) as u8;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    let ino = (1u64 << 61) | ((pid as u64) << 16) | fd;
    dirent_bytes(layout, ino, fd + 3, 10, &digits[i..])
}

fn dirent_bytes(
    layout: DirentLayout,
    ino: u64,
    next: u64,
    kind: u8,
    name: &[u8],
) -> ([u8; DIRENT_MAX], usize) {
    let mut bytes = [0; DIRENT_MAX];
    let len = (D_NAME + name.len() + 1).next_multiple_of(8);
    put(&mut bytes, 0, ino.to_le_bytes());
    put(&mut bytes, 8, next.to_le_bytes());
    put(&mut bytes, 16, (len as u16).to_le_bytes());
    let (type_pos, name_pos) = match layout {
        DirentLayout::Wide => (18, D_NAME),
        #[cfg(keruba_x86)]
        DirentLayout::Legacy => (len - 1, 18),
    };
    bytes[type_pos] = kind;
    bytes[name_pos..name_pos + name.len()].copy_from_slice(name);
    (bytes, len)
}

#[cfg(keruba_x86)]
fn decode_timeval(bytes: &[u8]) -> Result<vfs::Timespec, i32> {
    let sec = i64::from_le_bytes(bytes[..8].try_into().unwrap());
    let micros = i64::from_le_bytes(bytes[8..16].try_into().unwrap());
    if !(0..1_000_000).contains(&micros) {
        return Err(EINVAL);
    }
    Ok(vfs::Timespec {
        sec,
        nsec: micros as u32 * 1000,
    })
}

fn decode_time(bytes: &[u8], now: vfs::Timespec) -> Result<Option<vfs::Timespec>, i32> {
    let sec = i64::from_le_bytes(bytes[..8].try_into().expect("timespec seconds"));
    let nanos = i64::from_le_bytes(bytes[8..16].try_into().expect("timespec nanoseconds"));
    match nanos {
        UTIME_NOW => Ok(Some(now)),
        UTIME_OMIT => Ok(None),
        0..=999_999_999 => Ok(Some(vfs::Timespec {
            sec,
            nsec: nanos as u32,
        })),
        _ => Err(EINVAL),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn statfs_has_lp64_word_order_and_zeroed_padding() {
        let stats = vfs::FsStats {
            magic: 0xef53,
            id: 0x1122334455667788,
            blocks: 4076,
            free: 3736,
            available: 3655,
            files: 256,
            free_files: 154,
            flags: 0x1000,
            readonly: true,
        };
        let bytes = statfs_bytes(stats);
        let expected = [
            0xef53,
            4096,
            4076,
            3736,
            3655,
            256,
            154,
            0x1122334455667788,
            255,
            4096,
            0x1021,
            0,
            0,
            0,
            0,
        ];
        for (part, word) in bytes.as_chunks::<8>().0.iter().zip(expected) {
            assert_eq!(u64::from_le_bytes(*part), word);
        }
    }
    fn sample_stat() -> AbiStat {
        AbiStat {
            metadata: vfs::Stat {
                ino: 0x0123_4567_89ab_cdef,
                mode: vfs::S_IFCHR | 0o624,
                nlink: 2,
                uid: 42,
                gid: 43,
                size: 1025,
                major: 0xabc,
                minor: 0x54321,
                atime: vfs::Timespec { sec: -11, nsec: 9 },
                mtime: vfs::Timespec { sec: 22, nsec: 8 },
                ctime: vfs::Timespec { sec: 33, nsec: 7 },
            },
            device_major: 0,
            device_minor: 123,
            mount: None,
            blocks: 3,
        }
    }

    #[test]
    fn lp64_stat_serializes_exact_widths_offsets_and_padding() {
        let bytes = stat_bytes(sample_stat());
        assert_eq!(&bytes[0..8], &123u64.to_le_bytes());
        assert_eq!(&bytes[8..16], &0x0123_4567_89ab_cdefu64.to_le_bytes());
        if cfg!(keruba_x86) {
            assert_eq!(bytes.len(), 144);
            assert_eq!(&bytes[16..24], &2u64.to_le_bytes());
            assert_eq!(&bytes[24..28], &(vfs::S_IFCHR | 0o624).to_le_bytes());
            assert_eq!(&bytes[28..32], &42u32.to_le_bytes());
            assert_eq!(&bytes[32..36], &43u32.to_le_bytes());
            assert_eq!(&bytes[36..40], &[0; 4]);
            assert_eq!(&bytes[40..48], &0x543a_bc21u64.to_le_bytes());
        } else {
            assert_eq!(bytes.len(), 128);
            assert_eq!(&bytes[16..20], &(vfs::S_IFCHR | 0o624).to_le_bytes());
            assert_eq!(&bytes[20..24], &2u32.to_le_bytes());
            assert_eq!(&bytes[24..28], &42u32.to_le_bytes());
            assert_eq!(&bytes[28..32], &43u32.to_le_bytes());
            assert_eq!(&bytes[32..40], &0x543a_bc21u64.to_le_bytes());
            assert_eq!(&bytes[40..48], &[0; 8]);
        }
        assert_eq!(&bytes[48..56], &1025u64.to_le_bytes());
        assert_eq!(&bytes[56..60], &4096u32.to_le_bytes());
        assert_eq!(&bytes[60..64], &[0; 4]);
        assert_eq!(&bytes[64..72], &3u64.to_le_bytes());
        assert_eq!(&bytes[72..80], &(-11i64).to_le_bytes());
        assert_eq!(&bytes[80..88], &9u64.to_le_bytes());
        assert_eq!(&bytes[88..96], &22i64.to_le_bytes());
        assert_eq!(&bytes[96..104], &8u64.to_le_bytes());
        assert_eq!(&bytes[104..112], &33i64.to_le_bytes());
        assert_eq!(&bytes[112..120], &7u64.to_le_bytes());
        assert!(bytes[120..].iter().all(|&byte| byte == 0));
    }

    #[test]
    fn statx_reports_mount_identity_and_the_root_attribute_independently() {
        for root in [false, true] {
            let mut stat = sample_stat();
            stat.mount = Some((22, root));
            let bytes = statx_bytes(stat);
            assert_eq!(&bytes[..4], &0x17ffu32.to_le_bytes());
            assert_eq!(&bytes[144..152], &22u64.to_le_bytes());
            assert_eq!(&bytes[56..64], &0x2000u64.to_le_bytes());
            assert_eq!(&bytes[8..16], &(u64::from(root) << 13).to_le_bytes());
        }
    }

    #[test]
    fn statx_reports_only_present_fields_and_serializes_separate_device_numbers() {
        let bytes = statx_bytes(sample_stat());
        assert_eq!(&bytes[0..4], &0x7ffu32.to_le_bytes());
        assert_eq!(
            &bytes[28..30],
            &((vfs::S_IFCHR | 0o624) as u16).to_le_bytes()
        );
        assert_eq!(&bytes[64..72], &(-11i64).to_le_bytes());
        assert_eq!(&bytes[72..76], &9u32.to_le_bytes());
        assert_eq!(&bytes[80..96], &[0; 16]);
        assert_eq!(&bytes[96..104], &33i64.to_le_bytes());
        assert_eq!(&bytes[112..120], &22i64.to_le_bytes());
        assert_eq!(&bytes[128..132], &0xabcu32.to_le_bytes());
        assert_eq!(&bytes[132..136], &0x54321u32.to_le_bytes());
        assert_eq!(&bytes[136..140], &0u32.to_le_bytes());
        assert_eq!(&bytes[140..144], &123u32.to_le_bytes());
        assert!(bytes[144..].iter().all(|&byte| byte == 0));
    }

    #[test]
    fn proc_descriptor_records_resume_after_the_current_fd() {
        for (fd, name) in [(0, b"0".as_slice()), (9, b"9"), (10, b"10"), (63, b"63")] {
            let (record, len) = descriptor_dirent(DirentLayout::Wide, 123, fd);
            assert_eq!(&record[8..16], &(fd + 3).to_le_bytes());
            assert_eq!(record[18], 10);
            assert_eq!(&record[19..19 + name.len()], name);
            assert_eq!(record[19 + name.len()], 0);
            assert_eq!(len, 24);
        }
    }

    #[test]
    fn getdents64_records_round_up_and_terminate_names() {
        let (bytes, len) = dirent_bytes(DirentLayout::Wide, 2, 8, 8, b"a");
        assert_eq!(len, 24);
        assert_eq!(&bytes[0..8], &2u64.to_le_bytes());
        assert_eq!(&bytes[8..16], &8u64.to_le_bytes());
        assert_eq!(&bytes[16..18], &24u16.to_le_bytes());
        assert_eq!(&bytes[18..24], &[8, b'a', 0, 0, 0, 0]);
        let (bytes, len) = dirent_bytes(DirentLayout::Wide, 1, 2, 4, &[b'n'; 255]);
        assert_eq!(len, DIRENT_MAX);
        assert_eq!(&bytes[19..274], &[b'n'; 255]);
        assert_eq!(&bytes[274..], &[0; 6]);
    }

    #[cfg(keruba_x86)]
    #[test]
    fn legacy_getdents_leaves_type_at_the_end_of_the_record() {
        let (bytes, len) = dirent_bytes(DirentLayout::Legacy, 2, 8, 8, b"a");
        assert_eq!(len, 24);
        assert_eq!(&bytes[0..8], &2u64.to_le_bytes());
        assert_eq!(&bytes[8..16], &8u64.to_le_bytes());
        assert_eq!(&bytes[16..18], &24u16.to_le_bytes());
        assert_eq!(&bytes[18..24], &[b'a', 0, 0, 0, 0, 8]);
    }

    #[cfg(keruba_x86)]
    #[test]
    fn x86_open_reorders_each_native_flag_and_preserves_tmpfile() {
        let native_tmpfile = O_TMPFILE_BIT | 0o200000;
        let common_flags = from_x86_open((native_tmpfile | 2) as usize);
        let (options, stored) = open_flags(common_flags as u32, 0o600, 0o022).unwrap();
        assert!(options.directory && options.write);
        assert_eq!(
            to_x86_open(stored as usize),
            (native_tmpfile | 0o100000 | 2) as usize
        );
        for (native, common) in OPEN_FLAGS_X86 {
            assert_eq!(from_x86_open(native as usize), common as usize);
            assert_eq!(to_x86_open(common as usize), native as usize);
        }
    }

    #[test]
    fn open_modes_preserve_persistent_flags_and_isolate_path_descriptors() {
        let (options, flags) = open_flags(
            2 | O_CREAT | O_EXCL | O_NOCTTY | O_TRUNC | fd::O_APPEND | O_SYNC_BIT | fd::O_CLOEXEC,
            0o666,
            0o022,
        )
        .unwrap();
        assert!(
            options.read
                && options.write
                && options.create
                && options.exclusive
                && options.truncate
        );
        assert_eq!((options.mode, options.umask), (0o666, 0o022));
        assert_eq!(flags, 2 | fd::O_APPEND | O_SYNC_BIT | O_DSYNC | O_LARGEFILE);
        let (options, flags) = open_flags(
            O_PATH | O_NOFOLLOW | O_CREAT | fd::O_CLOEXEC | O_DIRECT | O_NOATIME,
            0,
            0,
        )
        .unwrap();
        assert!(options.nofollow && options.path_only);
        assert!(!options.read && !options.write && !options.create);
        assert_eq!(flags, O_PATH | O_NOFOLLOW);
        let (_, flags) = open_flags(O_NOATIME | O_DIRECTORY | fd::O_CLOEXEC, 0, 0).unwrap();
        assert_eq!(flags, O_DIRECTORY | O_LARGEFILE | O_NOATIME);
    }

    #[test]
    fn tmpfile_requires_a_directory_and_write_access_and_preserves_getfl_bits() {
        let tmp = O_TMPFILE_BIT | O_DIRECTORY;
        for bad in [O_TMPFILE_BIT | 2, tmp, tmp | 3, tmp | O_CREAT | 2] {
            assert!(matches!(open_flags(bad, 0, 0), Err(EINVAL)));
        }
        let (options, flags) = open_flags(tmp | O_EXCL | 2, 0o600, 0).unwrap();
        assert!(options.write && options.exclusive && options.directory);
        assert_eq!(flags, tmp | 2 | O_LARGEFILE);
        let (options, flags) = open_flags(tmp | O_PATH | 2, 0o600, 0).unwrap();
        assert!(options.path_only);
        assert_eq!(flags, O_PATH | O_DIRECTORY);
    }

    #[test]
    fn utimensat_distinguishes_sentinels_and_rejects_out_of_range_nanoseconds() {
        let now = vfs::Timespec { sec: 1, nsec: 2 };
        let mut timespec = [0; 16];
        put(&mut timespec, 0, (-77i64).to_le_bytes());
        put(&mut timespec, 8, 999_999_999i64.to_le_bytes());
        assert_eq!(
            decode_time(&timespec, now),
            Ok(Some(vfs::Timespec {
                sec: -77,
                nsec: 999_999_999
            }))
        );
        put(&mut timespec, 8, UTIME_NOW.to_le_bytes());
        assert_eq!(decode_time(&timespec, now), Ok(Some(now)));
        put(&mut timespec, 8, UTIME_OMIT.to_le_bytes());
        assert_eq!(decode_time(&timespec, now), Ok(None));
        put(&mut timespec, 8, 1_000_000_000i64.to_le_bytes());
        assert_eq!(decode_time(&timespec, now), Err(EINVAL));
        put(&mut timespec, 8, (-1i64).to_le_bytes());
        assert_eq!(decode_time(&timespec, now), Err(EINVAL));
    }
}
