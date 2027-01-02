//! Legacy KMS dispatch on the fixed Xavier HDMI output.
use crate::{Kernel, Target, memory};
#[cfg(all(keruba_runtime, keruba_file_alias))]
use keruba_linux::drm::Encoding;
use keruba_linux::{
    drm::{
        Device, Upload, abi,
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

    pub(crate) fn drm_ioctl(&mut self, ofd: usize, request: u32, arg: usize) -> Result<usize> {
        use keruba_linux::drm::clients;
        let owner = self.files.drm.as_ref().ok_or(5)?.display_file(ofd);
        match request {
            clients::GET_MAGIC => {
                self.check_write(arg, 4)?;
                let magic = self.files.drm.as_mut().ok_or(5)?.get_magic(ofd)?;
                self.copyout(arg, &magic.to_le_bytes())?;
                return Ok(0);
            }
            clients::AUTH_MAGIC => {
                let mut buf = [0; 4];
                self.copyin(arg, &mut buf)?;
                self.files
                    .drm
                    .as_mut()
                    .ok_or(5)?
                    .auth_magic(ofd, u32::from_le_bytes(buf))?;
                return Ok(0);
            }
            clients::CREATE_LEASE => {
                return self
                    .files
                    .drm
                    .as_ref()
                    .ok_or(5)?
                    .create_lease(ofd)
                    .map(|_| 0);
            }
            _ => {}
        }
        if request == keruba_linux::drm::vblank::WAIT_VBLANK {
            if !owner {
                return Err(95);
            }
            let mut data = [0; 24];
            let resume = self.task().pending.vblank;
            if resume.is_none() {
                self.copyin(arg, &mut data)?;
            }
            self.check_write(arg, data.len())?;
            let card = self.files.drm.as_ref().ok_or(5)?;
            if let Some(wait) = card.wait_vblank(&mut data, resume, memory::nanos())? {
                self.task_mut().pending.vblank = Some(wait);
                return Err(crate::RETRY);
            }
            self.copyout(arg, &data)?;
            return Ok(0);
        }
        let (input, output) = abi::sizes(request)?;
        let mut bytes = [0u8; abi::MAX];
        if input != 0 {
            self.copyin(arg, &mut bytes[..input])?;
        }
        if output != 0 {
            self.check_write(arg, output)?;
        }
        #[cfg(keruba_gv11b_gr)]
        if request == abi::CREATE_DUMB {
            let get = |i: usize| u32::from_le_bytes(bytes[i..i + 4].try_into().unwrap());
            self.uart.write_args(format_args!(
                "Keruba DRM linear width={} height={} bpp={} flags={:#x}\n",
                get(4),
                get(0),
                get(8),
                get(12),
            ));
        }
        let mut ids = [0; 8];
        let state = self.files.drm.as_ref().ok_or(5)?.state_for(ofd, &mut ids)?;
        let action = abi::ioctl(request, &mut bytes, self, state)?;
        // Stage all three arrays before changing any live color state.
        let mut gamma = None;
        if let abi::Action::Gamma { set, pointers } = action {
            if set && !owner {
                return Err(13);
            }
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
        #[cfg(keruba_gv11b_gr)]
        let allocation = if let abi::Action::CreateDumb { width, height, bpp } = action {
            // Allocate coherent pages from the outset. A PRIME export must
            // preserve existing KMS mappings, including ones in other tasks.
            use keruba_linux::{fd::prime::Buffer, nouveau::gem::Allocation};
            let size = Device::linear_size(width, height, bpp)?;
            let layout = Allocation::linear_kms(size)?;
            self.files.prime.reserve()?;
            let pages = self.memory.allocate_gpu_pages(size)?;
            Some(Buffer { layout, pages })
        } else {
            None
        };
        let card = self.files.drm.as_mut().ok_or(5)?;
        #[cfg(all(keruba_runtime, keruba_file_alias))]
        let mut snapshot = (0, Encoding::Xrgb);
        let read = |fs: &crate::Vfs<'_>, node: crate::Node, out: Upload<'_>| {
            #[cfg(all(keruba_runtime, keruba_file_alias))]
            {
                let begin = memory::nanos();
                #[cfg(keruba_gv11b_gr)]
                let result = if let Some(b) = self.files.prime.get(node) {
                    self.memory.snapshot_gpu(*b.pages, out)
                } else {
                    out.raw(|pages| self.memory.snapshot_frame(fs, node, pages))
                };
                #[cfg(not(keruba_gv11b_gr))]
                let result = out.raw(|pages| self.memory.snapshot_frame(fs, node, pages));
                let encoding = result?;
                snapshot = (memory::nanos().saturating_sub(begin), encoding);
                Ok(encoding)
            }
            #[cfg(not(all(keruba_runtime, keruba_file_alias)))]
            {
                let view = fs.file_view(node)?;
                out.raw(|pages| {
                    keruba_linux::drm::snapshot_pages(
                        &view,
                        pages,
                        core::iter::empty(),
                        |_, _| unreachable!(),
                    )
                })
            }
        };
        if let Some(new) = gamma {
            card.set_gamma(&self.fs, new, read)?;
        } else if !matches!(action, abi::Action::Gamma { .. }) {
            let applied = if owner {
                card.apply(&mut self.fs, action, &mut bytes, read, memory::nanos)
            } else {
                card.apply_client(ofd, &mut self.fs, action, &mut bytes)
            };
            #[cfg(keruba_gv11b_gr)]
            if let Some(buffer) = allocation {
                if let Err(error) = applied {
                    drop(buffer);
                    self.memory.reap_gpu_pages();
                    return Err(error);
                }
                let handle = u32::from_le_bytes(bytes[16..20].try_into().unwrap());
                self.files
                    .prime
                    .pin_card(card.handle_node_for(ofd, handle)?, buffer);
            }
            applied?;
            #[cfg(keruba_gv11b_gr)]
            self.files.prime.collect_card(card);
            #[cfg(all(keruba_runtime, keruba_file_alias))]
            if matches!(action, abi::Action::PageFlip { .. })
                && (card.sequence() <= 2 || card.sequence().is_multiple_of(64))
            {
                self.uart.write_args(format_args!(
                    "Keruba DRM flip={} {}={}\n",
                    card.sequence(),
                    match snapshot.1 {
                        Encoding::Xrgb => "snapshot_us",
                        Encoding::Converted => "snapshot_and_color_us",
                    },
                    snapshot.0 / 1000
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
    pub(crate) fn drm_read(&mut self, ofd: usize, iov: &[(usize, usize)]) -> Result<usize> {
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
        let card = self.files.drm.as_ref().ok_or(5)?;
        if !card.display_file(ofd) {
            return Err(11);
        }
        let event = card.poll_event()?.ok_or(11)?;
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
