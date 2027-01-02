//! R32 Tegra GPU file interfaces on the measured Xavier board.
//!
//! This ABI is independent of DRM. Device opens are matched by inode
//! generation and address spaces are leased by open file descriptions.
extern crate alloc;

use self::alloc::vec::Vec;
use crate::{
    fd::Target,
    vfs::{Node, Result},
};
use address_space::AddressSpace;
use discovery::Endpoint;

pub mod address_space;
pub mod channel;
pub mod discovery;
pub mod events;
pub mod host;
pub mod mapping;
pub mod notify;
pub mod nvmap;
pub mod queues;
mod syncpoint_math;
pub mod vm;

use crate::fd::MAX_OFD;
/// Reserve separate keys on the shared hardware for Tegra AS owners.
pub const fn hardware_owner(ofd: usize) -> usize {
    MAX_OFD + ofd
}

pub const L3_GET: u32 = 0x8018_4301;
pub const SYSTEM_HEAP: u32 = 1 << 30;
pub const FLUSH_L2: u32 = 0xc005_470c;

/// R32 nvgpu_gpu_l2_fb_args. Invalidation requires prior writeback.
/// https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/os/linux/ioctl_ctrl.c#L602-L645
#[derive(Debug, PartialEq, Eq)]
pub struct Flush {
    pub l2: bool,
    pub invalidate: bool,
    pub fb: bool,
}

