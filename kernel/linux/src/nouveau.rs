//! Linux render node for the integrated Xavier GPU. Each open description
//! owns its NVIF objects, VM and syncobjs. The display card stays separate.
extern crate alloc;

pub mod bindings;
pub mod device;
pub mod gem;
pub mod submit;
pub mod syncobj;

use self::alloc::{rc::Rc, vec::Vec};
use crate::{
    fd::{MAX_OFD, Target},
    vfs::{Node, Result},
};
use device::{Channel, ChannelRequest, Channels, Class, Engine, EngineObject, VmWindow};
use syncobj::{Outcome, UserMemory};

pub const VERSION: u32 = 0xc040_6400;
pub const GET_CAP: u32 = 0xc010_640c;
pub const SYNCOBJ_HANDLE_TO_FD: u32 = 0xc010_64c1;
pub const SYNCOBJ_FD_TO_HANDLE: u32 = 0xc010_64c2;
pub const MAX: usize = device::MAX;
pub const USER_END: u64 = 1 << 39;
/// Keep one entry for kernel completion and one empty ring slot.
pub const PUSHES: u32 = 126;

pub type Ranges = bindings::Bindings<Rc<usize>>;

/// Work is serialized. A successful call includes any required TLB flush
/// and visibility of GPU output to all coherent CPU mappings.
pub trait Queue: UserMemory {
    fn install(&mut self, ofd: usize, ranges: &Ranges) -> Result<()>;
    fn execute(
        &mut self,
        ofd: usize,
        channel: u32,
        ranges: &Ranges,
        pushes: &[submit::Push],
    ) -> Result<()>;
}

pub fn sizes(request: u32) -> Result<(usize, usize)> {
    match request {
        VERSION => Ok((64, 64)),
        GET_CAP | SYNCOBJ_HANDLE_TO_FD | SYNCOBJ_FD_TO_HANDLE => Ok((16, 16)),
        _ if gem::sizes(request).is_ok() => gem::sizes(request),
        _ if submit::sizes(request).is_ok() => submit::sizes(request),
        _ if syncobj::sizes(request).is_ok() => syncobj::sizes(request),
        _ => device::sizes(request),
    }
}

fn arg(data: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(data[at..at + 8].try_into().unwrap())
}

fn version(data: &mut [u8], user: &mut impl UserMemory) -> Result<()> {
    // The Nouveau ABI version is distinct from Keruba's kernel release.
    for (at, text) in [
        (16, b"nouveau".as_slice()),
        (32, b"20270102".as_slice()),
        (48, b"Keruba GV11B render".as_slice()),
    ] {
        let address = arg(data, at + 8);
        let copied = arg(data, at).min(text.len() as u64) as usize;
        if address != 0 && copied != 0 {
            user.write(address, &text[..copied])?;
        }
        data[at..at + 8].copy_from_slice(&(text.len() as u64).to_le_bytes());
    }
    for (i, value) in [1u32, 3, 1, 0].into_iter().enumerate() {
        data[4 * i..4 * i + 4].copy_from_slice(&value.to_le_bytes());
    }
    Ok(())
}

const fn class(id: i32) -> Class {
    Class {
        id,
        min_version: -1,
        max_version: -1,
    }
}

const CLASSES: &[Class] = &[
    class(0x902d),
    class(0xa140),
    class(0xc397),
    class(0xc3c0),
    class(0xc3b5),
];

// This endpoint is installed only after the board and graphics topology
// checks, first GR submit and release of the boot queue have succeeded.
fn config(revision: u8, available: u64) -> device::Config<'static> {
    let mut chip = [0; 16];
    chip[..5].copy_from_slice(b"GV11B");
    let mut name = [0; 64];
    name[..11].copy_from_slice(b"GV11B Tegra");
    device::Config {
        identity: device::Identity {
            platform: 4,
            chipset: 0x15b,
            revision,
            family: 0x0b,
            chip,
            name,
            pci_vendor: 0,
            pci_device: 0,
            bus_type: 3,
        },
        vram_size: 0,
        vram_usable: 0,
        gart_available: available,
        vram_used: Some(0),
        graph_units: (4 << 8) | 1,
        // PTIMER is inaccessible while the device is powered off.
        timer_ns: None,
        exec_push_max: Some(PUSHES),
        vram_bar_size: None,
        has_bo_usage: true,
        has_pageflip: false,
        // GEM_INFO preserves the allocation's tile mode and kind through
        // PRIME. VM_BIND installs its requested kind in each Volta PTE.
        has_vma_tilemode: true,
        graphics_classes: CLASSES,
        copy_classes: &[],
    }
}

