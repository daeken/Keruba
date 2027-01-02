//! Single-output legacy KMS. The first open owns the display. Additional
//! opens have independent buffer namespaces. Duplicates, fork and queued
//! descriptor transfers share the originating open file description.
extern crate alloc;

use crate::{
    fd::Target,
    layout::PAGE,
    vfs::{FileView, Node, Result, Vfs},
};
use alloc::boxed::Box;
pub mod abi;
mod buffers;
pub mod clients;
pub mod gamma;
pub mod rgb;
mod upload;
pub use upload::{Encoding, Upload, WritePage};
pub mod vblank;
use gamma::Gamma;
#[cfg(test)]
mod tests;
use abi::{Action, BOOT_FB_ID, Dpms};
use buffers::Buffers;

pub const FRAME_BYTES: usize = buffers::FRAME_BYTES;
const EIO: i32 = 5;
const EACCES: i32 = 13;
const EBUSY: i32 = 16;
const FB_SLOTS: usize = 8;

/// One page of driver-owned framebuffer upload memory.
#[repr(C, align(4096))]
#[derive(Clone)]
pub struct FramePage(pub [u8; PAGE]);
const _: () = assert!(size_of::<FramePage>() == PAGE);

/// Fill the requested pages starting at byte zero of the selected image.
pub type ReadFrame<'a> = dyn FnMut(Upload<'_>) -> Result<Encoding> + 'a;

/// Copy the current image into upload pages. Cache entries pair aligned byte
/// offsets in ascending order with frame indices. An uncached page comes
/// from the resident file view, including its zero-filled holes.
pub fn snapshot_pages(
    view: &FileView<'_>,
    output: &mut [FramePage],
    cached: impl Iterator<Item = (usize, usize)>,
    mut copy_cached: impl FnMut(usize, &mut [u8; PAGE]),
) -> Result<()> {
    if core::mem::size_of_val(output) > view.len() {
        return Err(EIO);
    }
    let mut cached = cached.peekable();
    for (index, page) in output.iter_mut().enumerate() {
        let offset = index * PAGE;
        if let Some(&(_, frame)) = cached.peek().filter(|(at, _)| *at == offset) {
            cached.next();
            copy_cached(frame, &mut page.0);
        } else {
            let count = view.read(offset, &mut page.0);
            debug_assert_eq!(count, PAGE);
        }
    }
    Ok(())
}

/// Called synchronously while the dispatcher holds the card exclusively.
/// A successful present includes GPU completion. The copy itself is not
/// latched to vblank. Report it on a subsequent observed refresh when
/// the head supplies a clock, and use copy completion on untimed heads.
pub trait Scanout {
    fn present(&mut self, read: &mut ReadFrame<'_>, gamma: &Gamma) -> Result<()>;
    fn restore(&mut self);
    fn blank(&mut self);
    fn maintain(&self, _now: u64) {}
    fn clock_khz(&self) -> u32 {
        148_500
    }
    fn vblank(&self) -> Result<vblank::Sample> {
        Err(95)
    }
}

pub struct Device {
    node: Node,
    display: Box<dyn Scanout>,
    buffers: Buffers,
    clients: clients::Clients,
    owner: Option<usize>,
    master: bool,
    universal: bool,
    gamma: Gamma,
    dpms: Dpms,
    active: Option<u32>,
    sequence: u32,
    generation: u64,
    next_sample: u64,
    event: core::cell::Cell<Option<vblank::Event>>,
}

impl Device {
    pub fn new(node: Node, display: Box<dyn Scanout>) -> Self {
        Self {
            node,
            display,
            buffers: Buffers::new(),
            clients: clients::Clients::default(),
            owner: None,
            master: false,
            universal: false,
            gamma: Gamma::IDENTITY,
            dpms: Dpms::On,
            active: Some(BOOT_FB_ID),
            sequence: 0,
            generation: 0,
            next_sample: 0,
            event: core::cell::Cell::new(None),
        }
    }

