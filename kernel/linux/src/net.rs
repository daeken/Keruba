//! Bounded network provider for the Linux personality. The personality
//! gets endpoint indices through open descriptions, never device addresses,
//! DMA references or stack socket handles. One ready connection per listener.

#[cfg(keruba_net_client)]
mod client;
#[cfg(keruba_net_client)]
pub(crate) use client::ConnectWait;
mod link;
pub(crate) mod route;
mod route_wire;
pub(crate) mod uevent;
pub(crate) use link::{Devices, LinkStats};
#[cfg(feature = "xavier-ethernet")]
pub(crate) use link::{Ethernet, RandomSource};
#[cfg(feature = "xavier-ethernet")]
mod dhcp;
#[cfg(feature = "xavier-ethernet")]
pub(crate) mod echo;
#[cfg(test)]
mod tests;
#[cfg(keruba_net_client)]
pub(crate) mod udp_error;

use crate::{memory, unix};
use keruba_linux::{
    fd::{POLLERR, POLLHUP, POLLIN, POLLOUT},
    vfs::Result,
};
use smoltcp::{
    iface::{
        Config, Interface, PollIngressSingleResult, PollResult, SocketHandle, SocketSet,
        SocketStorage,
    },
    socket::{tcp, udp},
    time::{Duration, Instant},
    wire::{EthernetAddress, IpAddress, IpCidr, IpEndpoint, IpListenEndpoint},
};

const STREAMS: usize = 12;
const DATAGRAMS: usize = 4;
const COUNT: usize = STREAMS + DATAGRAMS;
#[cfg(feature = "xavier-ethernet")]
const LINK_SOCKETS: usize = 1 + echo::HANDLES; // DHCP and bounded IPv4 echo
#[cfg(not(feature = "xavier-ethernet"))]
const LINK_SOCKETS: usize = 0;
const PROVIDERS: usize = COUNT + cfg!(keruba_net_client) as usize + LINK_SOCKETS;
pub(crate) const UNIX_BASE: usize = COUNT;
const BUFFER: usize = 16384;
// A larger receive window lets a routed TCP connection keep more than one
// 16 KiB userspace transfer in flight.
const TCP_RECEIVE_BUFFER: usize = if cfg!(feature = "bootstrap") {
    128 * 1024
} else {
    BUFFER
};
const AGAIN: i32 = 11;
const NO_DEVICE: i32 = 19;
const INVALID: i32 = 22;
const NO_BUFFER: i32 = 105;
const NOT_CONNECTED: i32 = 107;
const NOT_SUPPORTED: i32 = 95;
const POLLRDHUP: u16 = 0x2000;