/// Logical channel IDs are local to an open description. Hardware slots
/// are assigned at first EXEC, so discovery opens need no physical context.
#[derive(Default)]
struct Slot {
    live: u8,
    // A closed lane can retain a saved context until its peer exits.
    // Never assign a stale context to a fresh channel.
    used: u8,
    retire: bool,
}

const GR: Channel = Channel {
    id: 1,
    pushbuf_domains: 4,
    notifier_handle: 0,
};

impl Slot {
    fn owned(&self, channel: Channel) -> Result<()> {
        if (1..=2).contains(&channel.id) && self.live & (1 << (channel.id - 1)) != 0 {
            Ok(())
        } else {
            Err(2)
        }
    }
}

impl Channels for Slot {
    fn allocate(&mut self, request: ChannelRequest) -> Result<Channel> {
        if self.used == 3 {
            return Err(16);
        }
        if request.engine != Engine::Graphics
            || request.vm
                != Some(VmWindow {
                    kernel_start: USER_END,
                    kernel_end: device::VA_END,
                })
        {
            return Err(22);
        }
        let index = self.used.trailing_ones();
        self.used |= 1 << index;
        self.live |= 1 << index;
        Ok(Channel {
            id: index as u16 + 1,
            ..GR
        })
    }

    fn free(&mut self, channel: Channel) -> Result<()> {
        self.owned(channel)?;
        self.live &= !(1 << (channel.id - 1));
        if self.live == 0 {
            self.used = 0;
            self.retire = true;
        }
        Ok(())
    }

    // Volta selects stateless engine classes with SET_OBJECT in the
    // command stream. The actual NVIF object records live in Device.
    fn create_object(&mut self, channel: Channel, _: EngineObject) -> Result<()> {
        self.owned(channel)
    }
    fn delete_object(&mut self, channel: Channel, _: EngineObject) -> Result<()> {
        self.owned(channel)
    }
}

struct Client {
    ofd: usize,
    device: device::Device,
    channel: Slot,
    sync: syncobj::Table,
    buffers: gem::Table<Rc<usize>>,
    calls: u64,
    bindings: Ranges,
}

pub struct Render {
    node: Node,
    revision: u8,
    clients: Vec<Client>,
    // Closing a descriptor table may retire more than one device before
    // the dispatcher next runs. Record every owner without allocating.
    retiring: [u64; MAX_OFD.div_ceil(64)],
    offsets: gem::MmapOffsets,
    reap: bool,
}

#[derive(Clone, Copy)]
pub struct Call {
    pub ofd: usize,
    pub request: u32,
    pub available: u64,
    pub now_ns: u64,
    pub retry: Option<u64>,
}

impl Render {
    pub fn new(node: Node, revision: u8) -> Self {
        Self {
            node,
            revision,
            clients: Vec::new(),
            retiring: [0; MAX_OFD.div_ceil(64)],
            offsets: gem::MmapOffsets::new(),
            reap: false,
        }
    }

    pub fn node(&self) -> Node {
        self.node
    }

    pub fn matches(&self, target: Target) -> bool {
        target == Target::File(self.node)
    }

    pub fn idle(&self) -> bool {
        self.clients.is_empty()
    }

