use crate::{Kernel, State};
use core::num::IntErrorKind;
use keruba_linux::vfs::Result;

const EACCES: i32 = 13;
const EINVAL: i32 = 22;
const ERANGE: i32 = 34;
const ESRCH: i32 = 3;
const MAX_INPUT: usize = 12;

/// The task's requested OOM adjustment and its last privileged adjustment.
#[derive(Clone, Copy)]
pub struct OomScoreAdj {
    score: i16,
    minimum: i16,
}

impl OomScoreAdj {
    pub const ZERO: Self = Self {
        score: 0,
        minimum: 0,
    };

    pub fn value(self) -> i16 {
        self.score
    }

    fn write(&mut self, input: &[u8], privileged: bool) -> Result<usize> {
        let count = input.len().min(MAX_INPUT);
        let input = &input[..count];
        let end = input.iter().position(|&byte| byte == 0).unwrap_or(count);
        let text = core::str::from_utf8(&input[..end]).map_err(|_| EINVAL)?;
        let text = text.trim_matches(|ch| matches!(ch, ' ' | '\t'..='\r'));
        let negative = text.starts_with('-');
        let digits = text.strip_prefix(['+', '-']).unwrap_or(text);
        let (digits, radix) = if let Some(hex) = digits
            .strip_prefix("0x")
            .or_else(|| digits.strip_prefix("0X"))
        {
            (hex, 16)
        } else if digits.starts_with('0') {
            (digits, 8)
        } else {
            (digits, 10)
        };
        if digits.starts_with('+') {
            return Err(EINVAL);
        }
        let magnitude = u32::from_str_radix(digits, radix).map_err(|err| match err.kind() {
            IntErrorKind::PosOverflow => ERANGE,
            _ => EINVAL,
        })?;
        if magnitude > i32::MAX as u32 + u32::from(negative) {
            return Err(ERANGE);
        }
        if magnitude > 1000 {
            return Err(EINVAL);
        }
        let value = if negative {
            -(magnitude as i16)
        } else {
            magnitude as i16
        };
        if value < self.minimum && !privileged {
            return Err(EACCES);
        }
        if privileged {
            self.minimum = value;
        }
        self.score = value;
        Ok(count)
    }
}

impl Kernel<'_> {
    pub(crate) fn write_oom_score_adj(&mut self, task: usize, input: &[u8]) -> Result<usize> {
        let privileged = self.task().caps.has(crate::system::caps::SYS_RESOURCE);
        let target = &mut self.tasks[task];
        if target.state == State::Free {
            return Err(ESRCH);
        }
        self.processes[target.group]
            .oom_score_adj
            .write(input, privileged)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_accepts_both_bounds_and_keeps_the_score_on_errors() {
        let mut adjustment = OomScoreAdj::ZERO;
        assert_eq!(adjustment.value(), 0);
        assert_eq!(adjustment.write(b"  -1000\n", true), Ok(8));
        assert_eq!(adjustment.value(), -1000);
        assert_eq!(adjustment.write(b"+0x3e8\n", true), Ok(7));
        assert_eq!(adjustment.value(), 1000);
        for input in [
            b"1001".as_slice(),
            b"-1001",
            b"",
            b"--5",
            b"0x+10",
            b"1 x",
            b"018",
        ] {
            assert_eq!(adjustment.write(input, true), Err(EINVAL));
            assert_eq!(adjustment.value(), 1000);
        }
        assert_eq!(adjustment.write(b"2147483648", true), Err(ERANGE));
        assert_eq!(adjustment.write(b"-2147483648", true), Err(EINVAL));
        assert_eq!(adjustment.write(b"01440", true), Ok(5));
        assert_eq!(adjustment.value(), 800);
    }

    #[test]
    fn child_inherits_score_and_floor_as_independent_state() {
        let mut parent = OomScoreAdj::ZERO;
        assert_eq!(parent.write(b"-250", false), Err(EACCES));
        parent.write(b"-250", true).unwrap();
        let mut child = parent;
        assert_eq!(child.value(), -250);
        assert_eq!(child.write(b"-251", false), Err(EACCES));
        child.write(b"100", false).unwrap();
        child.write(b"-250", false).unwrap();
        child.write(b"-1000", true).unwrap();
        assert_eq!(parent.value(), -250);
        assert_eq!(parent.write(b"-251", false), Err(EACCES));
    }
}
