//! POSIX thread policy calls. All tasks run under the normal policy.
//! Its fixed sched_priority is independent of the task's nice weight.
use super::{EINVAL, EOPNOTSUPP, ESRCH, Kernel};

const OTHER: i32 = 0;
const FIFO: i32 = 1;
const RR: i32 = 2;
const BATCH: i32 = 3;
const IDLE: i32 = 5;
const DEADLINE: i32 = 6;
const EXT: i32 = 7;
const RESET_ON_FORK: i32 = 0x4000_0000;

// The Linux priority-range queries describe the ABI.
// These limits are independent of which policies the kernel implements.
fn bounds(policy: i32) -> Result<(i32, i32), i32> {
    match policy {
        OTHER | BATCH | IDLE | DEADLINE | EXT => Ok((0, 0)),
        FIFO | RR => Ok((1, 99)),
        _ => Err(EINVAL),
    }
}

impl Kernel<'_> {
    pub(super) fn scheduling(&mut self, num: usize, a: [usize; 6]) -> Result<usize, i32> {
        let id = a[0] as i32;
        if num == 125 || num == 126 {
            let (low, high) = bounds(id)?;
            return Ok((if num == 125 { high } else { low }) as usize);
        }

        let policy = if num == 119 { a[1] as i32 } else { OTHER };
        let addr = if num == 119 { a[2] } else { a[1] };
        if id < 0 || policy < 0 || (num != 120 && addr == 0) {
            return Err(EINVAL);
        }
        // Linux copies the setter's parameter before looking up the TID.
        // For getters the TID lookup precedes the four-byte output write.
        let mut bytes = [0; 4];
        if num == 118 || num == 119 {
            self.copyin(addr, &mut bytes)?;
        }
        if id != 0 && self.find_tid(id).is_none() {
            return Err(ESRCH);
        }
        match num {
            120 => return Ok(OTHER as usize),
            121 => {
                self.copyout(addr, &0i32.to_le_bytes())?;
                return Ok(0);
            }
            _ => {}
        }
        validate(policy, i32::from_le_bytes(bytes))
    }
}

fn validate(policy: i32, priority: i32) -> Result<usize, i32> {
    let class = policy & !RESET_ON_FORK;
    let (min, max) = bounds(class)?;
    if !(min..=max).contains(&priority) || class == DEADLINE {
        return Err(EINVAL);
    }
    if policy != OTHER {
        return Err(EOPNOTSUPP);
    }
    // Setting SCHED_OTHER/0 neither renices the target nor resets
    // its accumulated credit. There is no policy transition to make.
    Ok(0)
}

#[test]
fn only_normal_updates_with_zero_priority_are_supported() {
    for policy in [
        OTHER,
        FIFO,
        RR,
        BATCH,
        IDLE,
        DEADLINE,
        EXT,
        4,
        -1,
        RESET_ON_FORK,
    ] {
        for priority in [i32::MIN, -1, 0, 1, 99, 100, i32::MAX] {
            assert_eq!(
                validate(policy, priority).is_ok(),
                policy == OTHER && priority == 0
            );
        }
    }
}

#[cfg(all(test, not(any(feature = "disk", keruba_network))))]
mod tests {
    use super::*;
    use crate::test_support::{USER, kernel, syscall};
    use keruba_linux::layout::PAGE;

    const SET: (usize, usize) = (118, 142);
    const SET_POLICY: (usize, usize) = (119, 144);
    const GET_POLICY: (usize, usize) = (120, 145);
    const GET: (usize, usize) = (121, 143);

