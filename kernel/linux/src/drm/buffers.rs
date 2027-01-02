//! Linear allocations and fixed 1080p XRGB8888 scanout on a single DRM OFD.

use crate::{
    layout::PAGE,
    vfs::{Node, Result, Vfs, memfd},
};

pub(crate) const WIDTH: u32 = 1920;
pub(crate) const HEIGHT: u32 = 1080;
pub(crate) const PITCH: u32 = WIDTH * 4;
pub(crate) const FORMAT: u32 = u32::from_le_bytes(*b"XR24");
pub(crate) const FRAME_BYTES: usize = PITCH as usize * HEIGHT as usize;
const _: () = assert!(FRAME_BYTES.is_multiple_of(PAGE));

const ENOENT: i32 = 2;
const EBUSY: i32 = 16;
const EINVAL: i32 = 22;
const ENOSPC: i32 = 28;
const EOVERFLOW: i32 = 75;

const DUMB_SLOTS: usize = 32;
const FB_SLOTS: usize = 8;
const FIRST_FB: u32 = 0x100;
// GBM may allocate linear images with different dimensions from the
// connector mode. Only framebuffer registration constrains scanout.
pub(super) fn layout(width: u32, height: u32, bpp: u32) -> Result<(u32, u64)> {
    if width == 0 || height == 0 || !matches!(bpp, 8 | 16 | 24 | 32 | 64) {
        return Err(EINVAL);
    }
    let pitch = width
        .checked_mul(bpp / 8)
        .and_then(|row| row.checked_next_multiple_of(64))
        .ok_or(EOVERFLOW)?;
    let size = u64::from(pitch)
        .checked_mul(u64::from(height))
        .and_then(|len| len.checked_next_multiple_of(PAGE as u64))
        .filter(|len| *len <= i32::MAX as u64)
        .ok_or(EOVERFLOW)?;
    Ok((pitch, size))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Dumb {
    pub handle: u32,
    pub pitch: u32,
    pub size: u64,
}

#[derive(Clone, Copy)]
struct Object {
    handle: u32,
    node: Node,
    cookie: u64,
    size: u64,
    // PRIME imports may be used as textures. Only linear storage can be
    // mapped as a dumb buffer or interpreted by the scanout copy engine.
    linear: bool,
}

/// A copied descriptor. The registered framebuffer owns its backing reference.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Framebuffer {
    pub id: u32,
    pub node: Node,
    pub width: u32,
    pub height: u32,
    pub pitch: u32,
}

/// The handles and framebuffer IDs belonging to the open description.
/// Each table entry owns one VFS reference. Keep this object across closes
/// to preserve monotonic IDs and mmap offsets.
pub(crate) struct Buffers {
    objects: [Option<Object>; DUMB_SLOTS],
    framebuffers: [Option<Framebuffer>; FB_SLOTS],
    // CLOSEFB transfers the selected framebuffer's backing reference here.
    closed_active: Option<Framebuffer>,
    next_handle: u32,
    next_framebuffer: u32,
    next_cookie: u64,
}

impl Buffers {
    pub(crate) const fn new() -> Self {
        Self {
            objects: [None; DUMB_SLOTS],
            framebuffers: [None; FB_SLOTS],
            closed_active: None,
            next_handle: 1,
            next_framebuffer: FIRST_FB,
            next_cookie: PAGE as u64,
        }
    }

    pub(crate) fn create(
        &mut self,
        fs: &mut Vfs<'_>,
        width: u32,
        height: u32,
        bpp: u32,
    ) -> Result<Dumb> {
        let (pitch, size) = layout(width, height, bpp)?;
        let slot = self.reserve_object(size)?;

        // MAP_SHARED owns the cache's inode pins. This initial reference
        // belongs to the handle and never becomes a guest file descriptor.
        let node = fs
            .memfd(b"drm-dumb", memfd::ALLOW_SEALING | memfd::NOEXEC_SEAL)?
            .node();
        let seals = memfd::SEAL_SHRINK | memfd::SEAL_GROW | memfd::SEAL_SEAL;
        if let Err(error) = fs
            .truncate(node, size)
            .and_then(|()| fs.add_memfd_seals(node, seals, false))
        {
            fs.release(node)?;
            return Err(error);
        }

        let handle = self.publish_object(slot, node, size, true);
        Ok(Dumb {
            handle,
            pitch,
            size,
        })
    }

