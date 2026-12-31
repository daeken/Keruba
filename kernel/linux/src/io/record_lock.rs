//! LP64 Linux flock ABI. Traditional process locks are shared by fcntl
//! on arm64 and x86-64.
use super::{EAGAIN, EBADF, EINVAL, Kernel, O_PATH, RETRY, Target, vfs};
use keruba_linux::fd::{FileRange, RecordKind};
use vfs::Result;

const GETLK: i32 = 5;
const SETLKW: i32 = 7;
const READ_LOCK: i16 = 0;
const WRITE_LOCK: i16 = 1;
const UNLOCK: i16 = 2;
const SIZE: usize = 32;

impl Kernel<'_> {
    pub(super) fn record_fcntl(&mut self, handle: i32, command: i32, arg: usize) -> Result<usize> {
        let mut lock = [0; SIZE];
        let fds = &self.task().fds;
        if self.files.getfl(fds, handle)? & O_PATH != 0 {
            return Err(EBADF);
        }
        let Target::File(node) = self.files.target(fds, handle)? else {
            return Err(EBADF);
        };
        let info = self.fs.stat(node)?;
        if info.mode & vfs::S_IFMT != vfs::S_IFREG {
            return Err(EBADF);
        }
        self.copyin(arg, &mut lock)?;
        let kind = match i16::from_le_bytes(lock[..2].try_into().unwrap()) {
            READ_LOCK => Some(RecordKind::Read),
            WRITE_LOCK => Some(RecordKind::Write),
            UNLOCK => None,
            _ => return Err(EINVAL),
        };
        let base = match i16::from_le_bytes(lock[2..4].try_into().unwrap()) {
            0 => 0,
            1 => self.files.offset(fds, handle)?,
            2 => info.size,
            _ => return Err(EINVAL),
        };
        let start = i64::from_le_bytes(lock[8..16].try_into().unwrap());
        let length = i64::from_le_bytes(lock[16..24].try_into().unwrap());
        let range = FileRange::from_relative(base, start, length)?;
        if command == GETLK {
            self.check_write(arg, SIZE)?;
            if let Some(blocker) =
                self.files
                    .get_record_lock(fds, handle, kind.ok_or(EINVAL)?, range)?
            {
                let kind = match blocker.kind {
                    RecordKind::Read => READ_LOCK,
                    RecordKind::Write => WRITE_LOCK,
                };
                lock[..2].copy_from_slice(&kind.to_le_bytes());
                lock[2..4].copy_from_slice(&0i16.to_le_bytes());
                lock[8..16].copy_from_slice(&blocker.range.start().to_le_bytes());
                lock[16..24].copy_from_slice(&blocker.range.length().to_le_bytes());
                lock[24..28].copy_from_slice(&blocker.pid.to_le_bytes());
            } else {
                lock[..2].copy_from_slice(&UNLOCK.to_le_bytes());
            }
            self.copyout(arg, &lock)?;
            return Ok(0);
        }
        match self
            .files
            .set_record_lock(&self.tasks[self.current].fds, handle, kind, range)
        {
            Err(EAGAIN) if command == SETLKW => Err(RETRY),
            result => result.map(|_| 0),
        }
    }
}
