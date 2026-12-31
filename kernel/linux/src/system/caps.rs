//! Capability sets for Keruba's single guest UID. The initial bounding
//! set contains only operations subject to a kernel check in this profile.
//! File capabilities, UID transitions and alternate securebits are absent.
use super::{EINVAL, EPERM, ESRCH, Kernel};

pub(crate) const CHOWN: u64 = 1 << 0;
pub(crate) const FOWNER: u64 = 1 << 3;
pub(crate) const SETGID: u64 = 1 << 6;
const SETPCAP: u64 = 1 << 8;
pub(crate) const SYS_ADMIN: u64 = 1 << 21;
pub(crate) const SYS_BOOT: u64 = 1 << 22;
pub(crate) const SYS_NICE: u64 = 1 << 23;
pub(crate) const SYS_RESOURCE: u64 = 1 << 24;
pub(crate) const SYS_TIME: u64 = 1 << 25;
const SUPPORTED: u64 =
    CHOWN | FOWNER | SETGID | SETPCAP | SYS_ADMIN | SYS_BOOT | SYS_NICE | SYS_RESOURCE | SYS_TIME;
pub(crate) const LAST: usize = 40;
const V1: u32 = 0x1998_0330;
const V2: u32 = 0x2007_1026;
const V3: u32 = 0x2008_0522;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Caps {
    pub effective: u64,
    pub permitted: u64,
    pub inheritable: u64,
    pub bounding: u64,
    pub ambient: u64,
    pub no_new_privs: bool,
}

fn bit(n: usize) -> Result<u64, i32> {
    if n > LAST {
        return Err(EINVAL);
    }
    Ok(1 << n)
}

impl Caps {
    pub const INIT: Self = Self {
        effective: SUPPORTED,
        permitted: SUPPORTED,
        inheritable: 0,
        bounding: SUPPORTED,
        ambient: 0,
        no_new_privs: false,
    };
    pub fn has(self, mask: u64) -> bool {
        self.effective & mask == mask
    }
    pub fn require(self, mask: u64) -> Result<(), i32> {
        if self.has(mask) { Ok(()) } else { Err(EPERM) }
    }

    // UID 0 exec of an ordinary executable. There is no file capability
    // metadata or set-ID transition in this personality.
    pub fn exec(&mut self) {
        let mut granted = self.bounding | self.inheritable;
        if self.no_new_privs {
            granted &= self.permitted;
        }
        self.permitted = granted;
        self.effective = granted;
        self.ambient &= self.inheritable & self.permitted;
    }

    fn update(&mut self, [effective, permitted, inheritable]: [u64; 3]) -> Result<(), i32> {
        let additions = inheritable & !self.inheritable;
        if effective & !permitted != 0
            || permitted & !self.permitted != 0
            || additions & !self.bounding != 0
            || (!self.has(SETPCAP) && additions & !self.permitted != 0)
        {
            return Err(EPERM);
        }
        self.effective = effective;
        self.permitted = permitted;
        self.inheritable = inheritable;
        self.ambient &= permitted & inheritable;
        Ok(())
    }

    fn prctl(&mut self, [option, arg, cap, fourth, fifth, _]: [usize; 6]) -> Result<usize, i32> {
        match option as i32 {
            23 => Ok(usize::from(self.bounding & bit(arg)? != 0)), // PR_CAPBSET_READ
            24 => {
                // PR_CAPBSET_DROP
                let drop = bit(arg)?;
                self.require(SETPCAP)?;
                self.bounding &= !drop;
                Ok(0)
            }
            27 => Ok(0), // PR_GET_SECUREBITS
            28 if arg == 0 => {
                self.require(SETPCAP)?;
                Ok(0)
            }
            38 if (arg, cap, fourth, fifth) == (1, 0, 0, 0) => {
                self.no_new_privs = true;
                Ok(0)
            }
            39 if (arg, cap, fourth, fifth) == (0, 0, 0, 0) => Ok(usize::from(self.no_new_privs)),
            47 if fourth == 0 && fifth == 0 => {
                let mask = bit(cap)?;
                match arg {
                    1 => Ok(usize::from(self.ambient & mask != 0)),
                    2 => {
                        if self.permitted & self.inheritable & mask == 0 {
                            return Err(EPERM);
                        }
                        self.ambient |= mask;
                        Ok(0)
                    }
                    3 => {
                        self.ambient &= !mask;
                        Ok(0)
                    }
                    4 if cap == 0 => {
                        self.ambient = 0;
                        Ok(0)
                    }
                    _ => Err(EINVAL),
                }
            }
            _ => Err(EINVAL),
        }
    }

    fn encode(self) -> [u8; 24] {
        let mut bytes = [0; 24];
        for (i, mask) in [self.effective, self.permitted, self.inheritable]
            .into_iter()
            .enumerate()
        {
            let raw = mask.to_le_bytes();
            let p = 4 * i;
            bytes[p..p + 4].copy_from_slice(&raw[..4]);
            bytes[p + 12..p + 16].copy_from_slice(&raw[4..]);
        }
        bytes
    }
}

