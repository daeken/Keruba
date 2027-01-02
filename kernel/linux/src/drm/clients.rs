//! The first card open owns the CRTC. A compositor can reopen card0
//! to give GBM or EGL a private GEM namespace. Reopening the device never
//! duplicates the display owner's handle table or its pending flip.
//!
//! See Linux v6.12 drivers/gpu/drm/{drm_auth,drm_ioctl}.c. Legacy
//! AUTH_MAGIC records an authenticated client of the current master.
//! A private dumb handle and PRIME transfer do not require DRM_AUTH.

use super::{Action, Box, Buffers, Device, EACCES, EBUSY, FB_SLOTS, Node, Result, Vfs, abi};

pub const GET_MAGIC: u32 = 0x8004_6402;
pub const AUTH_MAGIC: u32 = 0x4004_6411;
pub const CREATE_LEASE: u32 = 0xc018_64c6;

const EINVAL: i32 = 22;
const EOPNOTSUPP: i32 = 95;
const AUX_FILES: usize = 7;

#[derive(Default)]
struct Grant {
    magic: u32,
    // Set once by AUTH_MAGIC. This does not confer display ownership.
    authenticated: bool,
}

struct Client {
    ofd: usize,
    generation: u64,
    universal: bool,
    grant: Grant,
    buffers: Buffers,
}

#[derive(Default)]
pub(super) struct Clients {
    primary: Grant,
    other: [Option<Box<Client>>; AUX_FILES],
    last_magic: u32,
}

impl Clients {
    pub(super) fn open_owner(&mut self) {
        self.primary = Grant::default();
    }

    pub(super) fn open(&mut self, ofd: usize, generation: u64) -> Result<()> {
        let slot = self.other.iter_mut().find(|s| s.is_none()).ok_or(EBUSY)?;
        *slot = Some(Box::new(Client {
            ofd,
            generation,
            universal: false,
            grant: Grant::default(),
            buffers: Buffers::new(),
        }));
        Ok(())
    }

    pub(super) fn release(&mut self, ofd: usize, fs: &mut Vfs<'_>) -> Result<()> {
        if let Some(slot) = self
            .other
            .iter_mut()
            .find(|slot| slot.as_ref().is_some_and(|c| c.ofd == ofd))
        {
            slot.as_mut().unwrap().buffers.clear(fs)?;
            *slot = None;
        }
        Ok(())
    }

    pub(super) fn idle(&self) -> bool {
        self.other.iter().all(Option::is_none)
    }

    fn get(&self, ofd: usize) -> Result<&Client> {
        self.other
            .iter()
            .flatten()
            .find(|c| c.ofd == ofd)
            .map(Box::as_ref)
            .ok_or(EACCES)
    }

    fn get_mut(&mut self, ofd: usize) -> Result<&mut Client> {
        self.other
            .iter_mut()
            .flatten()
            .find(|c| c.ofd == ofd)
            .map(Box::as_mut)
            .ok_or(EACCES)
    }

    #[cfg(any(test, keruba_gv11b_gr))]
    pub(super) fn owns_node(&self, node: Node) -> bool {
        self.other
            .iter()
            .flatten()
            .any(|c| c.buffers.owns_node(node))
    }
}

impl Device {
    pub fn display_file(&self, ofd: usize) -> bool {
        self.owner == Some(ofd)
    }

    pub fn contains(&self, ofd: usize) -> bool {
        self.display_file(ofd) || self.clients.get(ofd).is_ok()
    }

    // An old open description may still own buffers after master close.
    // Its grants don't follow a new display owner, even on OFD slot reuse.
    pub fn get_magic(&mut self, ofd: usize) -> Result<u32> {
        let owner = self.display_file(ofd);
        let current = if owner {
            self.clients.primary.magic
        } else {
            let file = self.clients.get(ofd)?;
            if self.owner.is_none() || file.generation != self.generation {
                return Err(EACCES);
            }
            file.grant.magic
        };
        if current != 0 {
            return Ok(current);
        }
        let magic = self.clients.last_magic.checked_add(1).ok_or(28)?;
        self.clients.last_magic = magic;
        if owner {
            self.clients.primary.magic = magic;
        } else {
            self.clients.get_mut(ofd)?.grant.magic = magic;
        }
        Ok(magic)
    }