    pub fn open(&mut self, ofd: usize, mode: u32) -> Result<()> {
        if ofd >= MAX_OFD {
            return Err(9);
        }
        if mode != 2 {
            return Err(13);
        }
        if self.clients.iter().any(|c| c.ofd == ofd) {
            return Err(16);
        }
        self.clients.try_reserve(1).map_err(|_| 12)?;
        self.clients.push(Client {
            ofd,
            device: device::Device::new(),
            channel: Slot::default(),
            sync: syncobj::Table::new(),
            buffers: gem::Table::new(),
            calls: 0,
            bindings: Ranges::new(),
        });
        Ok(())
    }

    /// The index is borrowed through the open description for this syscall.
    pub fn mapping(&self, ofd: usize, cookie: u64, len: usize) -> Result<(usize, u64)> {
        let c = self.clients.iter().find(|c| c.ofd == ofd).ok_or(9)?;
        let m = c.buffers.mapping(cookie, len as u64)?;
        Ok((*m.buffer.backing.object, m.byte_offset))
    }

    pub fn release(&mut self, ofd: usize) {
        if let Some(i) = self.clients.iter().position(|c| c.ofd == ofd) {
            let mut c = self.clients.swap_remove(i);
            c.device
                .close(&mut c.channel)
                .expect("owned render channel");
            if c.channel.retire {
                self.retiring[ofd / 64] |= 1 << (ofd % 64);
            }
            self.reap = true;
        }
    }

    pub fn take_retirement(&mut self) -> Option<usize> {
        for (index, word) in self.retiring.iter_mut().enumerate() {
            if *word != 0 {
                let bit = word.trailing_zeros() as usize;
                *word &= *word - 1;
                return Some(index * 64 + bit);
            }
        }
        None
    }

    pub fn export(&self, ofd: usize, handle: u32) -> Result<crate::fd::prime::Buffer> {
        let c = self.clients.iter().find(|c| c.ofd == ofd).ok_or(9)?;
        let (layout, pages) = c.buffers.export(handle)?;
        Ok(crate::fd::prime::Buffer { layout, pages })
    }

    pub fn import(&mut self, ofd: usize, b: crate::fd::prime::Buffer) -> Result<u32> {
        let c = self.clients.iter_mut().find(|c| c.ofd == ofd).ok_or(9)?;
        c.buffers.import(&mut self.offsets, b.layout, b.pages)
    }

    pub fn sync_counts(&self, ofd: usize) -> Option<(usize, usize)> {
        Some(self.clients.iter().find(|c| c.ofd == ofd)?.sync.counts())
    }

    /// The board UART is synchronous. Sample successful requests so
    /// per-frame fence and binding traffic doesn't pace the compositor.
    pub fn trace_request(&mut self, ofd: usize, request: u32) -> bool {
        let Some(client) = self.clients.iter_mut().find(|c| c.ofd == ofd) else {
            return true;
        };
        client.calls = client.calls.wrapping_add(1);
        client.calls <= 12
            || client.calls.is_multiple_of(1024)
            || matches!(
                request,
                device::CHANNEL_ALLOC | device::CHANNEL_FREE | device::VM_INIT
            )
    }

    pub fn take_reap(&mut self) -> bool {
        core::mem::take(&mut self.reap)
    }

    pub fn gem<B: gem::Backend<Object = Rc<usize>>>(
        &mut self,
        call: Call,
        data: &mut [u8],
        backend: &mut B,
        copyout: impl FnOnce(&mut B, &[u8]) -> Result<()>,
    ) -> Result<()> {
        let c = self
            .clients
            .iter_mut()
            .find(|c| c.ofd == call.ofd)
            .ok_or(9)?;
        // PRIME imports belong to the open file, even if it never creates
        // a GPU address space. wlroots opens a separate render file just
        // to import and close proposed DMA-BUFs. CLOSE still looks up the
        // handle in this file's table and drops only that reference.
        if call.request != gem::CLOSE && c.device.vm().is_none() {
            return Err(22);
        }
        // Both a failed NEW reply and a CLOSE may drop the last strong pin.
        self.reap |= matches!(call.request, gem::NEW | gem::CLOSE);
        c.buffers
            .ioctl(call.request, data, &self.offsets, backend, copyout)?;
        if call.request == gem::NEW {
            c.device.mark_gem_allocated();
        }
        Ok(())
    }