fn decode(bytes: [u8; 24]) -> [u64; 3] {
    let mut masks = [0; 3];
    for (i, mask) in masks.iter_mut().enumerate() {
        let p = 4 * i;
        let mut raw = [0; 8];
        raw[..4].copy_from_slice(&bytes[p..p + 4]);
        raw[4..].copy_from_slice(&bytes[p + 12..p + 16]);
        *mask = u64::from_le_bytes(raw);
    }
    masks
}

impl Kernel<'_> {
    pub(super) fn capability_call(&mut self, num: usize, a: [usize; 6]) -> Result<usize, i32> {
        if num == 167 {
            return self.task_mut().caps.prctl(a);
        }
        let (header, data) = (a[0], a[1]);
        let mut hdr = [0; 8];
        self.copyin(header, &mut hdr[..4])?;
        let size = match u32::from_le_bytes(hdr[..4].try_into().unwrap()) {
            V1 => 12,
            V2 | V3 => 24,
            _ => {
                self.copyout(header, &V3.to_le_bytes())?;
                if num == 90 && data == 0 {
                    return Ok(0);
                }
                return Err(EINVAL);
            }
        };
        if num == 90 && data == 0 {
            return Ok(0);
        }
        self.copyin(header, &mut hdr)?;
        let pid = i32::from_le_bytes(hdr[4..].try_into().unwrap());
        if num == 91 {
            if pid != 0 && pid != self.task().pid {
                return Err(EPERM);
            }
            let mut bytes = [0; 24];
            self.copyin(data, &mut bytes[..size])?;
            self.task_mut().caps.update(decode(bytes))?;
        } else {
            if pid < 0 {
                return Err(EINVAL);
            }
            let task = if pid == 0 {
                self.task()
            } else {
                self.tasks
                    .iter()
                    .find(|t| t.pid == pid && t.state != super::State::Free)
                    .ok_or(ESRCH)?
            };
            let bytes = task.caps.encode();
            self.copyout(data, &bytes[..size])?;
        }
        Ok(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_word_capability_abi_keeps_each_set_in_its_lane() {
        let caps = Caps {
            effective: 1 << 36,
            permitted: (1 << 40) | 8,
            inheritable: 5,
            ..Caps::INIT
        };
        let raw = caps.encode();
        assert_eq!(&raw[..12], &[0, 0, 0, 0, 8, 0, 0, 0, 5, 0, 0, 0]);
        assert_eq!(&raw[12..], &[16, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0]);
        assert_eq!(decode(raw), [caps.effective, caps.permitted, 5]);
    }

    #[test]
    fn capset_is_atomic_and_exec_honors_the_ceiling() {
        let mut c = Caps::INIT;
        assert_eq!(c.update([SYS_TIME, 0, 0]), Err(EPERM));
        assert_eq!(c.update([0, 1 << 35, 0]), Err(EPERM));
        assert_eq!(c, Caps::INIT);
        c.prctl([24, 25, 0, 0, 0, 0]).unwrap();
        assert_eq!(c.prctl([23, 25, 0, 0, 0, 0]), Ok(0));
        assert!(c.has(SYS_TIME));
        c.exec();
        assert_eq!(c.require(SYS_TIME), Err(EPERM));
        assert_eq!(c.update([0, 0, SYS_TIME]), Err(EPERM));
        c.update([0, 0, 0]).unwrap();
        assert_eq!(c.prctl([24, 21, 0, 0, 0, 0]), Err(EPERM));
        c.prctl([38, 1, 0, 0, 0, 0]).unwrap();
        assert_eq!(c.prctl([38, 0, 0, 0, 0, 0]), Err(EINVAL));
        c.exec();
        assert_eq!(c.prctl([39, 0, 0, 0, 0, 0]), Ok(1));
        assert_eq!(c.effective, 0);
    }

    #[test]
    fn ambient_is_bounded_by_both_permitted_and_inheritable() {
        let mut c = Caps::INIT;
        for n in 0..=LAST {
            assert_eq!(c.prctl([47, 1, n, 0, 0, 0]), Ok(0));
            assert_eq!(c.prctl([47, 2, n, 0, 0, 0]), Err(EPERM));
            assert_eq!(c.prctl([47, 3, n, 0, 0, 0]), Ok(0));
        }
        c.update([SUPPORTED, SUPPORTED, CHOWN]).unwrap();
        c.prctl([47, 2, 0, 0, 0, 0]).unwrap();
        assert_eq!(c.prctl([47, 1, 0, 0, 0, 0]), Ok(1));
        c.update([SUPPORTED, SUPPORTED, 0]).unwrap();
        assert_eq!(c.ambient, 0);
        assert_eq!(c.prctl([47, 4, 0, 0, 0, 0]), Ok(0));
        assert_eq!(c.prctl([47, 1, LAST + 1, 0, 0, 0]), Err(EINVAL));
        assert_eq!(c.prctl([47, 4, 0, 0, 1, 0]), Err(EINVAL));
        assert_eq!(c.prctl([47, 4, 1, 0, 0, 0]), Err(EINVAL));
    }
}
