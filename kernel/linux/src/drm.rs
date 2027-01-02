//! Single-output legacy KMS. The primary node owns one open file
//! description at a time. Dup, fork and queued descriptor transfers
//! share the same master, handle table and completion queue.
extern crate alloc;

use crate::{
    fd::Target,
    vfs::{Node, Result, Vfs},
};
use alloc::boxed::Box;
pub mod abi;
mod buffers;
pub mod gamma;
pub mod rgb;
use gamma::Gamma;
#[cfg(test)]
mod tests;
use abi::{Action, BOOT_FB_ID};
use buffers::Buffers;

pub const FRAME_BYTES: usize = buffers::FRAME_BYTES;
const EACCES: i32 = 13;
const EBUSY: i32 = 16;
const FB_SLOTS: usize = 8;

/// Called synchronously while the dispatcher holds the card exclusively.
/// A successful present includes GPU completion. A copy does not latch on
/// vblank, so these timestamps describe completion, not physical retrace.
pub trait Scanout {
    fn present(&mut self, fs: &Vfs<'_>, node: Node, gamma: &Gamma) -> Result<()>;
    fn restore(&mut self);
    fn blank(&mut self);
}

pub struct Device {
    node: Node,
    display: Box<dyn Scanout>,
    buffers: Buffers,
    owner: Option<usize>,
    master: bool,
    universal: bool,
    gamma: Gamma,
    active: Option<u32>,
    sequence: u32,
    event: Option<[u8; 32]>,
}

impl Device {
    pub fn new(node: Node, display: Box<dyn Scanout>) -> Self {
        Self {
            node,
            display,
            buffers: Buffers::new(),
            owner: None,
            master: false,
            universal: false,
            gamma: Gamma::IDENTITY,
            active: Some(BOOT_FB_ID),
            sequence: 0,
            event: None,
        }
    }

    pub fn matches(&self, target: Target) -> bool {
        target == Target::File(self.node)
    }

    pub(crate) fn idle(&self) -> bool {
        self.owner.is_none()
    }

    pub(crate) fn open(&mut self, ofd: usize, access: u32) -> Result<()> {
        if access != 2 {
            return Err(EACCES);
        }
        if self.owner.is_some() {
            return Err(EBUSY);
        }
        self.owner = Some(ofd);
        self.master = true;
        Ok(())
    }

    fn restore(&mut self) {
        if self.active != Some(BOOT_FB_ID) {
            self.display.restore();
            self.active = Some(BOOT_FB_ID);
        }
    }

    pub(crate) fn release(&mut self, ofd: usize, fs: &mut Vfs<'_>) -> Result<()> {
        if self.owner == Some(ofd) {
            self.restore();
            self.event = None;
            self.master = false;
            self.owner = None;
            self.universal = false;
            self.gamma = Gamma::IDENTITY;
            self.buffers.clear(fs)?;
        }
        Ok(())
    }

    pub fn mapping(&self, cookie: u64, len: usize) -> Result<(Node, usize)> {
        self.buffers.mapping(cookie, len)
    }

    pub fn sequence(&self) -> u32 {
        self.sequence
    }

    pub fn event(&self) -> Option<[u8; 32]> {
        self.event
    }

    pub fn consume(&mut self) {
        self.event = None;
    }

    /// Snapshot the state for nested user copies without holding a Files borrow.
    pub fn state<'a>(&self, ids: &'a mut [u32; FB_SLOTS]) -> abi::State<'a> {
        let count = self.buffers.framebuffer_ids(ids);
        abi::State {
            active_fb: self.active.unwrap_or(0),
            universal: self.universal,
            enabled: self.active.is_some(),
            framebuffers: &ids[..count],
        }
    }

    fn present(
        &mut self,
        fs: &mut Vfs<'_>,
        fb: u32,
        flush: impl FnOnce(&mut Vfs<'_>, Node),
    ) -> Result<()> {
        if fb == BOOT_FB_ID {
            self.restore();
        } else {
            let framebuffer = self.buffers.framebuffer(fb)?;
            flush(fs, framebuffer.node);
            self.display.present(fs, framebuffer.node, &self.gamma)?;
            self.active = Some(fb);
        }
        Ok(())
    }

    pub fn gamma(&self) -> &Gamma {
        &self.gamma
    }

    /// Commit the new color transform only after the active application
    /// buffer has been refreshed. The saved firmware image is never tinted.
    pub fn set_gamma(
        &mut self,
        fs: &mut Vfs<'_>,
        gamma: Gamma,
        flush: impl FnOnce(&mut Vfs<'_>, Node),
    ) -> Result<()> {
        if !self.master {
            return Err(EACCES);
        }
        if let Some(fb) = self.active
            && fb != BOOT_FB_ID
            && fb != 0
        {
            let node = self.buffers.framebuffer(fb)?.node;
            flush(fs, node);
            self.display.present(fs, node, &gamma)?;
        }
        self.gamma = gamma;
        Ok(())
    }

    pub fn apply(
        &mut self,
        fs: &mut Vfs<'_>,
        action: Action,
        data: &mut [u8],
        flush: impl FnOnce(&mut Vfs<'_>, Node),
        now: impl FnOnce() -> u64,
    ) -> Result<()> {
        if self.owner.is_none() {
            return Err(EACCES);
        }
        match action {
            Action::Complete => {}
            Action::Universal(enabled) => self.universal = enabled,
            Action::Gamma { .. } => return Err(22), // nested copies handled by drm_runtime
            Action::Dirty { fb } => {
                self.buffers.framebuffer(fb)?;
                if self.active == Some(fb) {
                    self.present(fs, fb, flush)?;
                }
            }
            Action::DisablePlane if !self.master => return Err(EACCES),
            Action::DisablePlane => {
                if self.active.is_some() {
                    self.display.blank();
                    self.active = Some(0);
                }
            }
            Action::SetMaster => self.master = true,
            Action::DropMaster if !self.master => return Err(22),
            Action::DropMaster => self.master = false,
            Action::SetCrtc { .. } | Action::PageFlip { .. } if !self.master => return Err(EACCES),
            Action::SetCrtc { fb: None } => {
                self.display.blank();
                self.active = None;
            }
            Action::SetCrtc { fb: Some(id) } => self.present(fs, id, flush)?,
            Action::PageFlip { fb, event } => {
                if event.is_some() && self.event.is_some() {
                    return Err(EBUSY);
                }
                self.present(fs, fb, flush)?;
                self.sequence = self.sequence.wrapping_add(1);
                if let Some(cookie) = event {
                    self.event = Some(abi::flip_event(cookie, self.sequence, now()));
                }
            }
            Action::CreateDumb { width, height, bpp } => {
                let obj = self.buffers.create(fs, width, height, bpp)?;
                abi::dumb_created(data, obj.handle, obj.pitch, obj.size)?;
            }
            Action::MapDumb { handle } => abi::dumb_mapped(data, self.buffers.map_offset(handle)?)?,
            Action::DestroyDumb { handle } | Action::CloseGem { handle } => {
                self.buffers.destroy(fs, handle)?
            }
            Action::AddFb {
                width,
                height,
                pitch,
                format,
                handle,
            } => {
                let id = self
                    .buffers
                    .add_fb(fs, handle, width, height, pitch, format)?;
                abi::fb_added(data, id)?;
            }
            Action::RemoveFb { fb } => {
                self.buffers.remove_fb(fs, fb)?;
                if self.active == Some(fb) {
                    self.restore();
                }
            }
        }
        Ok(())
    }
}