    pub fn auth_magic(&mut self, ofd: usize, magic: u32) -> Result<()> {
        if !self.display_file(ofd) || !self.master {
            return Err(EACCES);
        }
        if magic == 0 {
            return Err(EINVAL);
        }
        let grant = if self.clients.primary.magic == magic {
            &mut self.clients.primary
        } else {
            &mut self
                .clients
                .other
                .iter_mut()
                .flatten()
                .find(|c| c.generation == self.generation && c.grant.magic == magic)
                .ok_or(EINVAL)?
                .grant
        };
        if grant.authenticated {
            return Err(EINVAL);
        }
        grant.authenticated = true;
        Ok(())
    }

    pub fn create_lease(&self, ofd: usize) -> Result<()> {
        if !self.display_file(ofd) || !self.master {
            return Err(EACCES);
        }
        // No delegated modesetting. libdrm clients may open a separate
        // non-master primary file instead.
        Err(EOPNOTSUPP)
    }

    pub fn state_for<'a>(
        &self,
        ofd: usize,
        ids: &'a mut [u32; FB_SLOTS],
    ) -> Result<abi::State<'a>> {
        let mut state = self.state(ids);
        if !self.display_file(ofd) {
            let client = self.clients.get(ofd)?;
            state.universal = client.universal;
            state.framebuffers = &[];
        }
        Ok(state)
    }

    fn buffers_for(&self, ofd: usize) -> Result<&Buffers> {
        if self.display_file(ofd) {
            Ok(&self.buffers)
        } else {
            Ok(&self.clients.get(ofd)?.buffers)
        }
    }

    pub fn mapping_for(&self, ofd: usize, cookie: u64, len: usize) -> Result<(Node, usize)> {
        self.buffers_for(ofd)?.mapping(cookie, len)
    }

    #[cfg(any(test, keruba_gv11b_gr))]
    pub fn handle_node_for(&self, ofd: usize, handle: u32) -> Result<Node> {
        self.buffers_for(ofd)?.handle_node(handle)
    }

    #[cfg(any(test, keruba_gv11b_gr))]
    pub fn import_for(
        &mut self,
        ofd: usize,
        fs: &mut Vfs<'_>,
        node: Node,
        size: u64,
        linear: bool,
    ) -> Result<u32> {
        if self.display_file(ofd) {
            self.buffers.import_buffer(fs, node, size, linear)
        } else {
            self.clients
                .get_mut(ofd)?
                .buffers
                .import_buffer(fs, node, size, linear)
        }
    }

    /// Only non-display operations can be issued by an allocator file.
    pub fn apply_client(
        &mut self,
        ofd: usize,
        fs: &mut Vfs<'_>,
        action: Action,
        data: &mut [u8],
    ) -> Result<()> {
        let file = self.clients.get_mut(ofd)?;
        match action {
            Action::Complete => Ok(()),
            Action::Universal(enable) => {
                file.universal = enable;
                Ok(())
            }
            Action::SetMaster => Err(EBUSY),
            Action::CloseFb { fb } => file.buffers.remove_fb(fs, fb),
            _ => file.buffers.object_action(fs, action, data),
        }
    }
}

impl Buffers {
    pub(super) fn object_action(
        &mut self,
        fs: &mut Vfs<'_>,
        action: Action,
        data: &mut [u8],
    ) -> Result<()> {
        match action {
            Action::CreateDumb { width, height, bpp } => {
                let obj = self.create(fs, width, height, bpp)?;
                abi::dumb_created(data, obj.handle, obj.pitch, obj.size)
            }
            Action::MapDumb { handle } => abi::dumb_mapped(data, self.map_offset(handle)?),
            Action::DestroyDumb { handle } | Action::CloseGem { handle } => {
                self.destroy(fs, handle)
            }
            _ => Err(EACCES),
        }
    }
}