    fn reserve_object(&self, size: u64) -> Result<(usize, u32, u64)> {
        let slot = self
            .objects
            .iter()
            .position(Option::is_none)
            .ok_or(ENOSPC)?;
        let next_handle = self.next_handle.checked_add(1).ok_or(EOVERFLOW)?;
        let next_cookie = self
            .next_cookie
            .checked_add(size + PAGE as u64)
            .filter(|&next| next <= i64::MAX as u64)
            .ok_or(EOVERFLOW)?;
        Ok((slot, next_handle, next_cookie))
    }

    fn publish_object(
        &mut self,
        reservation: (usize, u32, u64),
        node: Node,
        size: u64,
        linear: bool,
    ) -> u32 {
        let (slot, next_handle, next_cookie) = reservation;
        let handle = self.next_handle;
        self.objects[slot] = Some(Object {
            handle,
            node,
            cookie: self.next_cookie,
            size,
            linear,
        });
        self.next_handle = next_handle;
        self.next_cookie = next_cookie;
        handle
    }

    #[cfg(any(test, keruba_gv11b_gr))]
    pub(super) fn handle_node(&self, handle: u32) -> Result<Node> {
        Ok(self.objects[self.object_slot(handle)?].ok_or(ENOENT)?.node)
    }

    #[cfg(any(test, keruba_gv11b_gr))]
    pub(super) fn owns_node(&self, node: Node) -> bool {
        self.objects
            .iter()
            .flatten()
            .any(|object| object.node == node)
            || self
                .framebuffers
                .iter()
                .flatten()
                .chain(&self.closed_active)
                .any(|framebuffer| framebuffer.node == node)
    }

    #[cfg(any(test, keruba_gv11b_gr))]
    pub(super) fn import_buffer(
        &mut self,
        fs: &mut Vfs<'_>,
        node: Node,
        size: u64,
        linear: bool,
    ) -> Result<u32> {
        if size == 0 || !size.is_multiple_of(PAGE as u64) {
            return Err(EINVAL);
        }
        if size > i32::MAX as u64 {
            return Err(EOVERFLOW);
        }
        fs.memfd_seals(node)?; // Check that the node is a live memfd.
        if fs.stat(node)?.size != size {
            return Err(EINVAL);
        }
        if let Some(object) = self
            .objects
            .iter()
            .flatten()
            .find(|object| object.node == node)
        {
            return if object.size == size && object.linear == linear {
                Ok(object.handle)
            } else {
                Err(EINVAL)
            };
        }
        let reservation = self.reserve_object(size)?;
        fs.retain(node)?;
        Ok(self.publish_object(reservation, node, size, linear))
    }

    fn object_slot(&self, handle: u32) -> Result<usize> {
        self.objects
            .iter()
            .position(|object| object.is_some_and(|object| object.handle == handle))
            .ok_or(ENOENT)
    }

    pub(crate) fn map_offset(&self, handle: u32) -> Result<u64> {
        let object = self.objects[self.object_slot(handle)?].ok_or(ENOENT)?;
        object.linear.then_some(object.cookie).ok_or(EINVAL)
    }

    /// Resolve a live cookie to its node and file-relative offset. Use the
    /// result synchronously to install a shared mapping and let the VM cache
    /// pin the inode. The kernel caller checks OFD access and mapping flags.
    pub(crate) fn mapping(&self, cookie: u64, len: usize) -> Result<(Node, usize)> {
        if cookie == 0 || !cookie.is_multiple_of(PAGE as u64) || len == 0 {
            return Err(EINVAL);
        }
        self.objects
            .iter()
            .flatten()
            .find(|object| object.linear && object.cookie == cookie && len as u64 <= object.size)
            .map(|object| (object.node, 0))
            .ok_or(EINVAL)
    }

    pub(crate) fn destroy(&mut self, fs: &mut Vfs<'_>, handle: u32) -> Result<()> {
        let slot = self.object_slot(handle)?;
        let object = self.objects[slot].ok_or(ENOENT)?;
        fs.release(object.node)?;
        self.objects[slot] = None;
        Ok(())
    }

