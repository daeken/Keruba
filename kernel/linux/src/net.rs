//! Bounded network provider for the QEMU profiles. The personality
//! gets endpoint indices through open descriptions, never device addresses,
//! DMA references or stack socket handles. One ready connection per listener.

#[cfg(feature = "bootstrap")]
mod client;
#[cfg(feature = "bootstrap")]
pub(crate) use client::ConnectWait;
#[cfg(test)]
mod tests;
#[cfg(feature = "bootstrap")]
pub(crate) mod udp_error;

#[cfg(not(test))]
use crate::virtio::{Nic, Rng};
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
    phy::{self, Device, DeviceCapabilities, Medium},
    socket::{tcp, udp},
    time::{Duration, Instant},
    wire::{EthernetAddress, IpAddress, IpCidr, IpEndpoint, IpListenEndpoint},
};
#[cfg(test)]
use tests::{Nic, Rng};

const STREAMS: usize = 12;
const DATAGRAMS: usize = 4;
const COUNT: usize = STREAMS + DATAGRAMS;
const PROVIDERS: usize = COUNT + cfg!(feature = "bootstrap") as usize;
pub(crate) const UNIX_BASE: usize = COUNT;
const BUFFER: usize = 16384;
// A larger receive window lets a routed TCP connection keep more than one
// 16 KiB userspace transfer in flight.
const TCP_RECEIVE_BUFFER: usize = if cfg!(feature = "bootstrap") {
    128 * 1024
} else {
    BUFFER
};
pub const MAC: [u8; 6] = [0x52, 0x54, 0, 0x12, 0x34, 0x56];
const AGAIN: i32 = 11;
const INVALID: i32 = 22;
const NO_BUFFER: i32 = 105;
const NOT_CONNECTED: i32 = 107;
const NOT_SUPPORTED: i32 = 95;
const POLLRDHUP: u16 = 0x2000;

pub(crate) struct Rx([u8; 1536], usize);
pub(crate) struct Tx<'a>(&'a mut Nic);
impl phy::RxToken for Rx {
    fn consume<R, F: FnOnce(&[u8]) -> R>(self, f: F) -> R {
        f(&self.0[..self.1])
    }
}
impl phy::TxToken for Tx<'_> {
    fn consume<R, F: FnOnce(&mut [u8]) -> R>(self, n: usize, f: F) -> R {
        let mut frame = [0u8; 1536];
        let result = f(&mut frame[..n]);
        self.0.transmit(&frame[..n]);
        result
    }
}
impl Device for Nic {
    type RxToken<'a> = Rx;
    type TxToken<'a> = Tx<'a>;
    fn receive(&mut self, _: Instant) -> Option<(Rx, Tx<'_>)> {
        let mut frame = [0; 1536];
        let n = self.receive(&mut frame)?;
        Some((Rx(frame, n), Tx(self)))
    }
    fn transmit(&mut self, _: Instant) -> Option<Tx<'_>> {
        Some(Tx(self))
    }
    fn capabilities(&self) -> DeviceCapabilities {
        let mut caps = DeviceCapabilities::default();
        caps.medium = Medium::Ethernet;
        caps.max_transmission_unit = 1514;
        caps.max_burst_size = Some(8);
        caps
    }
}