    pub fn node(&self) -> Node {
        self.node
    }

    pub fn matches(&self, target: Target) -> bool {
        target == Target::File(self.node)
    }

    /// Calculate the byte size of a linear buffer using CREATE_DUMB geometry.
    #[cfg(any(test, keruba_gv11b_gr))]
    pub fn linear_size(width: u32, height: u32, bpp: u32) -> Result<u64> {
        buffers::layout(width, height, bpp).map(|(_, size)| size)
    }

    /// A live handle or framebuffer, including a closed active FB, owns a reference.
    #[cfg(any(test, keruba_gv11b_gr))]
    pub fn owns_node(&self, node: Node) -> bool {
        (self.owner.is_some() && self.buffers.owns_node(node)) || self.clients.owns_node(node)
    }

    pub(crate) fn idle(&self) -> bool {
        self.owner.is_none() && self.clients.idle()
    }

    pub(crate) fn open(&mut self, ofd: usize, access: u32) -> Result<()> {
        if access != 2 {
            return Err(EACCES);
        }
        if self.contains(ofd) {
            return Err(EBUSY);
        }
        if self.owner.is_some() {
            return self.clients.open(ofd, self.generation);
        }
        self.clients.open_owner();
        self.generation = self.generation.wrapping_add(1);
        self.owner = Some(ofd);
        self.master = true;
        Ok(())
    }

    fn restore(&mut self) {
        if self.active != Some(BOOT_FB_ID) || self.dpms != Dpms::On {
            self.display.restore();
            self.active = Some(BOOT_FB_ID);
            self.dpms = Dpms::On;
        }
    }

    pub(crate) fn release(&mut self, ofd: usize, fs: &mut Vfs<'_>) -> Result<()> {
        if self.owner == Some(ofd) {
            self.restore();
            self.event.set(None);
            self.master = false;
            self.owner = None;
            self.universal = false;
            self.gamma = Gamma::IDENTITY;
            self.buffers.clear(fs)?;
        } else {
            self.clients.release(ofd, fs)?;
        }
        Ok(())
    }

    #[cfg(test)]
    fn mapping(&self, cookie: u64, len: usize) -> Result<(Node, usize)> {
        self.buffers.mapping(cookie, len)
    }

    /// Keep the sequence current even across long intervals without a
    /// client. Freeze queued events promptly if the reader is not polling.
    pub fn service(&mut self, now: u64) {
        if now >= self.next_sample {
            self.next_sample = now.saturating_add(1_000_000_000);
            self.display.maintain(now);
        }
        if matches!(
            self.event.get(),
            Some(vblank::Event::Future(..) | vblank::Event::Flip { .. })
        ) {
            let _ = self.poll_event();
        }
    }

    pub fn sequence(&self) -> u32 {
        self.sequence
    }

    #[cfg(test)]
    fn event(&self) -> Option<[u8; 32]> {
        self.poll_event().unwrap()
    }

    pub fn consume(&mut self) {
        self.event.set(None);
    }