pub struct Storage<'a> {
    sockets: [SocketStorage<'a>; PROVIDERS],
    #[cfg(keruba_net_client)]
    error_buffers: udp_error::Buffers,
    tcp_receive: [[u8; TCP_RECEIVE_BUFFER]; STREAMS],
    tcp_transmit: [[u8; BUFFER]; STREAMS],
    datagrams: [[[u8; BUFFER]; 2]; DATAGRAMS],
    packets: [[[udp::PacketMetadata; 8]; 2]; DATAGRAMS],
    #[cfg(feature = "xavier-ethernet")]
    echo: echo::Buffers,
    routes: route::Ports,
    unix: &'a mut unix::Buffers,
}
impl<'a> Storage<'a> {
    pub const fn empty(unix: &'a mut unix::Buffers) -> Self {
        Self {
            sockets: [const { SocketStorage::EMPTY }; PROVIDERS],
            #[cfg(keruba_net_client)]
            error_buffers: udp_error::Buffers::empty(),
            tcp_receive: [[0; TCP_RECEIVE_BUFFER]; STREAMS],
            tcp_transmit: [[0; BUFFER]; STREAMS],
            datagrams: [[[0; BUFFER]; 2]; DATAGRAMS],
            packets: [[[udp::PacketMetadata::EMPTY; 8]; 2]; DATAGRAMS],
            #[cfg(feature = "xavier-ethernet")]
            echo: echo::Buffers::empty(),
            routes: route::Ports::empty(),
            unix,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Address {
    pub ip: [u8; 4],
    pub port: u16,
}
impl Address {
    fn ip(self) -> IpAddress {
        IpAddress::v4(self.ip[0], self.ip[1], self.ip[2], self.ip[3])
    }
    fn listen(self) -> IpListenEndpoint {
        IpListenEndpoint {
            addr: (self.ip != [0; 4]).then(|| self.ip()),
            port: self.port,
        }
    }
}
impl From<IpEndpoint> for Address {
    fn from(value: IpEndpoint) -> Self {
        let IpAddress::Ipv4(addr) = value.addr;
        Self {
            ip: addr.octets(),
            port: value.port,
        }
    }
}
#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum Role {
    #[default]
    Free,
    Stream,
    Datagram,
    Listening,
    Accepted,
    #[cfg(keruba_net_client)]
    Client,
    Closing,
}
#[derive(Clone, Copy, Default)]
struct Entry {
    role: Role,
    local: Address,
    peer: Option<Address>,
    reuse: bool,
    nodelay: bool,
    keepalive: bool,
    #[cfg(keruba_net_client)]
    keepidle: Option<u32>,
    #[cfg(keruba_net_client)]
    recv_errors: bool,
    #[cfg(keruba_net_client)]
    last_datagram: Option<Address>,
    #[cfg(keruba_net_client)]
    pending_error: Option<i32>,
    read_closed: bool,
    write_closed: bool,
    #[cfg(keruba_net_client)]
    client: Option<client::Connection>,
}

/// One snapshot for both procfs and the routing socket. A zero DNS
/// address marks an unused slot. No lease data survives link-down.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(crate) struct Ipv4Config {
    pub address: [u8; 4],
    pub prefix: u8,
    pub gateway: Option<[u8; 4]>,
    pub dns: [[u8; 4]; 3],
    pub dhcp: bool,
}

pub struct Network<'a> {
    iface: Interface,
    devices: Devices,
    sockets: SocketSet<'a>,
    handles: [SocketHandle; COUNT],
    #[cfg(feature = "xavier-ethernet")]
    dhcp: Option<SocketHandle>,
    #[cfg(feature = "xavier-ethernet")]
    dns: [[u8; 4]; 3],
    #[cfg(keruba_net_client)]
    datagram_errors: udp_error::Errors<'a>,
    entries: [Entry; COUNT],
    addr: [u8; 4],
    prefix: u8,
    up: bool,
    next_port: u16,
    #[cfg(keruba_net_client)]
    next_connect: u64,
    #[cfg(feature = "xavier-ethernet")]
    echo: echo::Service<'a>,
    pub(crate) routes: &'a mut route::Ports,
    pub(crate) unix: unix::Unix<'a>,
}

pub(crate) fn unix_slot(id: usize) -> Option<usize> {
    (UNIX_BASE..UNIX_BASE + unix::SOCKETS)
        .contains(&id)
        .then(|| id - UNIX_BASE)
}

fn now(ns: u64) -> Instant {
    Instant::from_micros((ns / 1000) as i64)
}