pub struct Storage<'a> {
    sockets: [SocketStorage<'a>; PROVIDERS],
    #[cfg(feature = "bootstrap")]
    error_buffers: udp_error::Buffers,
    tcp_receive: [[u8; TCP_RECEIVE_BUFFER]; STREAMS],
    tcp_transmit: [[u8; BUFFER]; STREAMS],
    datagrams: [[[u8; BUFFER]; 2]; DATAGRAMS],
    packets: [[[udp::PacketMetadata; 8]; 2]; DATAGRAMS],
    unix: unix::Buffers,
}
impl Storage<'_> {
    pub const fn empty() -> Self {
        Self {
            sockets: [const { SocketStorage::EMPTY }; PROVIDERS],
            #[cfg(feature = "bootstrap")]
            error_buffers: udp_error::Buffers::empty(),
            tcp_receive: [[0; TCP_RECEIVE_BUFFER]; STREAMS],
            tcp_transmit: [[0; BUFFER]; STREAMS],
            datagrams: [[[0; BUFFER]; 2]; DATAGRAMS],
            packets: [[[udp::PacketMetadata::EMPTY; 8]; 2]; DATAGRAMS],
            unix: [[0; unix::BUFFER]; unix::SOCKETS],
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
    #[cfg(feature = "bootstrap")]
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
    #[cfg(feature = "bootstrap")]
    keepidle: Option<u32>,
    #[cfg(feature = "bootstrap")]
    recv_errors: bool,
    #[cfg(feature = "bootstrap")]
    last_datagram: Option<Address>,
    #[cfg(feature = "bootstrap")]
    pending_error: Option<i32>,
    read_closed: bool,
    write_closed: bool,
    #[cfg(feature = "bootstrap")]
    client: Option<client::Connection>,
}

pub struct Network<'a> {
    iface: Interface,
    nic: Nic,
    rng: Rng,
    sockets: SocketSet<'a>,
    handles: [SocketHandle; COUNT],
    #[cfg(feature = "bootstrap")]
    datagram_errors: udp_error::Errors<'a>,
    entries: [Entry; COUNT],
    addr: [u8; 4],
    prefix: u8,
    up: bool,
    next_port: u16,
    #[cfg(feature = "bootstrap")]
    next_connect: u64,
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
    pub fn new((mut nic, mut rng): (Nic, Rng), storage: &'a mut Storage<'a>) -> Self {
        let mut config = Config::new(EthernetAddress(MAC).into());
        let mut seed = [0u8; 8];
        rng.fill(&mut seed).expect("network entropy");
        config.random_seed = u64::from_le_bytes(seed);
        let iface = Interface::new(config, &mut nic, now(memory::nanos()));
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
        #[cfg(feature = "bootstrap")]
        let datagram_errors = storage.error_buffers.attach(&mut sockets);
        Self {
            #[cfg(feature = "bootstrap")]
            datagram_errors,
            iface,
            nic,
            rng,
            sockets,
            handles,
            entries: [Entry::default(); COUNT],
            addr: [0; 4],
            prefix: 24,
            up: false,
            next_port: 49152 + (u16::from_le_bytes([seed[0], seed[1]]) & 0x3fff),
            #[cfg(feature = "bootstrap")]
            next_connect: 1,
            unix: unix::Unix::new(&mut storage.unix),
        }
    }
    pub fn entropy(&mut self, out: &mut [u8]) -> Result<()> {
        self.rng.fill(out)
    }
    pub fn seed(&mut self) -> Result<Option<[u8; 16]>> {
        let mut b = [0; 16];
        self.entropy(&mut b)?;
        Ok(Some(b))
    }
    pub fn stop(&mut self) {
        self.nic.stop();
        self.rng.stop()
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
        self.iface.update_ip_addrs(|ips| {
            ips.clear();
            if up && addr != [0; 4] {
                let ip = Address { ip: addr, port: 0 }.ip();
                ips.push(IpCidr::new(ip, prefix as u8)).unwrap();
            }
        });
        self.addr = addr;
        self.prefix = prefix as u8;
        self.up = up;
        #[cfg(feature = "bootstrap")]
        self.configure_route();
        Ok(())
    }
    fn on_link(&self, ip: [u8; 4]) -> bool {
        (u32::from_be_bytes(self.addr) ^ u32::from_be_bytes(ip)) & u32::from_be_bytes(self.mask())
            == 0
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
                    .poll_ingress_single(t, &mut self.nic, &mut self.sockets),
                PollIngressSingleResult::None
            ) {
                break;
            }
            #[cfg(feature = "bootstrap")]
            {
                self.update_clients(ns);
                self.collect_datagram_error();
            }
        }
        #[cfg(feature = "bootstrap")]
        {
            self.update_clients(ns);
            for i in STREAMS..COUNT {
                self.filter_datagrams(i);
            }
        }
        for _ in 0..8 {
            if matches!(
                self.iface.poll_egress(t, &mut self.nic, &mut self.sockets),
                PollResult::None
            ) {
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
        if let Some(slot) = unix_slot(i) {
            self.unix.close(slot);
            return;
        }
        match self.entries[i].role {
            Role::Free | Role::Closing => unreachable!("duplicate final socket close"),
            Role::Datagram => {
                self.udp_mut(i).close();
                #[cfg(feature = "bootstrap")]
                self.datagram_errors.clear(i);
            }
            Role::Stream => {}
            #[cfg(feature = "bootstrap")]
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
        i >= STREAMS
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
            #[cfg(feature = "bootstrap")]
            if self.entries[i].role == Role::Client && self.tcp(i).state() == tcp::State::Closed {
                return Err(NOT_CONNECTED);
            }
            self.entries[i].peer.ok_or(NOT_CONNECTED)
        } else {
            let entry = self.entries[i];
            #[cfg(feature = "bootstrap")]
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
            #[cfg(feature = "bootstrap")]
            Role::Client => self.client_ready(i),
            Role::Datagram => {
                let udp = self.udp(i);
                let mut flags = if udp.can_send() { POLLOUT } else { 0 };
                #[cfg(feature = "bootstrap")]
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
        if let Some(slot) = unix_slot(i) {
            return Ok(self.unix.queued(slot));
        }
        match self.entries[i].role {
            // UDP FIONREAD reports the next datagram length. Poll readiness
            // distinguishes an empty queue from a zero-length datagram.
            Role::Datagram => Ok(self.udp_mut(i).peek().map_or(0, |(packet, _)| packet.len())),
            Role::Accepted => Ok(self.tcp(i).recv_queue()),
            #[cfg(feature = "bootstrap")]
            Role::Client => Ok(self.tcp(i).recv_queue()),
            _ => Err(INVALID),
        }
    }
    pub fn receive(&mut self, i: usize, out: &mut [u8], peek: bool) -> Result<(usize, Address)> {
        let entry = self.entries[i];
        if entry.role == Role::Datagram {
            #[cfg(feature = "bootstrap")]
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
            #[cfg(feature = "bootstrap")]
            if !peek {
                self.filter_datagrams(i);
            }
            return Ok((n, source.into()));
        }
        #[cfg(feature = "bootstrap")]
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
            #[cfg(feature = "bootstrap")]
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
            if self.iface.get_source_address(&dest.addr).is_none() || !self.on_link(remote.ip) {
                return Err(101);
            }
            self.autobind(i)?;
            self.udp_mut(i)
                .send_slice(bytes, dest)
                .map_err(|e| match e {
                    udp::SendError::BufferFull => AGAIN,
                    udp::SendError::Unaddressable => INVALID,
                })?;
            #[cfg(feature = "bootstrap")]
            {
                self.entries[i].last_datagram = Some(remote);
            }
            return Ok(bytes.len());
        }
        match entry.role {
            Role::Accepted => {}
            #[cfg(feature = "bootstrap")]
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
    ) -> Result<usize> {
        if let Some(slot) = unix_slot(i) {
            self.unix.maybe_autobind(slot)?;
            return self.unix.send_with_rights(
                slot,
                bytes,
                None,
                unix::Credentials::root(pid),
                unix::Rights::EMPTY,
                now,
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
        #[cfg(feature = "bootstrap")]
        let keepidle = e.keepidle.unwrap_or(7200);
        #[cfg(not(feature = "bootstrap"))]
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
            #[cfg(feature = "bootstrap")]
            (0, 11) if !tcp => {
                e.recv_errors = value != 0;
                if !e.recv_errors {
                    self.datagram_errors.clear(i);
                }
            }
            (1, 2) => e.reuse = value != 0,
            (1, 9) if tcp => e.keepalive = value != 0,
            (6, 1) if tcp => e.nodelay = value != 0,
            #[cfg(feature = "bootstrap")]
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
            #[cfg(feature = "bootstrap")]
            (0, 11) if self.datagram(i) => Ok(e.recv_errors as i32),
            (1, 2) => Ok(e.reuse as i32),
            (1, 3) => Ok(if self.datagram(i) { 2 } else { 1 }),
            #[cfg(feature = "bootstrap")]
            (1, 4) => Ok(self.socket_error(i)),
            #[cfg(not(feature = "bootstrap"))]
            (1, 4) => Ok(0),
            (1, 8) if !self.datagram(i) => Ok(TCP_RECEIVE_BUFFER as i32),
            (1, 7 | 8) => Ok(BUFFER as i32),
            (1, 9) if !self.datagram(i) => Ok(e.keepalive as i32),
            (1, 30) => Ok((e.role == Role::Listening) as i32),
            (1, 38) => Ok(if self.datagram(i) { 17 } else { 6 }),
            (1, 39) => Ok(2),
            (6, 1) if !self.datagram(i) => Ok(e.nodelay as i32),
            #[cfg(feature = "bootstrap")]
            (6, 4) if !self.datagram(i) => Ok(e.keepidle.unwrap_or(7200) as i32),
            _ => Err(92),
        }
    }
}
