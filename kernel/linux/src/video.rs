//! Single-planar V4L2 read I/O. CPU 0 copies a completed slot into one
//! kernel buffer on demand. The boot photograph has its own VFS copy.
//! The live queue is shared by all readers. No file can map the DMA ring.
extern crate alloc;

use crate::{Kernel, Node, Target, Vfs, memory};
use alloc::{boxed::Box, vec::Vec};
use core::cell::Cell;
use keruba_linux::{
    fd::{POLLERR, POLLIN},
    vfs::Result,
};

mod abi;

const EIO: i32 = 5;
const EAGAIN: i32 = 11;
const ENOMEM: i32 = 12;
const EINVAL: i32 = 22;
const WAIT_NS: u64 = 2_000_000_000;
const MAX_AGE_NS: u64 = 250_000_000;

/// Start once before userspace runs. The platform owner stops the card
/// on drop. Only the scheduler calls next, never a remote worker.
pub(crate) trait Source {
    fn start(&mut self, first: &mut [u8]) -> Result<()>;
    /// None drains stale completions. Some requests a fresh whole frame.
    fn next(&mut self, frame: Option<&mut [u8]>) -> Result<bool>;

    #[cfg(feature = "xavier-hdmi-test")]
    fn tick(&mut self, _now: u64) {}
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum State {
    Idle,
    Requested,
    Waiting(u64),
    Ready(u64),
    Failed,
}

pub(crate) struct Device {
    source: Box<dyn Source>,
    width: u16,
    height: u16,
    header: usize,
    image: Vec<u8>,
    state: Cell<State>,
    node: Option<Node>,
}

impl Device {
    pub fn new(
        source: impl Source + 'static,
        width: u16,
        height: u16,
        header: &[u8],
    ) -> Result<Self> {
        let bytes = usize::from(width) * usize::from(height) * 3 / 2;
        let mut image = Vec::new();
        image
            .try_reserve_exact(header.len() + bytes)
            .map_err(|_| ENOMEM)?;
        image.extend_from_slice(header);
        image.resize(header.len() + bytes, 0);
        Ok(Self {
            source: Box::new(source),
            width,
            height,
            header: header.len(),
            image,
            state: Cell::new(State::Idle),
            node: None,
        })
    }

    pub fn install(&mut self, fs: &mut Vfs<'_>) -> Result<()> {
        self.source.start(&mut self.image[self.header..])?;
        fs.install_boot_frame(&self.image)?;
        self.node = Some(fs.install_video()?);
        Ok(())
    }

    pub fn matches(&self, target: Target) -> bool {
        matches!(target, Target::File(node) if self.node == Some(node))
    }

    /// Poll/select and read arm the same one-deep queue. Abandon a
    /// picture left by an interrupted caller instead of serving it later.
    fn ready(&self, now: u64) -> u16 {
        match self.state.get() {
            State::Ready(at) if now.saturating_sub(at) <= MAX_AGE_NS => POLLIN,
            State::Idle | State::Ready(_) => {
                self.state.set(State::Requested);
                0
            }
            State::Requested | State::Waiting(_) => 0,
            State::Failed => POLLERR,
        }
    }

    pub fn poll(&mut self, now: u64) {
        #[cfg(feature = "xavier-hdmi-test")]
        self.source.tick(now);
        let next = match self.state.get() {
            State::Requested => match self.source.next(None) {
                Ok(_) => State::Waiting(now),
                Err(_) => State::Failed,
            },
            State::Waiting(start) if now.saturating_sub(start) >= WAIT_NS => State::Failed,
            State::Waiting(start) => match self.source.next(Some(&mut self.image[self.header..])) {
                Ok(true) => State::Ready(now),
                Ok(false) => State::Waiting(start),
                Err(_) => State::Failed,
            },
            _ => return,
        };
        self.state.set(next);
    }

    fn consume(&self, now: u64) -> Result<&[u8]> {
        match self.ready(now) {
            POLLIN => {
                self.state.set(State::Idle);
                Ok(&self.image[self.header..])
            }
            POLLERR => {
                self.state.set(State::Idle);
                Err(EIO)
            }
            _ => Err(EAGAIN),
        }
    }
}

impl Kernel<'_> {
    pub(crate) fn video_for(&self, target: Target) -> Option<&Device> {
        self.video.as_ref().filter(|dev| dev.matches(target))
    }

    pub(crate) fn video_ready(&self, target: Target) -> Option<u16> {
        self.video_for(target).map(|dev| dev.ready(memory::nanos()))
    }

    pub(crate) fn video_ioctl(&mut self, request: u32, arg: usize) -> Result<usize> {
        let (input, output) = abi::sizes(request)?;
        let mut bytes = [0u8; abi::MAX];
        if input != 0 {
            self.copyin(arg, &mut bytes[..input])?;
        }
        let video = self.video.as_ref().ok_or(EIO)?;
        abi::ioctl(request, video.width, video.height, &mut bytes)?;
        if output != 0 {
            self.copyout(arg, &bytes[..output])?;
        }
        Ok(0)
    }

    /// One read or readv consumes at most one frame. A short buffer gets
    /// a prefix. The next read starts on a new frame. Validate the entire
    /// requested destination before consuming the only ready image.
    pub(crate) fn video_read(&mut self, iov: &[(usize, usize)]) -> Result<usize> {
        let video = self.video.as_ref().ok_or(EIO)?;
        let capacity = video.image.len() - video.header;
        let mut n = 0;
        for &(addr, len) in iov {
            if len > isize::MAX as usize {
                return Err(EINVAL);
            }
            let take = len.min(capacity - n);
            if take != 0 {
                self.check_write(addr, take)?;
                n += take;
            }
        }
        if n == 0 {
            return Ok(0);
        }
        // copyout borrows the dispatcher. Move the device aside only
        // during this synchronous copy and put it back on every return.
        let video = self.video.take().ok_or(EIO)?;
        let result = video.consume(memory::nanos()).and_then(|frame| {
            let mut done = 0;
            for &(addr, len) in iov {
                let take = len.min(n - done);
                if take != 0 {
                    self.copyout(addr, &frame[done..done + take])?;
                    done += take;
                }
                if done == n {
                    break;
                }
            }
            Ok(done)
        });
        self.video = Some(video);
        result
    }
}

#[cfg(test)]
mod tests;