impl<'a> Network<'a> {
    pub fn new(devices: impl Into<Devices>, storage: &'a mut Storage<'a>) -> Self {
        let mut devices = devices.into();
        let mut config = Config::new(EthernetAddress(devices.link.interface_mac()).into());
        let mut seed = [0u8; 8];
        if let Some(rng) = &mut devices.rng
            && let Err(error) = rng.fill(&mut seed)
        {
            // A missing VirtIO source is still a broken VM contract.
            if matches!(rng, link::Entropy::Virtio(_)) {
                panic!("network entropy errno {error}");
            }
            rng.stop();
            devices.rng = None;
        }
        if devices.rng.is_none() {
            // This value only varies the network stack's initial sequences and
            // ports. It is never supplied to userspace as entropy.
            seed = memory::nanos().to_le_bytes();
        }
        config.random_seed = u64::from_le_bytes(seed);
        let iface = Interface::new(config, &mut devices.link, now(memory::nanos()));
        let mut sockets = SocketSet::new(&mut storage.sockets[..]);
        let mut packets = storage.packets.iter_mut();
        let mut streams = storage
            .tcp_receive
            .iter_mut()
            .zip(storage.tcp_transmit.iter_mut());
        let mut datagrams = storage.datagrams.iter_mut();
        let handles = core::array::from_fn(|_| {
            if let Some((rx, tx)) = streams.next() {
                sockets.add(tcp::Socket::new(
                    tcp::SocketBuffer::new(&mut rx[..]),
                    tcp::SocketBuffer::new(&mut tx[..]),
                ))
            } else {
                let [rx, tx] = datagrams.next().unwrap();
                let [rxp, txp] = packets.next().unwrap();
                sockets.add(udp::Socket::new(
                    udp::PacketBuffer::new(&mut rxp[..], &mut rx[..]),
                    udp::PacketBuffer::new(&mut txp[..], &mut tx[..]),
                ))
            }
        });
        #[cfg(feature = "xavier-ethernet")]
        let echo = storage.echo.attach(&mut sockets);
        #[cfg(keruba_net_client)]
        let datagram_errors = storage.error_buffers.attach(&mut sockets);
        Self {
            #[cfg(keruba_net_client)]
            datagram_errors,
            iface,
            devices,
            sockets,
            handles,
            #[cfg(feature = "xavier-ethernet")]
            dhcp: None,
            #[cfg(feature = "xavier-ethernet")]
            dns: [[0; 4]; 3],
            entries: [Entry::default(); COUNT],
            addr: [0; 4],
            prefix: 24,
            up: false,
            next_port: 49152 + (u16::from_le_bytes([seed[0], seed[1]]) & 0x3fff),
            #[cfg(keruba_net_client)]
            next_connect: 1,
            #[cfg(feature = "xavier-ethernet")]
            echo,
            routes: &mut storage.routes,
            unix: unix::Unix::new(storage.unix),
        }
    }
    #[cfg(feature = "xavier-ethernet")]
    pub fn physical(&self) -> bool {
        matches!(self.devices.link.driver, link::Driver::Xavier(_))
    }
    pub fn entropy(&mut self, out: &mut [u8]) -> Result<()> {
        match &mut self.devices.rng {
            Some(rng) => rng.fill(out),
            None if out.is_empty() => Ok(()),
            None => Err(NO_DEVICE),
        }
    }
    pub fn seed(&mut self) -> Result<Option<[u8; 16]>> {
        self.devices
            .rng
            .as_mut()
            .map(|rng| {
                let mut bytes = [0; 16];
                rng.fill(&mut bytes)?;
                Ok(bytes)
            })
            .transpose()
    }
    pub fn stop(&mut self) {
        self.devices.stop()
    }
    pub fn mac(&self) -> Result<[u8; 6]> {
        self.devices.link.mac().ok_or(NO_DEVICE)
    }
    pub(crate) fn link_stats(&self) -> Option<LinkStats> {
        self.devices.link.stats()
    }
    pub(crate) fn ipv4_config(&self) -> Option<Ipv4Config> {
        if !self.up || self.addr == [0; 4] {
            return None;
        }
        let gateway = self.iface.routes().get_default_ipv4_route().map(|route| {
            let IpAddress::Ipv4(ip) = route.via_router;
            ip.octets()
        });
        #[cfg(feature = "xavier-ethernet")]
        let (dhcp, dns) = (self.dhcp.is_some(), self.dns);
        #[cfg(not(feature = "xavier-ethernet"))]
        let (dhcp, dns) = (false, [[0; 4]; 3]);
        Some(Ipv4Config {
            address: self.addr,
            prefix: self.prefix,
            gateway,
            dns,
            dhcp,
        })
    }
    pub fn ip(&self) -> [u8; 4] {
        self.addr
    }
    pub fn mask(&self) -> [u8; 4] {
        u32::MAX
            .checked_shl(32 - u32::from(self.prefix))
            .unwrap_or(0)
            .to_be_bytes()
    }
    pub fn up(&self) -> bool {
        self.up
    }
    pub fn configure(&mut self, addr: [u8; 4], mask: [u8; 4], up: bool) -> Result<()> {
        #[cfg(feature = "xavier-ethernet")]
        if up {
            self.mac()?;
        }
        let bits = u32::from_be_bytes(mask);
        let prefix = bits.leading_ones();
        if prefix + bits.trailing_zeros() != 32 || addr[0] >= 224 || addr[0] == 127 {
            return Err(INVALID);
        }
        if (addr != self.addr || prefix != u32::from(self.prefix) || !up)
            && self.entries.iter().any(|e| e.local.port != 0)
        {
            return Err(16);
        }
        #[cfg(feature = "xavier-ethernet")]
        {
            // A flags-only ifconfig change keeps DHCP in charge of IPv4.
            if let Some(handle) = self.dhcp
                && addr == self.addr
                && prefix == u32::from(self.prefix)
            {
                self.set_dhcp_up(handle, up);
                return Ok(());
            }
            self.stop_dhcp();
        }
        self.set_ipv4(addr, prefix as u8, up);
        #[cfg(feature = "bootstrap")]
        self.configure_route();
        Ok(())
    }
    fn set_ipv4(&mut self, addr: [u8; 4], prefix: u8, up: bool) {
        #[cfg(feature = "xavier-ethernet")]
        self.echo.reconfigure();
        self.iface.update_ip_addrs(|ips| {
            ips.clear();
            if up && addr != [0; 4] {
                let ip = Address { ip: addr, port: 0 }.ip();
                ips.push(IpCidr::new(ip, prefix)).unwrap();
            }
        });
        self.addr = addr;
        self.prefix = prefix;
        self.up = up;
    }
    fn on_link(&self, ip: [u8; 4]) -> bool {
        (u32::from_be_bytes(self.addr) ^ u32::from_be_bytes(ip)) & u32::from_be_bytes(self.mask())
            == 0
    }
    fn datagram_reachable(&self, remote: Address) -> bool {
        let reachable = self.on_link(remote.ip);
        #[cfg(feature = "xavier-ethernet")]
        let reachable = reachable
            || (self.dhcp.is_some() && self.iface.routes().get_default_ipv4_route().is_some());
        reachable && self.iface.get_source_address(&remote.ip()).is_some()
    }
    fn tcp(&self, i: usize) -> &tcp::Socket<'a> {
        self.sockets.get(self.handles[i])
    }
    fn tcp_mut(&mut self, i: usize) -> &mut tcp::Socket<'a> {
        self.sockets.get_mut(self.handles[i])
    }
    fn udp(&self, i: usize) -> &udp::Socket<'a> {
        self.sockets.get(self.handles[i])
    }
    fn udp_mut(&mut self, i: usize) -> &mut udp::Socket<'a> {
        self.sockets.get_mut(self.handles[i])
    }
    pub fn poll(&mut self, ns: u64) {
        if !self.up {
            return;
        }
        let t = now(ns);
        self.iface.poll_maintenance(t);
        // A constantly readable NIC must not starve a guest time slice.
        for _ in 0..8 {
            if matches!(
                self.iface
                    .poll_ingress_single(t, &mut self.devices.link, &mut self.sockets),
                PollIngressSingleResult::None
            ) {
                break;
            }
            #[cfg(keruba_net_client)]
            self.update_clients(ns);
            #[cfg(keruba_net_client)]
            self.collect_icmp();
        }
        #[cfg(keruba_net_client)]
        self.update_clients(ns);
        #[cfg(keruba_net_client)]
        {
            for i in STREAMS..COUNT {
                self.filter_datagrams(i);
            }
        }
        #[cfg(feature = "xavier-ethernet")]
        self.poll_dhcp();
        for _ in 0..8 {
            let result = self
                .iface
                .poll_egress(t, &mut self.devices.link, &mut self.sockets);
            // Lease expiry is detected during the DHCP socket's dispatch.
            #[cfg(feature = "xavier-ethernet")]
            self.poll_dhcp();
            if matches!(result, PollResult::None) {
                break;
            }
        }
        for i in 0..STREAMS {
            if self.tcp(i).state() == tcp::State::Closed {
                match self.entries[i].role {
                    Role::Closing => self.entries[i] = Entry::default(),
                    Role::Listening => {
                        // Incomplete handshake abandoned before accept.
                        let local = self.entries[i].local;
                        self.tcp_mut(i)
                            .listen(local.listen())
                            .expect("restart listener");
                    }
                    _ => {}
                }
            }
        }
    }
    fn free(&self, udp: bool) -> Result<usize> {
        let range = if udp { STREAMS..COUNT } else { 0..STREAMS };
        range
            .into_iter()
            .find(|i| self.entries[*i].role == Role::Free)
            .ok_or(NO_BUFFER)
    }
    pub fn open(&mut self, datagram: bool) -> Result<usize> {
        let i = self.free(datagram)?;
        self.entries[i].role = if datagram {
            Role::Datagram
        } else {
            Role::Stream
        };
        if !datagram {
            self.apply_options(i)
        }
        Ok(i)
    }
    pub fn close(&mut self, i: usize) {
        #[cfg(feature = "xavier-ethernet")]
        if let Some(slot) = echo::slot(i) {
            self.echo.close(slot);
            return;
        }
        if let Some(slot) = route::slot(i) {
            self.routes.close(slot);
            return;
        }
        if let Some(slot) = unix_slot(i) {
            self.unix.close(slot);
            return;
        }
        match self.entries[i].role {
            Role::Free | Role::Closing => unreachable!("duplicate final socket close"),
            Role::Datagram => {
                self.udp_mut(i).close();
                #[cfg(keruba_net_client)]
                self.datagram_errors.clear(i);
            }
            Role::Stream => {}
            #[cfg(keruba_net_client)]
            Role::Client => {
                self.close_client(i, memory::nanos());
                return;
            }
            Role::Listening | Role::Accepted => {
                self.tcp_mut(i).close();
                self.entries[i].role = Role::Closing;
                return;
            }
        }
        self.entries[i] = Entry::default()
    }
    pub fn datagram(&self, i: usize) -> bool {
        (STREAMS..COUNT).contains(&i)
    }
    fn in_use(&self, i: usize, port: u16) -> bool {
        self.entries.iter().enumerate().any(|(j, e)| {
            i != j
                && self.datagram(i) == self.datagram(j)
                && e.local.port == port
                && !(self.entries[i].reuse
                    && e.reuse
                    && matches!(e.role, Role::Accepted | Role::Closing))
        })
    }
    pub fn bind(&mut self, i: usize, mut local: Address) -> Result<()> {
        if self.entries[i].local.port != 0 {
            return Err(INVALID);
        }
        if local.ip != [0; 4] && local.ip != self.addr {
            return Err(99);
        }
        if local.port == 0 {
            for _ in 0..=COUNT {
                local.port = self.next_port;
                self.next_port = self.next_port.wrapping_add(1).max(49152);
                if !self.in_use(i, local.port) {
                    break;
                }
            }
        }
        if self.in_use(i, local.port) {
            return Err(98);
        }
        if self.datagram(i) {
            self.udp_mut(i).bind(local.listen()).map_err(|_| INVALID)?
        }
        self.entries[i].local = local;
        Ok(())
    }
    fn autobind(&mut self, i: usize) -> Result<()> {
        if self.entries[i].local.port == 0 {
            self.bind(i, Address::default())?
        }
        Ok(())
    }
    pub fn listen(&mut self, i: usize) -> Result<()> {
        match self.entries[i].role {
            Role::Listening => return Ok(()),
            Role::Stream => {}
            Role::Datagram => return Err(NOT_SUPPORTED),
            _ => return Err(INVALID),
        }
        self.autobind(i)?;
        let local = self.entries[i].local;
        self.tcp_mut(i)
            .listen(local.listen())
            .map_err(|_| INVALID)?;
        self.entries[i].role = Role::Listening;
        Ok(())
    }
    fn connected(&self, i: usize) -> bool {
        matches!(
            self.tcp(i).state(),
            tcp::State::Established | tcp::State::CloseWait
        )
    }
    pub fn accept(&mut self, i: usize) -> Result<(usize, Address)> {
        let listener = self.entries[i];
        if listener.role != Role::Listening {
            return Err(INVALID);
        }
        if !self.connected(i) {
            return Err(AGAIN);
        }
        let j = self.free(false)?;
        let peer = self.tcp(i).remote_endpoint().ok_or(103)?.into();
        let local = self.tcp(i).local_endpoint().ok_or(103)?.into();
        // Install a successor listening handle before handing off the connected
        // one. The shared description (and every dup/fork) keeps index i.
        self.tcp_mut(j)
            .listen(listener.local.listen())
            .map_err(|_| NO_BUFFER)?;
        self.handles.swap(i, j);
        self.entries[j] = Entry {
            role: Role::Accepted,
            local,
            peer: Some(peer),
            ..listener
        };
        self.apply_options(i);
        Ok((j, peer))
    }
    pub fn address(&self, i: usize, peer: bool) -> Result<Address> {
        if peer {
            #[cfg(keruba_net_client)]
            if self.entries[i].role == Role::Client && self.tcp(i).state() == tcp::State::Closed {
                return Err(NOT_CONNECTED);
            }
            self.entries[i].peer.ok_or(NOT_CONNECTED)
        } else {
            let entry = self.entries[i];
            #[cfg(keruba_net_client)]
            if entry.role == Role::Datagram && entry.peer.is_some() {
                return Ok(Address {
                    ip: self.addr,
                    ..entry.local
                });
            }
            Ok(entry.local)
        }
    }
    pub fn ready(&self, i: usize) -> u16 {
        #[cfg(feature = "xavier-ethernet")]
        if let Some(slot) = echo::slot(i) {
            return self.echo_ready(slot);
        }
        if let Some(slot) = route::slot(i) {
            return self.routes.ready(slot);
        }
        if let Some(slot) = unix_slot(i) {
            return self.unix.ready(slot);
        }
        let entry = self.entries[i];
        match entry.role {
            Role::Listening => {
                if self.connected(i) {
                    POLLIN
                } else {
                    0
                }
            }
            Role::Accepted => self.stream_ready(i),
            #[cfg(keruba_net_client)]
            Role::Client => self.client_ready(i),
            Role::Datagram => {
                let udp = self.udp(i);
                let mut flags = if udp.can_send() { POLLOUT } else { 0 };
                #[cfg(keruba_net_client)]
                if entry.pending_error.is_some() || self.datagram_errors.queued(i) {
                    flags |= POLLERR;
                }
                if udp.can_recv() || entry.read_closed {
                    flags |= POLLIN;
                }
                if entry.read_closed {
                    flags |= POLLRDHUP;
                    if entry.write_closed {
                        flags |= POLLHUP;
                    }
                }
                flags
            }
            Role::Stream => POLLHUP | POLLOUT,
            _ => POLLERR,
        }
    }
    fn stream_ready(&self, i: usize) -> u16 {
        let entry = self.entries[i];
        let tcp = self.tcp(i);
        let mut result = 0;
        if entry.read_closed || tcp.can_recv() || !tcp.may_recv() {
            result |= POLLIN
        }
        if entry.write_closed || tcp.can_send() || !tcp.may_send() {
            result |= POLLOUT
        }
        if !tcp.may_recv() && !tcp.may_send() {
            result |= POLLHUP
        }
        result
    }
    pub fn queued(&mut self, i: usize) -> Result<usize> {
        #[cfg(feature = "xavier-ethernet")]
        if let Some(slot) = echo::slot(i) {
            return Ok(self.echo.queued(slot));
        }
        if let Some(slot) = route::slot(i) {
            return Ok(self.routes.queued(slot));
        }
        if let Some(slot) = unix_slot(i) {
            return Ok(self.unix.queued(slot));
        }
        match self.entries[i].role {
            // UDP FIONREAD reports the next datagram length. Poll readiness
            // distinguishes an empty queue from a zero-length datagram.
            Role::Datagram => Ok(self.udp_mut(i).peek().map_or(0, |(packet, _)| packet.len())),
            Role::Accepted => Ok(self.tcp(i).recv_queue()),
            #[cfg(keruba_net_client)]
            Role::Client => Ok(self.tcp(i).recv_queue()),
            _ => Err(INVALID),
        }
    }
    pub fn receive(&mut self, i: usize, out: &mut [u8], peek: bool) -> Result<(usize, Address)> {
        let entry = self.entries[i];
        if entry.role == Role::Datagram {
            #[cfg(keruba_net_client)]
            if let Some(errno) = self.entries[i].pending_error.take() {
                return Err(errno);
            }
            let udp = self.udp_mut(i);
            let (data, source) = if peek {
                let (d, s) = udp.peek().map_err(|_| AGAIN)?;
                (d, s.endpoint)
            } else {
                let (d, s) = udp.recv().map_err(|_| AGAIN)?;
                (d, s.endpoint)
            };
            let n = out.len().min(data.len());
            out[..n].copy_from_slice(&data[..n]);
            #[cfg(keruba_net_client)]
            if !peek {
                self.filter_datagrams(i);
            }
            return Ok((n, source.into()));
        }
        #[cfg(keruba_net_client)]
        if entry.role == Role::Client {
            self.check_client_transfer(i, false)?;
        }
        let peer = entry.peer.ok_or(NOT_CONNECTED)?;
        let tcp = self.tcp_mut(i);
        if entry.read_closed || !tcp.may_recv() || out.is_empty() {
            return Ok((0, peer));
        }
        if !tcp.can_recv() {
            return Err(AGAIN);
        }
        let n = if peek {
            tcp.peek_slice(out)
        } else {
            tcp.recv_slice(out)
        }
        .map_err(|_| 104)?;
        Ok((n, peer))
    }
    pub fn read(&mut self, i: usize, out: &mut [u8], peek: bool) -> Result<usize> {
        #[cfg(feature = "xavier-ethernet")]
        if let Some(slot) = echo::slot(i) {
            return self.recv_echo(slot, out, peek).map(|r| r.0);
        }
        if let Some(slot) = route::slot(i) {
            return self.routes.read(slot, out, peek);
        }
        if let Some(slot) = unix_slot(i) {
            return self
                .unix
                .receive(slot, out, peek, false)
                .map(|received| received.copied);
        }
        self.receive(i, out, peek).map(|v| v.0)
    }
    pub fn send(&mut self, i: usize, bytes: &[u8], addr: Option<Address>) -> Result<usize> {
        let entry = self.entries[i];
        if entry.role == Role::Datagram {
            if entry.write_closed {
                return Err(32);
            }
            #[cfg(keruba_net_client)]
            if let Some(errno) = self.entries[i].pending_error.take() {
                return Err(errno);
            }
            let remote = addr.or(entry.peer).ok_or(89)?;
            if bytes.len() > 1472 {
                return Err(90);
            }
            if !self.up || self.addr == [0; 4] {
                return Err(101);
            }
            let dest = IpEndpoint::new(remote.ip(), remote.port);
            if !self.datagram_reachable(remote) {
                return Err(101);
            }
            self.autobind(i)?;
            self.udp_mut(i)
                .send_slice(bytes, dest)
                .map_err(|e| match e {
                    udp::SendError::BufferFull => AGAIN,
                    udp::SendError::Unaddressable => INVALID,
                })?;
            #[cfg(keruba_net_client)]
            {
                self.entries[i].last_datagram = Some(remote);
            }
            return Ok(bytes.len());
        }
        match entry.role {
            Role::Accepted => {}
            #[cfg(keruba_net_client)]
            Role::Client => self.check_client_transfer(i, true)?,
            _ => return Err(32),
        }
        if entry.write_closed {
            return Err(32);
        }
        let tcp = self.tcp_mut(i);
        if !tcp.may_send() {
            return Err(32);
        }
        if bytes.is_empty() {
            return Ok(0);
        }
        if !tcp.can_send() {
            return Err(AGAIN);
        }
        tcp.send_slice(bytes).map_err(|_| 32)
    }
    pub fn write(
        &mut self,
        i: usize,
        bytes: &[u8],
        pid: i32,
        now: keruba_linux::vfs::Timespec,
        nonblock: bool,
    ) -> Result<usize> {
        #[cfg(feature = "xavier-ethernet")]
        if let Some(slot) = echo::slot(i) {
            return self.send_echo(slot, bytes, None);
        }
        if let Some(slot) = route::slot(i) {
            return self.route_request(slot, pid, bytes);
        }
        if let Some(slot) = unix_slot(i) {
            self.unix.maybe_autobind(slot)?;
            return self.unix.send_with_rights(
                slot,
                bytes,
                None,
                unix::SendOptions {
                    credentials: unix::Credentials::root(pid),
                    rights: unix::Rights::EMPTY,
                    arrival: now,
                    nonblock,
                },
            );
        }
        self.send(i, bytes, None)
    }
    // On a connected UDP socket Linux still delivers queued datagrams
    // after SHUT_RD. Only an empty blocking read returns EOF.
    pub(crate) fn datagram_read_closed(&self, i: usize) -> bool {
        self.entries
            .get(i)
            .is_some_and(|e| e.role == Role::Datagram && e.read_closed)
    }
    pub fn shutdown(&mut self, i: usize, how: i32) -> Result<()> {
        if !(0..=2).contains(&how) {
            return Err(INVALID);
        }
        if self.entries[i].peer.is_none() {
            return Err(NOT_CONNECTED);
        }
        if how != 1 {
            self.entries[i].read_closed = true
        }
        if how != 0 {
            self.entries[i].write_closed = true;
            if !self.datagram(i) {
                self.tcp_mut(i).close();
            }
        }
        Ok(())
    }
    fn apply_options(&mut self, i: usize) {
        let e = self.entries[i];
        #[cfg(keruba_net_client)]
        let keepidle = e.keepidle.unwrap_or(7200);
        #[cfg(not(keruba_net_client))]
        let keepidle = 7200u32;
        let tcp = self.tcp_mut(i);
        tcp.set_nagle_enabled(!e.nodelay);
        tcp.set_keep_alive(
            e.keepalive
                .then(|| Duration::from_secs(u64::from(keepidle))),
        );
        tcp.set_ack_delay(Some(Duration::from_millis(10)));
    }
    pub fn set_opt(&mut self, i: usize, level: i32, opt: i32, value: i32) -> Result<()> {
        let tcp = !self.datagram(i);
        let e = &mut self.entries[i];
        match (level, opt) {
            #[cfg(keruba_net_client)]
            (0, 11) if !tcp => {
                e.recv_errors = value != 0;
                if !e.recv_errors {
                    self.datagram_errors.clear(i);
                }
            }
            (1, 2) => e.reuse = value != 0,
            (1, 9) if tcp => e.keepalive = value != 0,
            (6, 1) if tcp => e.nodelay = value != 0,
            #[cfg(keruba_net_client)]
            (6, 4) if tcp => {
                if !(1..=32767).contains(&value) {
                    return Err(INVALID);
                }
                e.keepidle = Some(value as u32);
            }
            _ => return Err(92),
        }
        if tcp {
            self.apply_options(i)
        }
        Ok(())
    }
    pub fn get_opt(&self, i: usize, level: i32, opt: i32) -> Result<i32> {
        let e = self.entries[i];
        match (level, opt) {
            #[cfg(keruba_net_client)]
            (0, 11) if self.datagram(i) => Ok(e.recv_errors as i32),
            (1, 2) => Ok(e.reuse as i32),
            (1, 3) => Ok(if self.datagram(i) { 2 } else { 1 }),
            #[cfg(keruba_net_client)]
            (1, 4) => Ok(self.socket_error(i)),
            #[cfg(not(keruba_net_client))]
            (1, 4) => Ok(0),
            (1, 8) if !self.datagram(i) => Ok(TCP_RECEIVE_BUFFER as i32),
            (1, 7 | 8) => Ok(BUFFER as i32),
            (1, 9) if !self.datagram(i) => Ok(e.keepalive as i32),
            (1, 30) => Ok((e.role == Role::Listening) as i32),
            (1, 38) => Ok(if self.datagram(i) { 17 } else { 6 }),
            (1, 39) => Ok(2),
            (6, 1) if !self.datagram(i) => Ok(e.nodelay as i32),
            #[cfg(keruba_net_client)]
            (6, 4) if !self.datagram(i) => Ok(e.keepidle.unwrap_or(7200) as i32),
            _ => Err(92),
        }
    }
}