    /// Snapshot the state for nested user copies without holding a Files borrow.
    pub fn state<'a>(&self, ids: &'a mut [u32; FB_SLOTS]) -> abi::State<'a> {
        let count = self.buffers.framebuffer_ids(ids);
        abi::State {
            clock_khz: self.display.clock_khz(),
            active_fb: self.active.unwrap_or(0),
            dpms: self.dpms,
            universal: self.universal,
            enabled: self.active.is_some(),
            framebuffers: &ids[..count],
        }
    }

    fn present(
        &mut self,
        fs: &mut Vfs<'_>,
        fb: u32,
        mut read: impl FnMut(&Vfs<'_>, Node, Upload<'_>) -> Result<Encoding>,
    ) -> Result<()> {
        if fb == BOOT_FB_ID {
            if self.dpms == Dpms::On && self.active != Some(fb) {
                self.display.restore();
            }
        } else {
            let node = self.buffers.framebuffer(fb)?.node;
            if self.dpms == Dpms::On {
                self.display
                    .present(&mut |out| read(fs, node, out), &self.gamma)?;
            }
        }
        self.select_active(fs, Some(fb))
    }

    fn select_active(&mut self, fs: &mut Vfs<'_>, active: Option<u32>) -> Result<()> {
        if self.active != active {
            self.buffers.release_closed_active(fs)?;
            self.active = active;
        }
        Ok(())
    }

    fn set_dpms(
        &mut self,
        fs: &Vfs<'_>,
        mode: Dpms,
        mut read: impl FnMut(&Vfs<'_>, Node, Upload<'_>) -> Result<Encoding>,
    ) -> Result<()> {
        if mode == self.dpms {
            return Ok(());
        }
        // The connector can be blank while its CRTC retains a selected FB.
        // A disabled CRTC or detached primary plane already displays black.
        if let Some(fb) = self.active.filter(|fb| *fb != 0) {
            if mode == Dpms::On {
                if fb == BOOT_FB_ID {
                    self.display.restore();
                } else {
                    let node = self.buffers.active_framebuffer(fb)?.node;
                    if let Err(err) = self
                        .display
                        .present(&mut |out| read(fs, node, out), &self.gamma)
                    {
                        // A failed transfer may have restored the firmware image.
                        self.display.blank();
                        return Err(err);
                    }
                }
            } else if self.dpms == Dpms::On {
                self.display.blank();
            }
        }
        self.dpms = mode;
        Ok(())
    }

    pub fn gamma(&self) -> &Gamma {
        &self.gamma
    }

    /// Commit the new color transform only after the active application
    /// buffer has been refreshed. The saved firmware image is never tinted.
    pub fn set_gamma(
        &mut self,
        fs: &Vfs<'_>,
        gamma: Gamma,
        mut read: impl FnMut(&Vfs<'_>, Node, Upload<'_>) -> Result<Encoding>,
    ) -> Result<()> {
        if !self.master {
            return Err(EACCES);
        }
        if self.dpms == Dpms::On
            && let Some(fb) = self.active
            && fb != BOOT_FB_ID
            && fb != 0
        {
            let node = self.buffers.active_framebuffer(fb)?.node;
            self.display
                .present(&mut |out| read(fs, node, out), &gamma)?;
        }
        self.gamma = gamma;
        Ok(())
    }

    pub fn apply(
        &mut self,
        fs: &mut Vfs<'_>,
        action: Action,
        data: &mut [u8],
        read: impl FnMut(&Vfs<'_>, Node, Upload<'_>) -> Result<Encoding>,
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
                    self.present(fs, fb, read)?;
                }
            }
            Action::DisablePlane | Action::SetDpms(_) | Action::DisableCursor if !self.master => {
                return Err(EACCES);
            }
            Action::DisableCursor => {} // No hardware cursor is active.
            Action::SetDpms(mode) => self.set_dpms(fs, mode, read)?,
            Action::DisablePlane => {
                if self.active.is_some() {
                    if self.dpms == Dpms::On && self.active != Some(0) {
                        self.display.blank();
                    }
                    self.select_active(fs, Some(0))?;
                }
            }
            Action::SetMaster => self.master = true,
            Action::DropMaster if !self.master => return Err(22),
            Action::DropMaster => self.master = false,
            Action::SetCrtc { .. } | Action::PageFlip { .. } if !self.master => return Err(EACCES),
            Action::SetCrtc { fb: None } => {
                if self.dpms == Dpms::On && self.active.is_some_and(|fb| fb != 0) {
                    self.display.blank();
                }
                self.select_active(fs, None)?;
            }
            Action::SetCrtc { fb: Some(id) } => self.present(fs, id, read)?,
            Action::PageFlip { fb, event } => {
                if self.dpms != Dpms::On {
                    return Err(22);
                }
                if event.is_some() && self.event.get().is_some() {
                    return Err(EBUSY);
                }
                self.present(fs, fb, read)?;
                self.sequence = self.sequence.wrapping_add(1);
                if let Some(cookie) = event {
                    self.event.set(Some(vblank::Event::Flip {
                        cookie,
                        sequence: self.sequence,
                        completed_ns: now(),
                    }));
                }
            }
            Action::CreateDumb { .. }
            | Action::MapDumb { .. }
            | Action::DestroyDumb { .. }
            | Action::CloseGem { .. } => self.buffers.object_action(fs, action, data)?,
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
                    self.present(fs, BOOT_FB_ID, read)?;
                }
            }
            Action::CloseFb { fb } => self.buffers.close_fb(fs, fb, self.active == Some(fb))?,
        }
        Ok(())
    }
}

