//! Process limits shared by siblings and copied by fork and vfork.
//! The loaded stack is an eager mapping. Updates affect the next exec
//! without unmapping pages below the current userspace stack pointer.
use super::{EINVAL, EOPNOTSUPP, EPERM, ESRCH, Kernel, State, read_u64};
use crate::exec;
#[cfg(not(feature = "disk"))]
use keruba_linux::layout;

const EFAULT: i32 = 14;
const RLIMIT_STACK: u32 = 3;
const RLIMIT_NOFILE: u32 = 7;

#[derive(Clone, Copy)]
pub(crate) struct StackLimit {
    soft: usize,
    hard: usize,
}

impl StackLimit {
    pub const INITIAL: Self = Self {
        soft: exec::STACK_SIZE,
        hard: exec::STACK_SIZE,
    };

    pub fn bytes(self) -> usize {
        self.soft
    }

    fn pair(self) -> (u64, u64) {
        (self.soft as u64, self.hard as u64)
    }

    fn changed(self, soft: u64, hard: u64, caps: super::caps::Caps) -> Result<Self, i32> {
        if soft > hard {
            return Err(EINVAL);
        }
        if hard > exec::STACK_SIZE as u64 {
            return Err(EPERM);
        }
        if hard > self.hard as u64 {
            caps.require(super::caps::SYS_RESOURCE)?;
        }
        Ok(Self {
            soft: soft as usize,
            hard: hard as usize,
        })
    }
}

#[cfg(feature = "disk")]
const FILE_SIZE_LIMIT: u64 = keruba_linux::ext4::MAX_FILE_BYTES;
#[cfg(not(feature = "disk"))]
const FILE_SIZE_LIMIT: u64 = layout::MAX_ARCHIVE as u64;

impl Kernel<'_> {
    pub(super) fn getrlimit(&mut self, resource: u32, out: usize) -> Result<usize, i32> {
        if out == 0 {
            return Err(EFAULT);
        }
        self.prlimit(0, resource, 0, out)
    }

    pub(super) fn setrlimit(&mut self, resource: u32, set: usize) -> Result<usize, i32> {
        if set == 0 {
            return Err(EFAULT);
        }
        self.prlimit(0, resource, set, 0)
    }

    // The original leader slot is reserved until wait. If that thread
    // exited first, its siblings still share the one live descriptor table.
    // On final exit the process keeps only the values, never a table key.
    fn descriptor_limit(&mut self, target: usize) -> &mut keruba_linux::fd::FileLimit {
        let task = &self.tasks[target];
        let active = match task.state {
            State::LeaderExited(_) => self
                .tasks
                .iter()
                .find(|peer| peer.group == task.group && peer.active())
                .expect("departed leader has a live peer"),
            State::Zombie(_) => {
                return self.processes[task.group]
                    .exited_nofile
                    .as_mut()
                    .expect("zombie has released its last descriptor table");
            }
            _ => task,
        };
        &mut self.tables[active.fd_table].limit
    }

    pub(super) fn prlimit(
        &mut self,
        pid: i32,
        resource: u32,
        set: usize,
        out: usize,
    ) -> Result<usize, i32> {
        let task = if pid == 0 {
            self.current
        } else {
            self.tasks
                .iter()
                .position(|task| task.state != State::Free && task.tid == pid)
                .ok_or(ESRCH)?
        };
        let group = self.tasks[task].group;
        let previous = if resource == RLIMIT_STACK {
            self.processes[group].stack_limit.pair()
        } else if resource == RLIMIT_NOFILE {
            self.descriptor_limit(task).pair()
        } else {
            let fixed = fixed_limit(resource)?;
            (fixed, fixed)
        };
        if set != 0 {
            let mut bytes = [0; 16];
            self.copyin(set, &mut bytes)?;
            let requested = (read_u64(&bytes[..8]), read_u64(&bytes[8..]));
            if requested.0 > requested.1 {
                return Err(EINVAL);
            }
            if resource == RLIMIT_STACK {
                self.processes[group].stack_limit = self.processes[group].stack_limit.changed(
                    requested.0,
                    requested.1,
                    self.task().caps,
                )?;
            } else if resource == RLIMIT_NOFILE {
                if requested.1 > previous.1 {
                    self.task().caps.require(super::caps::SYS_RESOURCE)?;
                }
                self.descriptor_limit(task).set(requested.0, requested.1)?;
            } else if requested != previous {
                return Err(EPERM);
            }
        }
        if out != 0 {
            let mut bytes = [0; 16];
            bytes[..8].copy_from_slice(&previous.0.to_le_bytes());
            bytes[8..].copy_from_slice(&previous.1.to_le_bytes());
            self.copyout(out, &bytes)?;
        }
        Ok(0)
    }
}

fn fixed_limit(resource: u32) -> Result<u64, i32> {
    match resource {
        1 => Ok(FILE_SIZE_LIMIT), // RLIMIT_FSIZE, fixed storage ceiling
        // No separate data segment quota. The address space, heap
        // layout and frame pool still constrain brk and mmap.
        2 => Ok(u64::MAX),            // RLIMIT_DATA
        4 => Ok(0),                   // RLIMIT_CORE, no core dump backend
        6 => Ok(crate::TASKS as u64), // RLIMIT_NPROC, single guest UID
        8 => Ok(0),                   // RLIMIT_MEMLOCK, no mlock backend
        // Sparse reservations consume virtual addresses without consuming
        // private frames. This ceiling is the end of the user VA window.
        9 => Ok(crate::memory::USER_LIMIT as u64), // RLIMIT_AS
        13 => Ok(0), // RLIMIT_NICE, only CAP_SYS_NICE may raise priority
        14 => Ok(0), // RLIMIT_RTPRIO, no real-time classes
        0..16 => Err(EOPNOTSUPP),
        _ => Err(EINVAL),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_limits_report_supported_bounds_and_refuse_unenforced_limits() {
        assert_eq!(fixed_limit(2), Ok(u64::MAX));
        assert_eq!(fixed_limit(4), Ok(0));
        assert_eq!(fixed_limit(8), Ok(0));
        assert_eq!(fixed_limit(1), Ok(FILE_SIZE_LIMIT));
        assert_eq!(fixed_limit(9), Ok(crate::memory::USER_LIMIT as u64));
        assert_eq!(fixed_limit(13), Ok(0));
        assert_eq!(fixed_limit(14), Ok(0));
        assert_eq!(fixed_limit(15), Err(EOPNOTSUPP));
        assert_eq!(fixed_limit(16), Err(EINVAL));
    }
}