    pub(crate) fn add_fb(
        &mut self,
        fs: &mut Vfs<'_>,
        handle: u32,
        width: u32,
        height: u32,
        pitch: u32,
        format: u32,
    ) -> Result<u32> {
        if (width, height, pitch, format) != (WIDTH, HEIGHT, PITCH, FORMAT) {
            return Err(EINVAL);
        }
        let object = self.objects[self.object_slot(handle)?].ok_or(ENOENT)?;
        if !object.linear || object.size < FRAME_BYTES as u64 {
            return Err(EINVAL);
        }
        let slot = self
            .framebuffers
            .iter()
            .position(Option::is_none)
            .ok_or(ENOSPC)?;
        let id = self.next_framebuffer;
        let next = id.checked_add(1).ok_or(EOVERFLOW)?;
        fs.retain(object.node)?;
        self.framebuffers[slot] = Some(Framebuffer {
            id,
            node: object.node,
            width,
            height,
            pitch,
        });
        self.next_framebuffer = next;
        Ok(id)
    }

    fn framebuffer_slot(&self, id: u32) -> Result<usize> {
        let mut i = 0;
        while i < self.framebuffers.len() {
            let slot = self.framebuffers[i];
            if matches!(slot, Some(framebuffer) if framebuffer.id == id) {
                return Ok(i);
            }
            i += 1;
        }
        Err(ENOENT)
    }

    pub(crate) fn framebuffer(&self, id: u32) -> Result<Framebuffer> {
        self.framebuffers[self.framebuffer_slot(id)?].ok_or(ENOENT)
    }

    pub(super) fn active_framebuffer(&self, id: u32) -> Result<Framebuffer> {
        match self.closed_active {
            Some(framebuffer) if framebuffer.id == id => Ok(framebuffer),
            _ => self.framebuffer(id),
        }
    }

    pub(super) fn close_fb(&mut self, fs: &mut Vfs<'_>, id: u32, active: bool) -> Result<()> {
        if !active {
            return self.remove_fb(fs, id);
        }
        let slot = self.framebuffer_slot(id)?;
        // Preserve the obligation to release the previously selected backing.
        if self.closed_active.is_some() {
            return Err(EBUSY);
        }
        self.closed_active = self.framebuffers[slot].take();
        Ok(())
    }

    pub(super) fn release_closed_active(&mut self, fs: &mut Vfs<'_>) -> Result<()> {
        if let Some(framebuffer) = self.closed_active {
            fs.release(framebuffer.node)?;
            self.closed_active = None;
        }
        Ok(())
    }

    pub(crate) fn remove_fb(&mut self, fs: &mut Vfs<'_>, id: u32) -> Result<()> {
        let slot = self.framebuffer_slot(id)?;
        let framebuffer = self.framebuffers[slot].ok_or(ENOENT)?;
        fs.release(framebuffer.node)?;
        self.framebuffers[slot] = None;
        Ok(())
    }

    /// Write the available prefix and return the total number of IDs.
    pub(crate) fn framebuffer_ids(&self, out: &mut [u32]) -> usize {
        let framebuffers = self.framebuffers.iter().flatten();
        for (item, framebuffer) in out.iter_mut().zip(framebuffers.clone()) {
            *item = framebuffer.id;
        }
        framebuffers.count()
    }

