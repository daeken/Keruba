//! The LP64 Linux flock ABI for process and open-file-description locks.
use super::{EAGAIN, EBADF, EINVAL, Kernel, O_PATH, RETRY, Target, vfs};
use keruba_linux::fd::{FileRange, RecordKind, RecordScope};
use vfs::Result;

const GETLK: i32 = 5;
const SETLKW: i32 = 7;
const OFD_GETLK: i32 = 36;
const OFD_SETLK: i32 = 37;
const OFD_SETLKW: i32 = 38;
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
        let scope = match command {
            OFD_GETLK | OFD_SETLK | OFD_SETLKW => {
                if lock[24..28] != [0; 4] {
                    return Err(EINVAL);
                }
                RecordScope::OpenDescription
            }
            _ => RecordScope::Process,
        };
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
        if matches!(command, GETLK | OFD_GETLK) {
            self.check_write(arg, SIZE)?;
            if let Some(blocker) =
                self.files
                    .get_record_lock_for(fds, handle, scope, kind.ok_or(EINVAL)?, range)?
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
        match self.files.set_record_lock_for(
            &self.tasks[self.current].fds,
            handle,
            scope,
            kind,
            range,
        ) {
            Err(EAGAIN) if matches!(command, SETLKW | OFD_SETLKW) => Err(RETRY),
            result => result.map(|_| 0),
        }
    }
}

#[cfg(all(test, not(any(feature = "disk", keruba_network))))]
mod tests {
    use super::*;
    use crate::{
        Registers, State, TASKS, Task, Tick, Tty, Uart, io, memory, mount, net, scheduler, system,
    };
    use keruba_linux::{fd::Files, layout::PAGE, vfs::Vfs};

    const USER: usize = 0x1800_0000;

    fn kernel(arena: &mut [u8]) -> Kernel<'_> {
        let mut memory = memory::test_bank();
        let mut space = memory.space().unwrap();
        memory
            .map(&mut space, USER, USER + PAGE, memory::Perm::Write, &[])
            .unwrap();
        memory.activate(&space);
        let mut tasks = [const { Task::empty() }; TASKS];
        tasks[0] = Task {
            state: State::Live,
            pid: 1,
            context: Some(memory.bind(space, Registers::default())),
            ..Task::empty()
        };
        tasks[0].fds.set_record_owner(1);
        Kernel {
            memory,
            cpus: 1,
            stats: scheduler::Stats::new(memory::nanos()),
            audit: false,
            net: net::Offline,
            uart: Uart,
            tick: Tick,
            tty: Tty::serial(),
            tx: io::SerialTx::new(),
            fs: Vfs::new(arena),
            files: Files::new(),
            mounts: mount::Mounts::default(),
            tasks,
            current: 0,
            next_pid: 2,
            realtime_offset: 0,
            load: system::LoadAverage::new(memory::nanos()),
            hostname: system::INITIAL_HOSTNAME,
        }
    }

    fn fcntl(kernel: &mut Kernel<'_>, fd: i32, cmd: usize) -> Result<usize> {
        let args = [fd as usize, cmd, USER, 0, 0, 0];
        #[cfg(keruba_x86)]
        return kernel.dispatch_x86(72, args);
        #[cfg(not(keruba_x86))]
        kernel.dispatch(25, args)
    }

    #[test]
    fn ofd_fcntl_validates_pid_reports_conflicts_and_retries_blocking_lock() {
        let mut arena = [0; PAGE];
        let mut kernel = kernel(&mut arena);
        let node = kernel
            .fs
            .open(
                vfs::ROOT,
                b"file",
                vfs::OpenOptions {
                    read: true,
                    write: true,
                    create: true,
                    mode: 0o600,
                    ..vfs::OpenOptions::default()
                },
            )
            .unwrap();
        kernel.fs.retain(node).unwrap();
        let fds = &mut kernel.tasks[0].fds;
        let held = kernel
            .files
            .install(fds, Target::File(node), 2, false)
            .unwrap();
        let other = kernel
            .files
            .install(fds, Target::File(node), 2, false)
            .unwrap();

        let mut lock = [0; SIZE];
        lock[..2].copy_from_slice(&WRITE_LOCK.to_le_bytes());
        lock[8..16].copy_from_slice(&10i64.to_le_bytes());
        lock[16..24].copy_from_slice(&4i64.to_le_bytes());
        lock[24..28].copy_from_slice(&1i32.to_le_bytes());
        kernel.copyout(USER, &lock).unwrap();
        for cmd in 36..=38 {
            assert_eq!(fcntl(&mut kernel, held, cmd), Err(EINVAL));
        }

        lock[24..28].fill(0);
        kernel.copyout(USER, &lock).unwrap();
        assert_eq!(fcntl(&mut kernel, held, 37), Ok(0));
        assert_eq!(fcntl(&mut kernel, other, 37), Err(EAGAIN));
        assert_eq!(fcntl(&mut kernel, other, 38), Err(RETRY));
        for cmd in [5, 36] {
            let mut conflict = [0; SIZE];
            kernel.copyout(USER, &conflict).unwrap();
            assert_eq!(fcntl(&mut kernel, other, cmd), Ok(0));
            kernel.copyin(USER, &mut conflict).unwrap();
            assert_eq!(&conflict[..24], &lock[..24]);
            assert_eq!(&conflict[24..28], &(-1i32).to_le_bytes());
        }

        lock[..2].copy_from_slice(&UNLOCK.to_le_bytes());
        kernel.copyout(USER, &lock).unwrap();
        assert_eq!(fcntl(&mut kernel, held, 37), Ok(0));
        lock[..2].copy_from_slice(&WRITE_LOCK.to_le_bytes());
        kernel.copyout(USER, &lock).unwrap();
        assert_eq!(fcntl(&mut kernel, other, 38), Ok(0));
    }
}
