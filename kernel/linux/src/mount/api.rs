//! Linux mount API for bounded, detached tmpfs filesystems.
use super::{BUSY, Kernel, Result, Target, vfs};
use crate::{sysfs::O_PATH, system::caps::SYS_ADMIN};
use keruba_linux::{fd::mount_context::Phase, vfs::tmpfs};

const EINVAL: i32 = 22;
const ENOSYS: i32 = 38;
const EOPNOTSUPP: i32 = 95;
const CLOEXEC: u32 = 1;
const FSCONFIG_SET_FLAG: u32 = 0;
const FSCONFIG_SET_STRING: u32 = 1;
const FSCONFIG_SET_FD: u32 = 5;
const FSCONFIG_CREATE: u32 = 6;
const FSCONFIG_RECONFIGURE: u32 = 7;
const FSCONFIG_CREATE_EXCL: u32 = 8;
const FROM_EMPTY: u32 = 4;
const TO_SYMLINKS: u32 = 0x10;
const TO_EMPTY: u32 = 0x40;
const AT_SYMLINK_NOFOLLOW: u32 = 0x100;
const AT_EMPTY_PATH: u32 = 0x1000;
const AT_RECURSIVE: u32 = 0x8000;

const ATTR_SIMPLE: u64 = 0xf;
const ATTR_ATIME: u64 = 0x70;
const ATTR_NOATIME: u64 = 0x10;
const ATTR_STRICTATIME: u64 = 0x20;
const ATTR_NOSYMFOLLOW: u64 = 0x20_0000;
const SUPPORTED_ATTR: u64 = ATTR_SIMPLE | ATTR_ATIME | ATTR_NOSYMFOLLOW;
const MS_ATIME: usize = tmpfs::MS_NOATIME | tmpfs::MS_STRICTATIME | tmpfs::MS_RELATIME;

fn attrs_to_flags(attr: u64) -> usize {
    let mut flags = (attr & ATTR_SIMPLE) as usize;
    if attr & ATTR_NOSYMFOLLOW != 0 {
        flags |= tmpfs::MS_NOSYMFOLLOW;
    }
    flags
}

fn atime_flags(attr: u64) -> Result<usize> {
    match attr & ATTR_ATIME {
        0 => Ok(tmpfs::MS_RELATIME),
        ATTR_NOATIME => Ok(tmpfs::MS_NOATIME),
        ATTR_STRICTATIME => Ok(tmpfs::MS_STRICTATIME),
        _ => Err(EINVAL),
    }
}