    /// Drop all OFD references. VM aliases and any separately retained
    /// presenter references have their own lifetime.
    pub(crate) fn clear(&mut self, fs: &mut Vfs<'_>) -> Result<()> {
        let mut result = self.release_closed_active(fs);
        for slot in &mut self.framebuffers {
            if let Some(framebuffer) = *slot {
                match fs.release(framebuffer.node) {
                    Ok(()) => *slot = None,
                    Err(error) => result = result.and(Err(error)),
                }
            }
        }
        for slot in &mut self.objects {
            if let Some(object) = *slot {
                match fs.release(object.node) {
                    Ok(()) => *slot = None,
                    Err(error) => result = result.and(Err(error)),
                }
            }
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dumb(buffers: &mut Buffers, fs: &mut Vfs<'_>) -> Dumb {
        buffers.create(fs, WIDTH, HEIGHT, 32).unwrap()
    }

    fn framebuffer(buffers: &mut Buffers, fs: &mut Vfs<'_>, handle: u32) -> u32 {
        buffers
            .add_fb(fs, handle, WIDTH, HEIGHT, PITCH, FORMAT)
            .unwrap()
    }

    #[test]
    fn closefb_keeps_one_backing_pin_through_a_failed_release_and_retry() {
        let mut ram = vec![0; FRAME_BYTES + PAGE];
        let mut fs = Vfs::new(&mut ram);
        let mut buffers = Buffers::new();
        let buffer = dumb(&mut buffers, &mut fs);
        let first = framebuffer(&mut buffers, &mut fs, buffer.handle);
        let other = framebuffer(&mut buffers, &mut fs, buffer.handle);
        let frame = buffers.framebuffer(first).unwrap();
        buffers.destroy(&mut fs, buffer.handle).unwrap();
        buffers.close_fb(&mut fs, first, true).unwrap();
        assert_eq!(buffers.framebuffer(first), Err(ENOENT));
        assert_eq!(buffers.active_framebuffer(first), Ok(frame));
        assert_eq!(buffers.close_fb(&mut fs, first, true), Err(ENOENT));
        assert_eq!(buffers.close_fb(&mut fs, other, true), Err(EBUSY));
        let mut ids = [0; FB_SLOTS];
        assert_eq!(buffers.framebuffer_ids(&mut ids), 1);
        assert_eq!(ids[0], other);
        buffers.remove_fb(&mut fs, other).unwrap();

        // A fresh VFS has no such inode. Its failed release exercises the
        // error path without consuming the real backing reference.
        let mut unused = [0; PAGE];
        let mut empty = Vfs::new(&mut unused);
        assert!(empty.stat(frame.node).is_err());
        assert_eq!(buffers.release_closed_active(&mut empty), Err(ENOENT));
        assert_eq!(buffers.active_framebuffer(first), Ok(frame));
        assert_eq!(fs.stat(frame.node).unwrap().size, FRAME_BYTES as u64);
        buffers.release_closed_active(&mut fs).unwrap();
        assert_eq!(buffers.active_framebuffer(first), Err(ENOENT));
        assert!(matches!(fs.stat(frame.node), Err(ENOENT)));
        buffers.release_closed_active(&mut fs).unwrap();
        fs.assert_drained();
    }

    #[test]
    fn handles_and_framebuffers_own_independent_references() {
        let mut ram = vec![0; FRAME_BYTES + PAGE];
        let mut fs = Vfs::new(&mut ram);
        let mut buffers = Buffers::new();
        let dumb = dumb(&mut buffers, &mut fs);
        assert_eq!((dumb.pitch, dumb.size), (7680, 8_294_400));
        let cookie = buffers.map_offset(dumb.handle).unwrap();
        let (node, offset) = buffers.mapping(cookie, FRAME_BYTES).unwrap();
        assert_eq!(offset, 0);
        let mut end = [0xff; 4];
        assert_eq!(fs.read_at(node, dumb.size - 4, &mut end), Ok(4));
        assert_eq!(end, [0; 4]);

        let first = framebuffer(&mut buffers, &mut fs, dumb.handle);
        let second = framebuffer(&mut buffers, &mut fs, dumb.handle);
        let mut ids = [0];
        assert_eq!(buffers.framebuffer_ids(&mut ids), 2);
        assert_eq!(ids, [first]);
        buffers.remove_fb(&mut fs, first).unwrap();
        assert_eq!(buffers.framebuffer(first), Err(ENOENT));
        assert_eq!(buffers.mapping(cookie, 16), Ok((node, 0)));
        buffers.destroy(&mut fs, dumb.handle).unwrap();
        assert_eq!(buffers.map_offset(dumb.handle), Err(ENOENT));
        assert_eq!(buffers.mapping(cookie, FRAME_BYTES), Err(EINVAL));
        assert_eq!(buffers.framebuffer(second).unwrap().node, node);
        assert_eq!(fs.stat(node).unwrap().size, dumb.size);
        buffers.remove_fb(&mut fs, second).unwrap();
        assert!(matches!(fs.stat(node), Err(ENOENT)));
        fs.assert_drained();
    }

    #[test]
    fn linear_images_are_page_sized_and_scanout_still_needs_a_complete_frame() {
        assert_eq!(layout(1, 0, 32), Err(EINVAL));
        assert_eq!(layout(u32::MAX, 1, 8), Err(EOVERFLOW));
        assert_eq!(layout(128, u32::MAX, 32), Err(EOVERFLOW));
        assert_eq!(layout(1920, 1088, 32), Ok((7680, 8355840)));
        let mut ram = vec![0; PAGE * 12];
        let mut fs = Vfs::new(&mut ram);
        let mut buffers = Buffers::new();
        let a = buffers.create(&mut fs, 65, 33, 32).unwrap();
        let b = buffers.create(&mut fs, 1, 1, 8).unwrap();
        assert_eq!((a.pitch, a.size), (320, 12288));
        assert_eq!((b.pitch, b.size), (64, 4096));
        let cookie = buffers.map_offset(a.handle).unwrap();
        assert!(buffers.map_offset(b.handle).unwrap() > cookie + a.size);
        assert!(buffers.mapping(cookie, a.size as usize).is_ok());
        assert_eq!(buffers.mapping(cookie, a.size as usize + 1), Err(EINVAL));
        assert_eq!(
            buffers.add_fb(&mut fs, a.handle, WIDTH, HEIGHT, PITCH, FORMAT),
            Err(EINVAL)
        );
        buffers.clear(&mut fs).unwrap();
        fs.assert_drained();
    }

    #[test]
    fn validates_geometry_mmap_and_final_cleanup() {
        let mut ram = vec![0; FRAME_BYTES * 2 + PAGE];
        let mut fs = Vfs::new(&mut ram);
        let mut buffers = Buffers::new();
        assert_eq!(buffers.create(&mut fs, 0, HEIGHT, 32), Err(EINVAL));
        assert_eq!(buffers.create(&mut fs, WIDTH, HEIGHT, 31), Err(EINVAL));
        let first = dumb(&mut buffers, &mut fs);
        let cookie = buffers.map_offset(first.handle).unwrap();
        let (node, _) = buffers.mapping(cookie, 1).unwrap();
        assert_eq!(buffers.mapping(cookie, 0), Err(EINVAL));
        assert_eq!(buffers.mapping(cookie + 1, 1), Err(EINVAL));
        assert_eq!(buffers.mapping(cookie + PAGE as u64, 1), Err(EINVAL));
        assert_eq!(buffers.mapping(cookie, FRAME_BYTES + 1), Err(EINVAL));
        assert_eq!(
            buffers.add_fb(&mut fs, first.handle, WIDTH, HEIGHT, PITCH + 4, FORMAT),
            Err(EINVAL)
        );
        assert_eq!(
            buffers.add_fb(&mut fs, first.handle, WIDTH, HEIGHT, PITCH, FORMAT + 1),
            Err(EINVAL)
        );
        framebuffer(&mut buffers, &mut fs, first.handle);

        // The VM's independently held pin has the same VFS retain/release
        // contract. A final OFD close may leave that pin alive.
        fs.retain(node).unwrap();
        buffers.clear(&mut fs).unwrap();
        assert_eq!(buffers.framebuffer_ids(&mut []), 0);
        assert!(fs.stat(node).is_ok());
        assert_eq!(buffers.mapping(cookie, 1), Err(EINVAL));
        let second = dumb(&mut buffers, &mut fs);
        assert_ne!(first.handle, second.handle);
        assert_ne!(cookie, buffers.map_offset(second.handle).unwrap());
        fs.release(node).unwrap();
        buffers.clear(&mut fs).unwrap();
        buffers.clear(&mut fs).unwrap();
        fs.assert_drained();
    }

    #[test]
    fn failed_allocation_and_exhausted_framebuffer_slots_release_cleanly() {
        let mut tiny = [0; PAGE];
        let mut tiny_fs = Vfs::new(&mut tiny);
        let mut buffers = Buffers::new();
        assert_eq!(buffers.create(&mut tiny_fs, WIDTH, HEIGHT, 32), Err(ENOSPC));
        tiny_fs.assert_drained();

        let mut ram = vec![0; FRAME_BYTES + PAGE];
        let mut fs = Vfs::new(&mut ram);
        let dumb = dumb(&mut buffers, &mut fs);
        for _ in 0..FB_SLOTS {
            framebuffer(&mut buffers, &mut fs, dumb.handle);
        }
        assert_eq!(
            buffers.add_fb(&mut fs, dumb.handle, WIDTH, HEIGHT, PITCH, FORMAT),
            Err(ENOSPC)
        );
        buffers.clear(&mut fs).unwrap();
        fs.assert_drained();
    }

    #[test]
    fn tiled_imports_share_handles_but_never_expose_linear_pixels() {
        let mut ram = vec![0; FRAME_BYTES + PAGE];
        let mut fs = Vfs::new(&mut ram);
        let mut buffers = Buffers::new();
        let node = fs.memfd(b"tiled", memfd::ALLOW_SEALING).unwrap().node();
        let size = FRAME_BYTES as u64;
        fs.truncate(node, size).unwrap();

        let handle = buffers.import_buffer(&mut fs, node, size, false).unwrap();
        assert_eq!(buffers.handle_node(handle), Ok(node));
        assert_eq!(
            buffers.import_buffer(&mut fs, node, size, false),
            Ok(handle)
        );
        assert_eq!(
            buffers.import_buffer(&mut fs, node, size, true),
            Err(EINVAL)
        );
        assert_eq!(buffers.map_offset(handle), Err(EINVAL));
        assert_eq!(buffers.mapping(PAGE as u64, FRAME_BYTES), Err(EINVAL));
        assert_eq!(
            buffers.add_fb(&mut fs, handle, WIDTH, HEIGHT, PITCH, FORMAT),
            Err(EINVAL)
        );
        fs.release(node).unwrap();
        buffers.destroy(&mut fs, handle).unwrap();
        assert_eq!(fs.stat(node), Err(ENOENT));
        fs.assert_drained();
    }

    #[test]
    fn imports_require_sized_memfds_and_respect_the_handle_limit() {
        use crate::vfs::ROOT;

        let mut ram = vec![0; PAGE * (DUMB_SLOTS + 2)];
        let mut fs = Vfs::new(&mut ram);
        let mut buffers = Buffers::new();
        let size = PAGE as u64;
        assert_eq!(
            buffers.import_buffer(&mut fs, ROOT, size, true),
            Err(EINVAL)
        );
        let memfd = fs.memfd(b"import", memfd::ALLOW_SEALING).unwrap().node();
        assert_eq!(
            buffers.import_buffer(&mut fs, memfd, size, true),
            Err(EINVAL)
        );
        fs.truncate(memfd, size).unwrap();
        assert_eq!(
            buffers.import_buffer(&mut fs, memfd, size - 1, true),
            Err(EINVAL)
        );
        assert_eq!(
            buffers.import_buffer(&mut fs, memfd, size * 2, true),
            Err(EINVAL)
        );
        assert!(!buffers.owns_node(memfd));

        let handle = buffers.import_buffer(&mut fs, memfd, size, true).unwrap();
        assert_eq!(buffers.map_offset(handle), Ok(size));
        for _ in 1..DUMB_SLOTS {
            buffers.create(&mut fs, 1, 1, 32).unwrap();
        }
        assert_eq!(
            buffers.import_buffer(&mut fs, memfd, size, true),
            Ok(handle)
        );
        let extra = fs.memfd(b"extra", memfd::ALLOW_SEALING).unwrap().node();
        fs.truncate(extra, size).unwrap();
        assert_eq!(
            buffers.import_buffer(&mut fs, extra, size, true),
            Err(ENOSPC)
        );
        fs.release(extra).unwrap();
        assert_eq!(fs.stat(extra), Err(ENOENT));

        fs.release(memfd).unwrap();
        buffers.clear(&mut fs).unwrap();
        assert_eq!(fs.stat(memfd), Err(ENOENT));
        fs.assert_drained();
    }
}