#[cfg(test)]
mod sharing_tests {
    use super::*;
    use crate::vfs::{ROOT, memfd};

    struct IdleDisplay;

    impl Scanout for IdleDisplay {
        fn present(&mut self, _: &mut ReadFrame<'_>, _: &Gamma) -> Result<()> {
            unreachable!("sharing helpers never present")
        }

        fn restore(&mut self) {}
        fn blank(&mut self) {}
    }

    #[test]
    fn sharing_requires_an_open_owner_and_retains_through_the_framebuffer() {
        let mut ram = alloc::vec![0; FRAME_BYTES + PAGE];
        let mut fs = Vfs::new(&mut ram);
        let mut card = Device::new(ROOT, Box::new(IdleDisplay));
        let node = fs.memfd(b"shared", memfd::ALLOW_SEALING).unwrap().node();
        let size = Device::linear_size(buffers::WIDTH, buffers::HEIGHT, 32).unwrap();
        assert_eq!(size, FRAME_BYTES as u64);
        assert_eq!(Device::linear_size(0, 1, 32), Err(22));
        fs.truncate(node, size).unwrap();

        assert_eq!(card.import_for(7, &mut fs, node, size, true), Err(EACCES));
        assert_eq!(card.handle_node_for(7, 1), Err(EACCES));
        assert!(!card.owns_node(node));
        card.open(7, 2).unwrap();
        assert_eq!(card.handle_node_for(7, 1), Err(2));

        let first = card.import_for(7, &mut fs, node, size, true).unwrap();
        let old_cookie = card.buffers.map_offset(first).unwrap();
        assert_eq!(card.import_for(7, &mut fs, node, size, true), Ok(first));
        assert_eq!(card.handle_node_for(7, first), Ok(node));
        assert_eq!(card.mapping(old_cookie, FRAME_BYTES), Ok((node, 0)));
        assert!(card.owns_node(node));
        let fb = card
            .buffers
            .add_fb(
                &mut fs,
                first,
                buffers::WIDTH,
                buffers::HEIGHT,
                buffers::PITCH,
                buffers::FORMAT,
            )
            .unwrap();
        fs.release(node).unwrap(); // The exporting owner gives up its reference.
        card.buffers.destroy(&mut fs, first).unwrap();
        assert_eq!(card.handle_node_for(7, first), Err(2));
        assert!(card.mapping(old_cookie, 1).is_err());
        assert!(card.owns_node(node)); // The framebuffer alone owns it now.
        assert_eq!(card.buffers.framebuffer(fb).unwrap().node, node);

        let second = card.import_for(7, &mut fs, node, size, true).unwrap();
        assert_ne!(first, second);
        let new_cookie = card.buffers.map_offset(second).unwrap();
        assert!(new_cookie > old_cookie + size);
        assert_eq!(card.mapping(new_cookie, FRAME_BYTES), Ok((node, 0)));
        card.release(7, &mut fs).unwrap();
        assert!(!card.owns_node(node));
        assert_eq!(card.handle_node_for(7, second), Err(EACCES));
        assert_eq!(fs.stat(node), Err(2));
        fs.assert_drained();
    }
}