impl Flush {
    pub fn decode(raw: &[u8]) -> Result<Self> {
        // LP64 __packed bitfields use one byte, then a reserved u32.
        let &[word, 0, 0, 0, 0] = raw else {
            return Err(22);
        };
        if !matches!(word, 1 | 3 | 4 | 5 | 7) {
            return Err(22);
        }
        Ok(Self {
            l2: word & 1 != 0,
            invalidate: word & 2 != 0,
            fb: word & 4 != 0,
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Service {
    Control(Endpoint),
    Cache,
    Space(usize),
    Tsg(usize),
    Channel(usize),
    HostPoll,
    TsgEvent,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Anonymous {
    AddressSpace,
    Tsg,
    Channel,
    HostPoll,
    TsgEvent,
}

impl Anonymous {
    pub const fn proc_name(self) -> &'static [u8] {
        match self {
            Self::AddressSpace => b"anon_inode:[nvhost-as-gpu]",
            Self::Tsg => b"anon_inode:[nvgpu-gv11b-tsg]",
            Self::Channel => b"anon_inode:[nvhost-17000000.gv11b]",
            Self::HostPoll => b"anon_inode:[nvhost-ctrl-poll]",
            Self::TsgEvent => b"anon_inode:[nvgpu-event]",
        }
    }

    pub fn service(self, ofd: usize) -> Service {
        match self {
            Self::AddressSpace => Service::Space(ofd),
            Self::Tsg => Service::Tsg(ofd),
            Self::Channel => Service::Channel(ofd),
            Self::HostPoll => Service::HostPoll,
            Self::TsgEvent => Service::TsgEvent,
        }
    }
}

pub struct Nodes {
    pub gpu: Node,
    pub host: Node,
    pub nvmap: Node,
    pub cache: Node,
}

pub struct Driver {
    nodes: Nodes,
    pub notifications: notify::Notifications,
    pub events: events::Events,
    spaces: Vec<(usize, vm::Vm)>,
    channels: Vec<queues::Channel>,
    groups: Vec<queues::Group>,
    controls: Vec<(usize, alloc::rc::Rc<usize>)>,
    next_token: u32,
    counters: Vec<queues::Counter>,
    reap: bool,
    retiring: [u64; MAX_OFD.div_ceil(64)],
}

impl Driver {
    pub fn new(nodes: Nodes) -> Self {
        Self {
            nodes,
            notifications: notify::Notifications::default(),
            events: events::Events::default(),
            spaces: Vec::new(),
            channels: Vec::new(),
            groups: Vec::new(),
            controls: Vec::new(),
            next_token: 1,
            counters: Vec::new(),
            reap: false,
            retiring: [0; MAX_OFD.div_ceil(64)],
        }
    }

    pub fn endpoint(&self, target: Target) -> Option<Service> {
        let Target::File(node) = target else {
            return None;
        };
        if node == self.nodes.gpu {
            Some(Service::Control(Endpoint::Gpu))
        } else if node == self.nodes.host {
            Some(Service::Control(Endpoint::Host))
        } else if node == self.nodes.nvmap {
            Some(Service::Control(Endpoint::Nvmap))
        } else if node == self.nodes.cache {
            Some(Service::Cache)
        } else {
            None
        }
    }

    pub fn space(&mut self, ofd: usize) -> Result<&mut vm::Vm> {
        self.spaces
            .iter_mut()
            .find(|(key, _)| *key == ofd)
            .map(|(_, space)| space)
            .ok_or(9)
    }

    pub fn add_space(&mut self, ofd: usize, space: AddressSpace) -> Result<()> {
        if ofd >= MAX_OFD {
            return Err(9);
        }
        if self.space(ofd).is_ok() {
            return Err(17);
        }
        self.spaces.try_reserve(1).map_err(|_| 12)?;
        self.spaces.push((ofd, vm::Vm::new(space)));
        Ok(())
    }

    /// Channels pin their AS and TSG. An initialized graphics TSG also pins
    /// its AS. Return owned references to the file table on final release.
    pub fn release(&mut self, ofd: usize) -> [Option<usize>; 2] {
        self.notifications.release(ofd);
        self.events.release(ofd);
        if let Some(i) = self.groups.iter().position(|g| g.ofd == ofd) {
            return [self.groups.swap_remove(i).context_space, None];
        }
        if let Some(i) = self.controls.iter().position(|(key, _)| *key == ofd) {
            self.controls.swap_remove(i);
            self.reap = true;
        }
        if let Some(i) = self.channels.iter().position(|ch| ch.ofd == ofd) {
            self.retire_ring(ofd);
            let ch = self.channels.swap_remove(i);
            self.close_counter(ofd);
            self.reap = true;
            return [ch.space, ch.group];
        }
        if let Some(i) = self.spaces.iter().position(|(key, _)| *key == ofd) {
            self.spaces.swap_remove(i);
            self.retiring[ofd / 64] |= 1 << (ofd % 64);
        }
        [None; 2]
    }

    pub fn take_reap(&mut self) -> bool {
        core::mem::take(&mut self.reap)
    }

    pub fn take_retirement(&mut self) -> Option<usize> {
        for (index, word) in self.retiring.iter_mut().enumerate() {
            if *word != 0 {
                let bit = word.trailing_zeros() as usize;
                *word &= *word - 1;
                return Some(hardware_owner(index * 64 + bit));
            }
        }
        None
    }

    pub fn idle(&self) -> bool {
        self.spaces.is_empty()
            && self.channels.is_empty()
            && self.groups.is_empty()
            && self.events.is_empty()
    }
}

/// R32.6.1 tegra_l3_ioctl_data on this board. Neither of the two
/// integrated GPU partitions has dedicated ways in this configuration.
pub fn cache_geometry() -> [u8; 24] {
    let mut data = [0u8; 24];
    data[8..12].copy_from_slice(&16u32.to_le_bytes());
    data[16..24].copy_from_slice(&(4u64 << 20).to_le_bytes());
    data
}

impl Service {
    pub fn sizes(self, request: u32) -> Result<(usize, usize)> {
        match self {
            Service::Cache if request == L3_GET => Ok((0, 24)),
            Service::Control(Endpoint::Gpu) if request == FLUSH_L2 => Ok((5, 5)),
            Service::Cache | Service::HostPoll | Service::TsgEvent => Err(25),
            Service::Control(Endpoint::Gpu) if request == address_space::GPU_ALLOC_AS => {
                Ok((16, 16))
            }
            Service::Control(Endpoint::Host) => {
                host::sizes(request).or_else(|_| discovery::sizes(Endpoint::Host, request))
            }
            Service::Control(Endpoint::Gpu) => discovery::sizes(Endpoint::Gpu, request)
                .or_else(|_| channel::sizes(channel::Endpoint::Control, request)),
            Service::Control(e) => discovery::sizes(e, request),
            Service::Tsg(_) => channel::sizes(channel::Endpoint::Tsg, request),
            Service::Channel(_) => channel::sizes(channel::Endpoint::Channel, request),
            Service::Space(_) => address_space::sizes(request).or_else(|_| mapping::sizes(request)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        fd::{FD_CLOEXEC, Fds, FileLimit, Files},
        vfs::{ROOT, Vfs},
    };

    #[test]
    fn host_poll_shares_arms_across_dup_and_consumes_on_delivery() {
        use crate::fd::event::{Control, Delivery, Event, MAX_WATCHES};
        let mut arena = [0; 12288];
        let mut fs = Vfs::new(&mut arena);
        let mut files = Files::new();
        let mut fds = Fds::new();
        let limit = FileLimit::INITIAL;
        files.nvgpu = Some(Driver::new(Nodes {
            gpu: ROOT,
            host: ROOT,
            nvmap: ROOT,
            cache: ROOT,
        }));
        let (fd, ofd) = files
            .nvgpu_anonymous(&mut fds, limit, Anonymous::HostPoll)
            .unwrap();
        let alias = files.dup(&mut fds, limit, fd).unwrap();
        let epfd = files.epoll_create1(&mut fds, limit, 0).unwrap();
        let poller = files.epoll_id(&fds, epfd).unwrap();
        assert_eq!(files.nvgpu_poll_ofd(&fds, epfd), Err(22));
        assert_eq!(files.nvgpu_poll_ofd(&fds, alias), Ok(ofd));
        let point = host::Point {
            id: 1,
            threshold: 0,
        };
        files
            .nvgpu
            .as_mut()
            .unwrap()
            .notifications
            .arm(ofd, point, 0)
            .unwrap();
        files
            .close(&mut fds, fd, &mut fs, |_| unreachable!())
            .unwrap();
        files
            .epoll_ctl(
                &fds,
                epfd,
                alias,
                Control::Add(Event { mask: 3, data: 123 }),
                0u16.into(),
                None,
            )
            .unwrap();
        fn refresh(files: &mut Files) {
            let mut observed = [None; MAX_WATCHES];
            for (slot, _, _) in files.event_watch_targets() {
                observed[slot] = Some(files.host_poll_watch(slot).into());
            }
            files.observe_events(&observed);
        }
        let mut out = [Delivery::default(); 1];
        refresh(&mut files);
        assert_eq!(files.epoll_ready(poller, None, &mut out), 1);
        assert_eq!((out[0].event.mask, out[0].event.data), (3, 123));
        refresh(&mut files);
        assert_eq!(files.epoll_ready(poller, None, &mut out), 1);
        files.epoll_delivered(poller, &out);
        refresh(&mut files);
        assert_eq!(files.epoll_ready(poller, None, &mut out), 0);
        let next = host::Point {
            id: 1,
            threshold: 1,
        };
        files
            .nvgpu
            .as_mut()
            .unwrap()
            .notifications
            .arm(ofd, next, 0)
            .unwrap();
        files
            .close(&mut fds, alias, &mut fs, |_| unreachable!())
            .unwrap();
        let (newfd, new_ofd) = files
            .nvgpu_anonymous(&mut fds, limit, Anonymous::HostPoll)
            .unwrap();
        assert_eq!((newfd, new_ofd), (fd, ofd));
        files
            .nvgpu
            .as_mut()
            .unwrap()
            .notifications
            .sample(10, |_| unreachable!());
        assert_eq!(
            files.nvgpu.as_ref().unwrap().notifications.ready(new_ofd),
            0
        );
    }

    #[test]
    fn anonymous_space_outlives_its_first_descriptor_but_not_the_last_close() {
        let mut arena = [0; 12288];
        let mut fs = Vfs::new(&mut arena);
        let mut files = Files::new();
        let mut fds = Fds::new();
        let limit = FileLimit::INITIAL;
        files.nvgpu = Some(Driver::new(Nodes {
            gpu: ROOT,
            host: ROOT,
            nvmap: ROOT,
            cache: ROOT,
        }));
        let (fd, ofd) = files
            .nvgpu_anonymous(&mut fds, limit, Anonymous::AddressSpace)
            .unwrap();
        files
            .nvgpu
            .as_mut()
            .unwrap()
            .add_space(
                ofd,
                AddressSpace::new(&address_space::XAVIER_REGIONS).unwrap(),
            )
            .unwrap();
        assert_eq!(files.getfd(&fds, fd), Ok(FD_CLOEXEC));
        let dup = files.dup(&mut fds, limit, fd).unwrap();
        files
            .close(&mut fds, fd, &mut fs, |_| unreachable!())
            .unwrap();
        let (poll, other) = files
            .nvgpu_anonymous(&mut fds, limit, Anonymous::HostPoll)
            .unwrap();
        assert_eq!(poll, fd);
        assert_eq!(files.getfd(&fds, poll), Ok(0));
        assert_ne!(ofd, other);
        assert_eq!(files.nvgpu_service(&fds, poll), Ok(Some(Service::HostPoll)));
        let mut child = files.fork(&fds).unwrap();
        for f in [poll, dup] {
            files
                .close(&mut fds, f, &mut fs, |_| unreachable!())
                .unwrap();
        }
        assert_eq!(
            files.nvgpu_service(&child, dup),
            Ok(Some(Service::Space(ofd)))
        );
        assert!(files.nvgpu.as_mut().unwrap().space(ofd).is_ok());
        files
            .close(&mut child, dup, &mut fs, |_| unreachable!())
            .unwrap();
        assert!(files.nvgpu.as_mut().unwrap().space(ofd).is_err());
        files
            .close(&mut child, poll, &mut fs, |_| unreachable!())
            .unwrap();
        files.assert_drained();
        fs.assert_drained();
    }

    #[test]
    fn gpu_cache_control_requires_writeback_before_invalidate() {
        let gpu = Service::Control(Endpoint::Gpu);
        assert_eq!(gpu.sizes(0xc005470c), Ok((5, 5)));
        assert_eq!(gpu.sizes(0xc008470c), Err(25));
        assert_eq!(Service::Control(Endpoint::Host).sizes(FLUSH_L2), Err(25));
        assert_eq!(Service::Cache.sizes(FLUSH_L2), Err(25));
        assert_eq!(Flush::decode(&[1, 0, 0, 0]), Err(22));
        assert_eq!(Flush::decode(&1u64.to_le_bytes()), Err(22));
        for w in [0u64, 2, 6, 8, 9, 1 << 32 | 1] {
            assert_eq!(Flush::decode(&w.to_le_bytes()[..5]), Err(22));
        }
        for w in [1u64, 3, 4, 5, 7] {
            assert_eq!(
                Flush::decode(&w.to_le_bytes()[..5]),
                Ok(Flush {
                    l2: w != 4,
                    invalidate: w == 3 || w == 7,
                    fb: w >= 4
                })
            );
        }
    }

    #[test]
    fn device_ioctl_groups_and_sizes_are_specific_to_the_endpoint() {
        assert_eq!(cache_geometry()[8], 16);
        assert_eq!(
            u64::from_le_bytes(cache_geometry()[16..].try_into().unwrap()),
            4 << 20
        );
        assert_eq!(Service::Cache.sizes(L3_GET), Ok((0, 24)));
        assert_eq!(
            Service::Control(Endpoint::Host).sizes(host::POLL_FD_CREATE),
            Ok((0, 8))
        );
        assert_eq!(Service::Space(3).sizes(host::POLL_FD_CREATE), Err(25));
        assert_eq!(Service::HostPoll.sizes(L3_GET), Err(25));
        assert_eq!(
            Service::Control(Endpoint::Gpu).sizes(address_space::GPU_ALLOC_AS),
            Ok((16, 16))
        );
        assert_eq!(
            Service::Control(Endpoint::Nvmap).sizes(address_space::GPU_ALLOC_AS),
            Err(25)
        );
    }
}