    /// Only sync_file snapshots are supported. An opaque syncobj fd
    /// would instead have to track future replacements of the fence.
    pub fn sync_file(&mut self, ofd: usize, data: &[u8], import: bool) -> Result<()> {
        if data.len() != 16 || data[4..8] != 1u32.to_le_bytes() || data[12..16] != [0; 4] {
            return Err(22);
        }
        let c = self.clients.iter_mut().find(|c| c.ofd == ofd).ok_or(9)?;
        let point = syncobj::Point::Binary(u32::from_le_bytes(data[..4].try_into().unwrap()));
        if import {
            c.sync.signal_completed(&[point])
        } else if c.sync.dependencies_ready(&[point])? {
            Ok(())
        } else {
            // Future asynchronous jobs will require an actual fence waiter.
            Err(95)
        }
    }

    pub fn submit(&mut self, call: Call, data: &[u8], queue: &mut impl Queue) -> Result<Outcome> {
        let c = self
            .clients
            .iter_mut()
            .find(|c| c.ofd == call.ofd)
            .ok_or(9)?;
        let vm = c.device.vm().ok_or(22)?;
        match call.request {
            submit::VM_BIND => {
                let job = submit::parse_bind(data, vm, queue)?;
                c.sync.check_signals(&job.signals)?;
                if !c.sync.dependencies_ready(&job.waits)? {
                    return Err(16);
                }
                let plan = c.bindings.plan(&job.ops, |handle| {
                    let buf = c.buffers.lookup(handle)?;
                    if buf.allocation.placement != gem::Placement::Gart {
                        return Err(22);
                    }
                    Ok((buf.backing.object.clone(), buf.allocation.size))
                })?;
                // Preserve old pins until no TLB can reference the previous mappings.
                queue.install(c.ofd, &plan)?;
                c.bindings = plan;
                self.reap = true;
                c.sync.signal_completed(&job.signals)?;
            }
            submit::EXEC => {
                let job = submit::parse_exec(data, vm, PUSHES as usize, queue)?;
                if !c.device.has_channel(job.channel) {
                    return Err(2);
                }
                c.sync.check_signals(&job.signals)?;
                if !c.sync.dependencies_ready(&job.waits)? {
                    return Err(16);
                }
                for push in &job.pushes {
                    c.bindings.walk(push.va, push.bytes.into(), |span| {
                        if span.kind == 0 { Ok(()) } else { Err(22) }
                    })?;
                }
                queue.execute(c.ofd, job.channel, &c.bindings, &job.pushes)?;
                c.sync.signal_completed(&job.signals)?;
            }
            _ => return Err(25),
        }
        Ok(Outcome::Complete)
    }

