//! Native LP64 alternate signal-stack layout and registration rules.

use super::{EINVAL, Result, get32, get64, put32, put64};

pub const STACK_BYTES: usize = 24;
pub(super) const SS_ONSTACK: u32 = 1;
pub(super) const SS_DISABLE: u32 = 2;
pub(super) const SS_AUTODISARM: u32 = 1 << 31;
#[cfg(keruba_x86)]
const MINSIGSTKSZ: usize = 2048;
#[cfg(not(keruba_x86))]
const MINSIGSTKSZ: usize = 5120;
pub(super) const EPERM: i32 = 1;
const ENOMEM: i32 = 12;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SignalStack {
    pub sp: usize,
    pub flags: u32,
    pub size: usize,
}

impl SignalStack {
    pub const DISABLED: Self = Self {
        sp: 0,
        flags: SS_DISABLE,
        size: 0,
    };

    pub fn decode(bytes: &[u8; STACK_BYTES]) -> Self {
        Self {
            sp: get64(bytes, 0) as usize,
            flags: get32(bytes, 8),
            size: get64(bytes, 16) as usize,
        }
    }

    pub fn encode(self) -> [u8; STACK_BYTES] {
        let mut bytes = [0; STACK_BYTES];
        put64(&mut bytes, 0, self.sp as u64);
        put32(&mut bytes, 8, self.flags);
        put64(&mut bytes, 16, self.size as u64);
        bytes
    }

    pub(super) fn contains(self, sp: usize) -> bool {
        sp > self.sp && sp - self.sp <= self.size
    }

    pub(super) fn autodisarm(self) -> bool {
        self.flags & SS_AUTODISARM != 0
    }

    pub(super) fn on_stack(self, sp: usize) -> bool {
        !self.autodisarm() && self.contains(sp)
    }

    pub fn status(self, sp: usize) -> Self {
        let mode = if self.size == 0 {
            SS_DISABLE
        } else if self.on_stack(sp) {
            SS_ONSTACK
        } else {
            0
        };
        Self {
            flags: mode | (self.flags & SS_AUTODISARM),
            ..self
        }
    }

    pub(super) fn replace(self, new: Self, sp: usize) -> Result<Self> {
        if self.on_stack(sp) {
            return Err(EPERM);
        }
        match new.flags & !SS_AUTODISARM {
            SS_DISABLE => Ok(Self {
                sp: 0,
                size: 0,
                ..new
            }),
            0 | SS_ONSTACK if new.size < MINSIGSTKSZ => Err(ENOMEM),
            0 | SS_ONSTACK => Ok(new),
            _ => Err(EINVAL),
        }
    }
}