    #[test]
    fn normal_policy_get_and_set_do_not_change_nice() {
        let mut arena = [0; PAGE];
        let mut k = kernel(&mut arena);
        let target = k.task().tid as usize;
        assert_eq!(syscall(&mut k, (140, 141), [0, target, 8, 0, 0, 0]), Ok(0));
        k.copyout(USER, &[0xaa; 8]).unwrap();
        for tid in [0, target] {
            assert_eq!(syscall(&mut k, GET_POLICY, [tid, 0, 0, 0, 0, 0]), Ok(0));
            assert_eq!(syscall(&mut k, GET, [tid, USER + 1, 0, 0, 0, 0]), Ok(0));
            let mut bytes = [0; 8];
            k.copyin(USER, &mut bytes).unwrap();
            assert_eq!(bytes, [0xaa, 0, 0, 0, 0, 0xaa, 0xaa, 0xaa]);
            assert_eq!(syscall(&mut k, SET, [tid, USER + 1, 0, 0, 0, 0]), Ok(0));
            assert_eq!(
                syscall(&mut k, SET_POLICY, [tid, 0, USER + 1, 0, 0, 0]),
                Ok(0)
            );
            assert_eq!(syscall(&mut k, (141, 140), [0, tid, 0, 0, 0, 0]), Ok(12));
        }
    }

    #[test]
    fn bad_arguments_and_missing_threads_follow_linux_precedence() {
        let mut arena = [0; PAGE];
        let mut k = kernel(&mut arena);
        let gone = i32::MAX as usize;
        let bad = USER + PAGE;
        for (call, a, b, c, error) in [
            (GET_POLICY, usize::MAX, 0, 0, EINVAL),
            (GET_POLICY, gone, 0, 0, ESRCH),
            (GET, 0, 0, 0, EINVAL),
            (GET, gone, 0, 0, EINVAL),
            (GET, gone, bad, 0, ESRCH),
            (GET, 0, bad, 0, 14),
            (SET, gone, bad, 0, 14),
            (SET, gone, USER, 0, ESRCH),
            (SET, 0, 0, 0, EINVAL),
            (SET_POLICY, 0, usize::MAX, bad, EINVAL),
            (SET_POLICY, 0, 0, 0, EINVAL),
            (SET_POLICY, gone, 4, bad, 14),
            (SET_POLICY, gone, 4, USER, ESRCH),
            (SET_POLICY, 0, 4, USER, EINVAL),
        ] {
            assert_eq!(syscall(&mut k, call, [a, b, c, 0, 0, 0]), Err(error));
        }
    }

    #[test]
    fn priority_limits_and_unsupported_class_changes_are_distinct() {
        let mut arena = [0; PAGE];
        let mut k = kernel(&mut arena);
        for policy in [
            OTHER,
            FIFO,
            RR,
            BATCH,
            IDLE,
            DEADLINE,
            EXT,
            4,
            -1,
            RESET_ON_FORK,
        ] {
            let expected = match policy {
                FIFO | RR => Ok((1, 99)),
                OTHER | BATCH | IDLE | DEADLINE | EXT => Ok((0, 0)),
                _ => Err(EINVAL),
            };
            let args = [policy as usize, 0, 0, 0, 0, 0];
            assert_eq!(syscall(&mut k, (126, 147), args), expected.map(|v| v.0));
            assert_eq!(syscall(&mut k, (125, 146), args), expected.map(|v| v.1));
        }
        for (policy, prio, error) in [
            (OTHER, 1i32, EINVAL),
            (OTHER, -1, EINVAL),
            (FIFO, 0, EINVAL),
            (FIFO, 1, EOPNOTSUPP),
            (RR, 99, EOPNOTSUPP),
            (RR, 100, EINVAL),
            (RESET_ON_FORK, 0, EOPNOTSUPP),
            (IDLE, 0, EOPNOTSUPP),
            (BATCH, 0, EOPNOTSUPP),
            (DEADLINE, 0, EINVAL),
            (EXT, 0, EOPNOTSUPP),
        ] {
            k.copyout(USER, &prio.to_le_bytes()).unwrap();
            assert_eq!(
                syscall(&mut k, SET_POLICY, [0, policy as usize, USER, 0, 0, 0]),
                Err(error)
            );
            assert_eq!(syscall(&mut k, GET_POLICY, [0; 6]), Ok(0));
        }
    }
}
