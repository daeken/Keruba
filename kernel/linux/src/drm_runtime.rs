//! Legacy KMS dispatch on the fixed Xavier HDMI output.
use crate::{Kernel, Target, memory};
use keruba_linux::{
    drm::{
        Device, abi,
        gamma::{ENTRIES, Gamma},
    },
    vfs::Result,
};

impl abi::UserMemory for Kernel<'_> {
    fn read(&mut self, addr: u64, out: &mut [u8]) -> Result<()> {
        self.copyin(addr as usize, out)
    }
    fn write(&mut self, addr: u64, bytes: &[u8]) -> Result<()> {
        self.copyout(addr as usize, bytes)
    }
}

impl Kernel<'_> {
    pub(crate) fn drm_for(&self, target: Target) -> Option<&Device> {
        self.files.drm.as_ref().filter(|d| d.matches(target))
    }

    pub(crate) fn drm_ioctl(&mut self, request: u32, arg: usize) -> Result<usize> {
        let (input, output) = abi::sizes(request)?;
        let mut bytes = [0u8; abi::MAX];
        if input != 0 {
            self.copyin(arg, &mut bytes[..input])?;
        }
        if output != 0 {
            self.check_write(arg, output)?;
        }
        let mut ids = [0; 8];
        let state = self.files.drm.as_ref().ok_or(5)?.state(&mut ids);
        let action = abi::ioctl(request, &mut bytes, self, state)?;
        // Stage all three arrays before changing any live color state.
        let mut gamma = None;
        if let abi::Action::Gamma { set, pointers } = action {
            let mut ramps = if set {
                [[0u16; ENTRIES]; 3]
            } else {
                *self.files.drm.as_ref().ok_or(5)?.gamma().ramps()
            };
            if !set {
                for address in pointers {
                    self.check_write(address as usize, ENTRIES * 2)?;
                }
            }
            let mut buf = [0; ENTRIES * 2];
            for (address, ramp) in pointers.into_iter().zip(&mut ramps) {
                if set {
                    self.copyin(address as usize, &mut buf)?;
                    for (entry, pair) in ramp.iter_mut().zip(buf.as_chunks::<2>().0) {
                        *entry = u16::from_le_bytes(*pair);
                    }
                } else {
                    for (entry, pair) in ramp.iter().zip(buf.as_chunks_mut::<2>().0) {
                        *pair = entry.to_le_bytes();
                    }
                    self.copyout(address as usize, &buf)?;
                }
            }
            if set {
                gamma = Some(Gamma::from_ramps(ramps));
            }
        }
        let card = self.files.drm.as_mut().ok_or(5)?;
        #[cfg(keruba_file_alias)]
        let mut flush_ns = 0;
        let flush = |_fs: &mut crate::Vfs<'_>, _node: crate::Node| {
            #[cfg(keruba_file_alias)]
            {
                let begin = memory::nanos();
                self.memory
                    .flush_shared(_fs, _node, 0..keruba_linux::drm::FRAME_BYTES);
                flush_ns = memory::nanos().saturating_sub(begin);
            }
        };
        if let Some(new) = gamma {
            card.set_gamma(&mut self.fs, new, flush)?;
        } else if !matches!(action, abi::Action::Gamma { .. }) {
            card.apply(&mut self.fs, action, &mut bytes, flush, memory::nanos)?;
            #[cfg(keruba_file_alias)]
            if matches!(action, abi::Action::PageFlip { .. })
                && (card.sequence() <= 2 || card.sequence().is_multiple_of(64))
            {
                self.uart.write_args(format_args!(
                    "Keruba DRM flip={} shmem_us={}\n",
                    card.sequence(),
                    flush_ns / 1000
                ));
            }
        }
        if output != 0 {
            self.copyout(arg, &bytes[..output])?;
        }
        Ok(0)
    }

    /// DRM reads deliver only complete events. A short read or failed
    /// copy must leave the event visible to poll and to the next reader.
    pub(crate) fn drm_read(&mut self, iov: &[(usize, usize)]) -> Result<usize> {
        let mut n = 0;
        for &(addr, len) in iov {
            if len > isize::MAX as usize {
                return Err(22);
            }
            let take = len.min(32 - n);
            if take != 0 {
                self.check_write(addr, take)?;
                n += take;
            }
        }
        if n == 0 {
            return Ok(0);
        }
        if n != 32 {
            return Err(22);
        }
        let event = self.files.drm.as_ref().ok_or(5)?.event().ok_or(11)?;
        let mut done = 0;
        for &(addr, len) in iov {
            let take = len.min(n - done);
            if take != 0 {
                self.copyout(addr, &event[done..done + take])?;
                done += take;
            }
            if n == done {
                break;
            }
        }
        self.files.drm.as_mut().ok_or(5)?.consume();
        Ok(n)
    }
}