    pub fn ioctl(
        &mut self,
        call: Call,
        data: &mut [u8],
        user: &mut impl UserMemory,
    ) -> Result<Outcome> {
        let req = call.request;
        if sizes(req)?.0 != data.len() {
            return Err(22);
        }
        let c = self
            .clients
            .iter_mut()
            .find(|c| c.ofd == call.ofd)
            .ok_or(9)?;
        match req {
            VERSION => version(data, user)?,
            GET_CAP => {
                let value = match arg(data, 0) {
                    0x13 | 0x14 => 1u64, // binary and timeline syncobjs
                    5 => 3,              // PRIME import and export
                    1 | 2 | 3 | 4 | 7 | 8 | 9 | 0x10 | 0x11 | 0x12 => 0,
                    6 => 1, // monotonic timestamps
                    _ => return Err(22),
                };
                data[8..16].copy_from_slice(&value.to_le_bytes());
            }
            _ if syncobj::sizes(req).is_ok() => {
                return match call.retry {
                    Some(deadline) => c.sync.retry_ioctl(req, data, user, call.now_ns, deadline),
                    None => c.sync.ioctl(req, data, user, call.now_ns),
                };
            }
            _ => {
                let result = c.device.ioctl(
                    req,
                    data,
                    &config(self.revision, call.available),
                    &mut c.channel,
                );
                if core::mem::take(&mut c.channel.retire) {
                    self.retiring[c.ofd / 64] |= 1 << (c.ofd % 64);
                }
                result?;
            }
        }
        Ok(Outcome::Complete)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Strings([u8; 32]);
    impl UserMemory for Strings {
        fn read(&mut self, _: u64, _: &mut [u8]) -> Result<()> {
            Err(14)
        }
        fn write(&mut self, address: u64, src: &[u8]) -> Result<()> {
            let s = self.0.get_mut(address as usize..).ok_or(14)?;
            s.get_mut(..src.len()).ok_or(14)?.copy_from_slice(src);
            Ok(())
        }
    }

    fn call(ofd: usize, request: u32) -> Call {
        Call {
            ofd,
            request,
            now_ns: 10,
            available: 16 << 20,
            retry: None,
        }
    }

    #[test]
    fn prime_only_file_releases_imports_without_creating_a_gpu_vm() {
        struct ReleaseOnly(usize);
        impl gem::Backend for ReleaseOnly {
            type Object = Rc<usize>;
            fn allocate(&mut self, _: gem::Allocation) -> Result<gem::Backing<Self::Object>> {
                unreachable!()
            }
            fn release(&mut self, _: Self::Object) {
                self.0 += 1;
            }
            fn cpu_prepare(&mut self, _: &Self::Object, _: bool, _: u64) -> Result<bool> {
                unreachable!()
            }
            fn cpu_finish(&mut self, _: &Self::Object) -> Result<()> {
                unreachable!()
            }
        }
        let mut node = Render::new(crate::vfs::ROOT, 0xa1);
        let mut hw = ReleaseOnly(0);
        node.open(17, 2).unwrap();
        node.open(18, 2).unwrap();
        let pages = crate::fd::prime::Buffer {
            layout: gem::Allocation::linear_kms(4096).unwrap(),
            pages: Rc::new(4),
        };
        let other = node.import(18, pages.clone()).unwrap();
        for i in 0..256 {
            let handle = node.import(17, pages.clone()).unwrap();
            assert_eq!(node.import(17, pages.clone()), Ok(handle));
            assert_eq!(Rc::strong_count(&pages.pages), 3);
            let mut close = [0u8; 8];
            close[..4].copy_from_slice(&handle.to_le_bytes());
            node.gem(
                call(17, gem::CLOSE),
                &mut close,
                &mut hw,
                |_, _| unreachable!(),
            )
            .unwrap();
            assert!(node.take_reap());
            assert_eq!(
                node.gem(
                    call(17, gem::CLOSE),
                    &mut close,
                    &mut hw,
                    |_, _| unreachable!()
                ),
                Err(22)
            );
            assert_eq!(hw.0, i + 1);
            assert_eq!(Rc::strong_count(&pages.pages), 2);
            assert!(Rc::ptr_eq(
                &node.export(18, other).unwrap().pages,
                &pages.pages
            ));
        }
        assert_eq!(
            node.gem(
                call(17, gem::NEW),
                &mut [0; 48],
                &mut hw,
                |_, _| unreachable!()
            ),
            Err(22)
        );
        node.release(17);
        node.release(18);
        assert_eq!(Rc::strong_count(&pages.pages), 1);
        assert_eq!(node.take_retirement(), None);
        assert!(node.idle());
    }

    #[test]
    fn fence_export_needs_a_completed_point_and_import_sets_a_binary_point() {
        let mut node = Render::new(crate::vfs::ROOT, 0xa1);
        node.open(7, 2).unwrap();
        let mut obj = [0; 8];
        node.ioctl(call(7, syncobj::CREATE), &mut obj, &mut Strings([0; 32]))
            .unwrap();
        let mut args = [0; 16];
        args[..4].copy_from_slice(&obj[..4]);
        assert_eq!(node.sync_file(7, &args, true), Err(22));
        args[4] = 1;
        assert_eq!(node.sync_file(7, &args, false), Err(22));
        let point = syncobj::Point::Binary(u32::from_le_bytes(obj[..4].try_into().unwrap()));
        let fence = node.clients[0].sync.publish_pending(&[point]).unwrap();
        assert_eq!(node.sync_file(7, &args, false), Err(95));
        node.clients[0].sync.complete(fence).unwrap();
        assert_eq!(node.sync_file(7, &args, false), Ok(()));
        assert_eq!(node.sync_file(7, &args, true), Ok(()));
        assert_eq!(node.sync_file(8, &args, true), Err(9));
        args[12] = 1;
        assert_eq!(node.sync_file(7, &args, true), Err(22));
        node.release(7);
    }

    #[test]
    fn counted_version_and_sync_capabilities() {
        let mut node = Render::new(crate::vfs::ROOT, 0xa1);
        node.open(17, 2).unwrap();
        let mut strings = Strings([0x55; 32]);
        let mut data = [0; 64];
        data[16] = 4;
        data[24] = 8;
        node.ioctl(call(17, VERSION), &mut data, &mut strings)
            .unwrap();
        assert_eq!(arg(&data, 16), 7);
        assert_eq!(&strings.0[8..13], b"nouvU");
        assert_eq!(arg(&data, 0), (3 << 32) | 1);
        assert_eq!(arg(&data, 8), 1);
        let mut query = [0; 16];
        query[0] = 20; // NOUVEAU_GETPARAM_HAS_VMA_TILEMODE
        node.ioctl(call(17, device::GETPARAM), &mut query, &mut strings)
            .unwrap();
        assert_eq!(arg(&query, 8), 1);
        for (cap, expected) in [(0x13, 1), (0x14, 1), (5, 3)] {
            let mut param = [0; 16];
            param[0] = cap;
            node.ioctl(call(17, GET_CAP), &mut param, &mut strings)
                .unwrap();
            assert_eq!(arg(&param, 8), expected);
        }
        node.release(17);
        assert!(node.idle());
    }

    #[test]
    fn clients_can_use_the_same_two_channel_ids_and_retire_independently() {
        let mut node = Render::new(crate::vfs::ROOT, 0xa1);
        let mut user = Strings([0; 32]);
        assert_eq!(node.open(MAX_OFD, 2), Err(9));
        for fd in [3, 4, 65] {
            node.open(fd, 2).unwrap();
            let mut vm = [0; 16];
            vm[..8].copy_from_slice(&USER_END.to_le_bytes());
            vm[8..].copy_from_slice(&USER_END.to_le_bytes());
            node.ioctl(call(fd, device::VM_INIT), &mut vm, &mut user)
                .unwrap();
        }
        let mut alloc =
            |r: &mut Render, fd| r.ioctl(call(fd, device::CHANNEL_ALLOC), &mut [0; 88], &mut user);
        alloc(&mut node, 3).unwrap();
        alloc(&mut node, 3).unwrap();
        assert_eq!(alloc(&mut node, 3), Err(16));
        alloc(&mut node, 4).unwrap();
        alloc(&mut node, 4).unwrap();
        alloc(&mut node, 65).unwrap();
        assert_eq!(node.take_retirement(), None);
        node.ioctl(
            call(4, device::CHANNEL_FREE),
            &mut 1u32.to_le_bytes(),
            &mut user,
        )
        .unwrap();
        assert_eq!(node.take_retirement(), None);
        node.release(65);
        node.release(3);
        assert_eq!(node.take_retirement(), Some(3));
        assert_eq!(node.take_retirement(), Some(65));
        assert_eq!(node.take_retirement(), None);
        node.ioctl(
            call(4, device::CHANNEL_FREE),
            &mut 2u32.to_le_bytes(),
            &mut user,
        )
        .unwrap();
        assert_eq!(node.take_retirement(), Some(4));
        node.release(4);
        assert_eq!(node.take_retirement(), None);
        assert!(node.idle());
    }
}