impl Kernel<'_> {
    pub(crate) fn mount_api(&mut self, num: usize, a: [usize; 6]) -> Result<usize> {
        self.task().caps.require(SYS_ADMIN)?;
        match num {
            429 => self.move_mount(a),
            430 => self.fsopen(a[0], a[1] as u32),
            431 => self.fsconfig(a),
            432 => self.fsmount(a[0] as i32, a[1] as u32, a[2] as u32),
            442 => self.mount_setattr(a),
            _ => unreachable!(),
        }
    }

    fn fsopen(&mut self, filesystem: usize, flags: u32) -> Result<usize> {
        if flags & !CLOEXEC != 0 {
            return Err(EINVAL);
        }
        let mut name = [0; 32];
        let n = self.cstr(filesystem, &mut name)?;
        if &name[..n] != b"tmpfs" {
            // Preserve the existing capability probe and legacy mount fallback.
            return Err(ENOSYS);
        }
        let limit = self.process().nofile;
        self.files
            .fsopen_tmpfs(
                &mut self.tables[self.tasks[self.current].fd_table],
                limit,
                flags != 0,
            )
            .map(|fd| fd as usize)
    }

    fn fsconfig(&mut self, a: [usize; 6]) -> Result<usize> {
        let fd = a[0] as i32;
        let cmd = a[1] as u32;
        let context = self.files.mount_context(self.fds(), fd)?;
        if matches!(
            cmd,
            FSCONFIG_CREATE | FSCONFIG_CREATE_EXCL | FSCONFIG_RECONFIGURE
        ) {
            if a[2] != 0 || a[3] != 0 || a[4] as i32 != 0 {
                return Err(EINVAL);
            }
            return self.fsconfig_commit(fd, cmd);
        }

        let phase = context.phase;
        if matches!(phase, Phase::Created(_)) {
            return Err(BUSY);
        }
        let mut key = [0; 64];
        let n = self.cstr(a[2], &mut key)?;
        let key = &key[..n];
        match cmd {
            FSCONFIG_SET_FLAG => {
                if a[3] != 0 || a[4] as i32 != 0 {
                    return Err(EINVAL);
                }
                match key {
                    // tmpfs has no swap backing. This property applies to every instance.
                    b"noswap" => {}
                    b"ro" | b"rw" => {
                        self.files
                            .mount_context_mut(&self.tables[self.tasks[self.current].fd_table], fd)?
                            .readonly = Some(key == b"ro")
                    }
                    _ => return Err(EINVAL),
                }
            }
            FSCONFIG_SET_STRING => {
                if a[4] as i32 != 0 || !matches!(phase, Phase::Configure) {
                    return Err(EINVAL);
                }
                let mut value = [0; 256];
                let n = self.cstr(a[3], &mut value)?;
                let value = &value[..n];
                let context = self
                    .files
                    .mount_context_mut(&self.tables[self.tasks[self.current].fd_table], fd)?;
                if key == b"source" {
                    context.set_source(value)?;
                } else {
                    context
                        .options
                        .set(key, value)
                        .map_err(|err| if err == EOPNOTSUPP { EINVAL } else { err })?;
                }
            }
            FSCONFIG_SET_FD => {
                if a[3] != 0 {
                    return Err(EINVAL);
                }
                self.fd_target(a[4] as i32)?;
                // tmpfs has no parameter with an fd value.
                return Err(EINVAL);
            }
            2..=4 => return Err(EOPNOTSUPP),
            _ => return Err(EINVAL),
        }
        Ok(0)
    }

    fn fsconfig_commit(&mut self, fd: i32, cmd: u32) -> Result<usize> {
        let fds = &self.tables[self.tasks[self.current].fd_table];
        let context = self.files.mount_context(fds, fd)?;
        match (cmd, context.phase) {
            (FSCONFIG_CREATE | FSCONFIG_CREATE_EXCL, Phase::Configure) => {
                let readonly = context.readonly == Some(true);
                let root = self
                    .fs
                    .create_detached_tmpfs(context.source(), context.options)?;
                if readonly {
                    self.fs.reconfigure_tmpfs(root, true)?;
                }
                let context = self.files.mount_context_mut(fds, fd)?;
                context.phase = Phase::Created(root);
                context.readonly = None;
            }
            (FSCONFIG_RECONFIGURE, Phase::Mounted(root)) => {
                if let Some(readonly) = context.readonly {
                    if readonly && self.files.has_tmpfs_writers(&self.fs, root) {
                        return Err(BUSY);
                    }
                    self.fs.reconfigure_tmpfs(root, readonly)?;
                }
                self.files.mount_context_mut(fds, fd)?.readonly = None;
            }
            _ => return Err(BUSY),
        }
        Ok(0)
    }

    fn fsmount(&mut self, fd: i32, flags: u32, attributes: u32) -> Result<usize> {
        let attr = u64::from(attributes);
        if flags & !CLOEXEC != 0 || attr & !SUPPORTED_ATTR != 0 {
            return Err(EINVAL);
        }
        let options = attrs_to_flags(attr) | atime_flags(attr)?;
        let limit = self.process().nofile;
        let fds = &mut self.tables[self.tasks[self.current].fd_table];
        let root = match self.files.mount_context(fds, fd)?.phase {
            Phase::Created(root) => root,
            Phase::Configure => return Err(EINVAL),
            Phase::Mounted(_) => return Err(BUSY),
        };
        self.files.check_install(fds, limit)?;
        self.fs.set_tmpfs_flags(root, options, MS_ATIME)?;
        self.fs.retain(root)?;
        let new = match self
            .files
            .install(fds, limit, Target::File(root), O_PATH, flags != 0)
        {
            Ok(fd) => fd,
            Err(error) => {
                self.fs.release(root)?;
                return Err(error);
            }
        };
        self.files.mount_context_mut(fds, fd)?.phase = Phase::Mounted(root);
        Ok(new as usize)
    }

    fn mount_api_path(
        &self,
        dirfd: i32,
        address: usize,
        empty: bool,
        follow: bool,
    ) -> Result<vfs::Node> {
        let mut path = [0; 4096];
        let n = self.cstr(address, &mut path)?;
        let path = &path[..n];
        let base = self.at(dirfd, path)?;
        if empty && path.is_empty() {
            return Ok(base);
        }
        self.fs.lookup(base, path, follow)
    }

    fn move_mount(&mut self, a: [usize; 6]) -> Result<usize> {
        let flags = a[4] as u32;
        if flags & !(FROM_EMPTY | TO_EMPTY | TO_SYMLINKS) != 0 || flags & FROM_EMPTY == 0 {
            return Err(EINVAL);
        }
        let mut from = [0; 2];
        if self.cstr(a[1], &mut from)? != 0 {
            return Err(EINVAL);
        }
        let Target::File(root) = self.fd_target(a[0] as i32)? else {
            return Err(EINVAL);
        };
        let covered = self.mount_api_path(
            a[2] as i32,
            a[3],
            flags & TO_EMPTY != 0,
            flags & TO_SYMLINKS != 0,
        )?;
        if self
            .mounts
            .pts
            .is_some_and(|pts| self.fs.directory_within(pts, covered))
        {
            return Err(BUSY);
        }
        let parent = self.fs.mount_identity(covered, self.mounts.pts()).id;
        self.fs.attach_tmpfs(root, covered)?;
        if self.mounts.is_shared(parent) {
            self.mounts
                .set_shared(self.fs.mount_identity(root, self.mounts.pts()).id, true);
        }
        self.mounts.changed();
        Ok(0)
    }

    fn mount_setattr(&mut self, a: [usize; 6]) -> Result<usize> {
        let flags = a[2] as u32;
        if flags & !(AT_EMPTY_PATH | AT_RECURSIVE | AT_SYMLINK_NOFOLLOW) != 0 || a[4] != 32 {
            return Err(EINVAL);
        }
        let mut bytes = [0; 32];
        self.copyin(a[3], &mut bytes)?;
        let [set, clear, propagation, _] = [0, 8, 16, 24]
            .map(|offset| u64::from_le_bytes(bytes[offset..offset + 8].try_into().unwrap()));
        if propagation != 0 {
            if set | clear != 0 || propagation & !(super::propagation::TYPES as u64) != 0 {
                return Err(EINVAL);
            }
            let root = self.mount_api_path(
                a[0] as i32,
                a[1],
                flags & AT_EMPTY_PATH != 0,
                flags & AT_SYMLINK_NOFOLLOW == 0,
            )?;
            let recursive = if flags & AT_RECURSIVE != 0 {
                super::propagation::REC
            } else {
                0
            };
            return self
                .mounts
                .propagation(&self.fs, root, propagation as usize | recursive);
        }
        if (set | clear) & !SUPPORTED_ATTR != 0 {
            return Err(EINVAL);
        }
        let mut set_flags = attrs_to_flags(set);
        let mut clear_flags = attrs_to_flags(clear);
        match clear & ATTR_ATIME {
            0 if set & ATTR_ATIME == 0 => {}
            ATTR_ATIME => {
                set_flags |= atime_flags(set)?;
                clear_flags |= MS_ATIME;
            }
            _ => return Err(EINVAL),
        }
        let root = self.mount_api_path(
            a[0] as i32,
            a[1],
            flags & AT_EMPTY_PATH != 0,
            flags & AT_SYMLINK_NOFOLLOW == 0,
        )?;
        if flags & AT_RECURSIVE != 0
            && (self.fs.tmpfs_has_submounts(root)
                || self
                    .mounts
                    .pts
                    .is_some_and(|pts| self.fs.directory_within(pts, root)))
        {
            return Err(EOPNOTSUPP);
        }
        if set_flags & tmpfs::MS_RDONLY != 0 && self.files.has_tmpfs_writers(&self.fs, root) {
            return Err(BUSY);
        }
        self.fs.set_tmpfs_flags(root, set_flags, clear_flags)?;
        if (set | clear) != 0 && !self.fs.on_detached_tmpfs(root) {
            self.mounts.changed();
        }
        Ok(0)
    }
}
