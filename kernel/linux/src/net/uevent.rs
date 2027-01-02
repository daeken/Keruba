//! Receive-side NETLINK_KOBJECT_UEVENT options for the fixed Xavier platform.
//! Platform enumeration happens before userspace opens a monitor. No device
//! can hotplug in this profile and userspace cannot inject announcements.
//! The socket's memberships and options live until its OFD's final close.
//! systemd v257.13 src/libsystemd/sd-device/device-monitor.c:150,805-902.
use super::{INVALID, Result};

pub(crate) const PROTOCOL: u32 = 15;
pub(crate) const SOL_NETLINK: i32 = 270;
pub(crate) const FILTER_BYTES: usize = 8 * 8;
const GROUPS: u32 = 3; // group 1 kernel, group 2 processed udev

#[derive(Clone, Copy)]
pub(crate) struct Monitor {
    groups: u32,
    has_groups: bool,
    passcred: bool,
    rcvbuf: u32,
    subsystem: Option<u32>,
}

impl Monitor {
    pub(super) const EMPTY: Self = Self {
        groups: 0,
        has_groups: false,
        passcred: false,
        rcvbuf: 212_992,
        subsystem: None,
    };

    pub(super) fn validate(groups: u32) -> Result<()> {
        if groups & !GROUPS != 0 {
            Err(INVALID)
        } else {
            Ok(())
        }
    }

    pub(super) fn bind(&mut self, groups: u32) {
        self.groups = groups;
        self.has_groups |= groups != 0;
    }

    pub(crate) fn groups(&self) -> u32 {
        self.groups
    }

    pub(crate) fn list_bytes(&self) -> usize {
        if self.has_groups { 4 } else { 0 }
    }

    pub(crate) fn option(&self, kind: i32) -> Result<u32> {
        match kind {
            8 => Ok(self.rcvbuf),
            16 => Ok(u32::from(self.passcred)),
            _ => Err(92),
        }
    }

    pub(crate) fn set(&mut self, level: i32, kind: i32, value: u32) -> Result<()> {
        match (level, kind) {
            (1, 8) => self.rcvbuf = value.min(212_992).saturating_mul(2).max(2304),
            (1, 16) => self.passcred = value != 0,
            (SOL_NETLINK, 1 | 2) => {
                if !(1..=2).contains(&value) {
                    return Err(INVALID);
                }
                let mask = 1 << (value - 1);
                self.has_groups = true;
                if kind == 1 {
                    self.groups |= mask;
                } else {
                    self.groups &= !mask;
                }
            }
            _ => return Err(92),
        }
        Ok(())
    }

    /// Recognize only libudev's one-subsystem, no-devtype filter. Decode a
    /// data predicate; never retain, interpret or execute user instructions.
    pub(crate) fn attach_filter(&mut self, bytes: &[u8; FILTER_BYTES]) -> Result<()> {
        let ins: &[[u8; 8]; 8] = bytes.as_chunks::<8>().0.try_into().unwrap();
        let hash = u32::from_ne_bytes(ins[4][4..].try_into().unwrap());
        let expected = [
            (0x20u16, 0, 0, 8u32),     // header.magic
            (0x15, 1, 0, 0xfeed_cafe), // userspace udev header
            (0x06, 0, 0, u32::MAX),    // pass raw kernel records
            (0x20, 0, 0, 24),          // header.filter_subsystem_hash
            (0x15, 0, 1, hash),
            (0x06, 0, 0, u32::MAX),
            (0x06, 0, 0, 0),
            (0x06, 0, 0, u32::MAX),
        ];
        for (word, (op, yes, no, k)) in ins.iter().zip(expected) {
            if word[..2] != op.to_ne_bytes()
                || word[2] != yes
                || word[3] != no
                || word[4..] != k.to_ne_bytes()
            {
                return Err(95);
            }
        }
        self.subsystem = Some(hash);
        Ok(())
    }

    pub(crate) fn detach_filter(&mut self) -> Result<()> {
        self.subsystem.take().map(|_| ()).ok_or(2)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_libudev_filter_installs_replaces_and_rejects_changed_instructions() {
        let mut m = Monitor::EMPTY;
        // Exact v257.13 subsystem-only sequence in native LP64 sock_filter format.
        let mut filter = [
            0x20, 0, 0, 0, 8, 0, 0, 0, 0x15, 0, 1, 0, 0xfe, 0xca, 0xed, 0xfe, 6, 0, 0, 0, 255, 255,
            255, 255, 0x20, 0, 0, 0, 24, 0, 0, 0, 0x15, 0, 0, 1, 1, 2, 3, 4, 6, 0, 0, 0, 255, 255,
            255, 255, 6, 0, 0, 0, 0, 0, 0, 0, 6, 0, 0, 0, 255, 255, 255, 255,
        ];
        assert_eq!(m.detach_filter(), Err(2));
        m.attach_filter(&filter).unwrap();
        assert_eq!(m.subsystem, Some(0x04030201));
        filter[36..40].copy_from_slice(&27u32.to_ne_bytes());
        m.attach_filter(&filter).unwrap();
        for n in (0..64).filter(|i| !(36..40).contains(i)) {
            filter[n] ^= 1;
            assert_eq!(m.attach_filter(&filter), Err(95));
            assert_eq!(m.subsystem, Some(27));
            filter[n] ^= 1;
        }
        assert_eq!(m.detach_filter(), Ok(()));
        assert_eq!(m.detach_filter(), Err(2));
    }
}
