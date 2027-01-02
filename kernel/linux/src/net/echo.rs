//! IPv4 echo service for Alpine's ping. Users can supply a complete ICMP
//! echo request, never an IP header. smoltcp selects the source and emits the
//! IPv4 packet. A receive-only tap keeps the reply's TTL for Linux recvfrom.
use super::{
    AGAIN, Address, INVALID, NO_BUFFER, NOT_SUPPORTED, Network, POLLIN, POLLOUT, Result, route,
};
use smoltcp::{
    iface::{SocketHandle, SocketSet},
    socket::{icmp, raw},
    wire::{Icmpv4Message, Icmpv4Packet, IpProtocol, IpVersion, Ipv4Packet},
};

const CLIENTS: usize = 2;
const DEPTH: usize = 2;
const MTU: usize = 1500;
pub(crate) const MAX: usize = MTU - 20;
pub(super) const HANDLES: usize = CLIENTS + 1;
const BASE: usize = route::END;

pub(crate) fn slot(id: usize) -> Option<usize> {
    (BASE..BASE + CLIENTS).contains(&id).then(|| id - BASE)
}

pub(super) struct Buffers {
    rx: [u8; MTU],
    rx_meta: [raw::PacketMetadata; 1],
    tx: [[u8; MAX * DEPTH]; CLIENTS],
    tx_meta: [[icmp::PacketMetadata; DEPTH]; CLIENTS],
    clients: [Client; CLIENTS],
}

impl Buffers {
    pub(super) const fn empty() -> Self {
        Self {
            rx: [0; MTU],
            rx_meta: [raw::PacketMetadata::EMPTY],
            tx: [[0; MAX * DEPTH]; CLIENTS],
            tx_meta: [[icmp::PacketMetadata::EMPTY; DEPTH]; CLIENTS],
            clients: [const { Client::EMPTY }; CLIENTS],
        }
    }

    pub(super) fn attach<'a>(&'a mut self, sockets: &mut SocketSet<'a>) -> Service<'a> {
        let rx = sockets.add(raw::Socket::new(
            Some(IpVersion::Ipv4),
            Some(IpProtocol::Icmp),
            raw::PacketBuffer::new(&mut self.rx_meta[..], &mut self.rx[..]),
            raw::PacketBuffer::new(&mut [][..], &mut [][..]),
        ));
        let mut queues = self.tx.iter_mut().zip(self.tx_meta.iter_mut());
        let tx = core::array::from_fn(|_| {
            let (data, meta) = queues.next().unwrap();
            sockets.add(icmp::Socket::new(
                icmp::PacketBuffer::new(&mut [][..], &mut [][..]),
                icmp::PacketBuffer::new(&mut meta[..], &mut data[..]),
            ))
        });
        Service {
            rx,
            tx,
            clients: &mut self.clients,
        }
    }
}

pub(super) struct Service<'a> {
    rx: SocketHandle,
    tx: [SocketHandle; CLIENTS],
    clients: &'a mut [Client; CLIENTS],
}

#[derive(Clone, Copy, Eq, PartialEq)]
struct Request {
    remote: [u8; 4],
    ident: u16,
    sequence: u16,
    size: usize,
}

fn parse(bytes: &[u8], remote: [u8; 4], kind: Icmpv4Message) -> Result<Request> {
    if bytes.len() > MAX {
        return Err(90);
    }
    if bytes.len() < 8 {
        return Err(INVALID);
    }
    let packet = Icmpv4Packet::new_checked(bytes).map_err(|_| INVALID)?;
    if packet.msg_type() != kind || packet.msg_code() != 0 {
        return Err(NOT_SUPPORTED);
    }
    if !packet.verify_checksum() {
        return Err(INVALID);
    }
    Ok(Request {
        remote,
        ident: packet.echo_ident(),
        sequence: packet.echo_seq_no(),
        size: bytes.len(),
    })
}

struct Client {
    used: bool,
    bound: [u8; 4],
    peer: Option<Address>,
    pending: [Option<Request>; 8],
    next: usize,
    replies: [[u8; MTU]; DEPTH],
    lengths: [usize; DEPTH],
    head: usize,
    received: usize,
}

impl Client {
    const EMPTY: Self = Self {
        used: false,
        bound: [0; 4],
        peer: None,
        pending: [None; 8],
        next: 0,
        replies: [[0; MTU]; DEPTH],
        lengths: [0; DEPTH],
        head: 0,
        received: 0,
    };

    fn deliver(&mut self, request: Request, packet: &[u8]) {
        let Some(token) = self
            .pending
            .iter_mut()
            .find(|token| **token == Some(request))
        else {
            return;
        };
        *token = None;
        if self.received < DEPTH {
            let tail = (self.head + self.received) % DEPTH;
            self.replies[tail][..packet.len()].copy_from_slice(packet);
            self.lengths[tail] = packet.len();
            self.received += 1;
        }
    }

    fn pop(&mut self, out: &mut [u8], peek: bool) -> Result<(usize, Address)> {
        if self.received == 0 {
            return Err(AGAIN);
        }
        let len = self.lengths[self.head].min(out.len());
        let packet = &self.replies[self.head];
        let ip = packet[12..16].try_into().unwrap();
        out[..len].copy_from_slice(&packet[..len]);
        if !peek {
            self.lengths[self.head] = 0;
            self.head = (self.head + 1) % DEPTH;
            self.received -= 1;
        }
        Ok((len, Address { ip, port: 0 }))
    }

    fn clear(&mut self) {
        self.pending.fill(None);
        self.lengths.fill(0);
        self.next = 0;
        self.head = 0;
        self.received = 0;
    }
}

impl Service<'_> {
    pub(super) fn reconfigure(&mut self) {
        for client in self.clients.iter_mut() {
            client.clear();
        }
    }
    pub(super) fn close(&mut self, slot: usize) {
        let client = &mut self.clients[slot];
        client.used = false;
        client.bound = [0; 4];
        client.peer = None;
        client.clear();
    }
    pub(super) fn queued(&self, slot: usize) -> usize {
        let client = &self.clients[slot];
        client.lengths[client.head]
    }
    pub(super) fn read(
        &mut self,
        slot: usize,
        out: &mut [u8],
        peek: bool,
    ) -> Result<(usize, Address)> {
        self.clients[slot].pop(out, peek)
    }

    fn deliver(&mut self, packet: &[u8], local: [u8; 4]) {
        let Ok(ip) = Ipv4Packet::new_checked(packet) else {
            return;
        };
        if ip.dst_addr().octets() != local
            || ip.next_header() != IpProtocol::Icmp
            || ip.total_len() as usize != packet.len()
            || packet.len() > MTU
        {
            return;
        }
        let Ok(reply) = parse(
            ip.payload(),
            ip.src_addr().octets(),
            Icmpv4Message::EchoReply,
        ) else {
            return;
        };
        for client in self.clients.iter_mut() {
            client.deliver(reply, packet);
        }
    }
}

impl Network<'_> {
    pub(crate) fn open_echo(&mut self) -> Result<usize> {
        for (i, client) in self.echo.clients.iter_mut().enumerate() {
            let tx = self.sockets.get_mut::<icmp::Socket>(self.echo.tx[i]);
            // A just-closed descriptor can still have a datagram queued for ARP.
            if !client.used && tx.send_queue() == 0 {
                client.used = true;
                tx.set_hop_limit(None);
                return Ok(BASE + i);
            }
        }
        Err(NO_BUFFER)
    }

    pub(super) fn collect_echo(&mut self) {
        if let Ok(packet) = self.sockets.get_mut::<raw::Socket>(self.echo.rx).recv() {
            self.echo.deliver(packet, self.addr);
        }
    }

    pub(super) fn echo_ready(&self, i: usize) -> u16 {
        let tx = self.sockets.get::<icmp::Socket>(self.echo.tx[i]);
        let mut flags = if tx.can_send() { POLLOUT } else { 0 };
        if self.echo.queued(i) != 0 {
            flags |= POLLIN;
        }
        flags
    }

    pub(crate) fn echo_name(&self, i: usize, peer: bool) -> Result<Address> {
        let c = &self.echo.clients[i];
        if peer {
            return c.peer.ok_or(super::NOT_CONNECTED);
        }
        let ip = if c.peer.is_some() && c.bound == [0; 4] {
            self.addr
        } else {
            c.bound
        };
        Ok(Address { ip, port: 1 })
    }

    pub(crate) fn bind_echo(&mut self, i: usize, local: Address) -> Result<()> {
        if local.ip != [0; 4] && local.ip != self.addr {
            return Err(99);
        }
        self.echo.clients[i].bound = local.ip;
        Ok(())
    }

    fn echo_destination(&self, i: usize, remote: Address) -> Result<()> {
        if !self.up || self.addr == [0; 4] {
            return Err(101);
        }
        let bound = self.echo.clients[i].bound;
        if bound != [0; 4] && self.addr != bound {
            return Err(99);
        }
        let dest = remote.ip;
        if matches!(dest[0], 0 | 127 | 224..=255) || dest == self.addr {
            return Err(101);
        }
        if self.on_link(dest) {
            let host = !u32::from_be_bytes(self.mask());
            if self.prefix < 31 && matches!(u32::from_be_bytes(dest) & host, n if n==0 || n==host) {
                return Err(13);
            }
        } else if self.iface.routes().get_default_ipv4_route().is_none() {
            return Err(101);
        }
        Ok(())
    }

    pub(crate) fn connect_echo(&mut self, i: usize, mut remote: Address) -> Result<()> {
        self.echo_destination(i, remote)?;
        remote.port = 0;
        self.echo.clients[i].clear();
        self.echo.clients[i].peer = Some(remote);
        Ok(())
    }

    pub(crate) fn send_echo(
        &mut self,
        i: usize,
        data: &[u8],
        remote: Option<Address>,
    ) -> Result<usize> {
        let peer = self.echo.clients[i].peer;
        let remote = remote.or(peer).ok_or(89)?;
        if peer.is_some_and(|p| p.ip != remote.ip) {
            return Err(106);
        }
        self.echo_destination(i, remote)?;
        let req = parse(data, remote.ip, Icmpv4Message::EchoRequest)?;
        if self
            .echo
            .clients
            .iter()
            .enumerate()
            .any(|(j, c)| j != i && c.pending.contains(&Some(req)))
        {
            return Err(98);
        }
        let tx = self.sockets.get_mut::<icmp::Socket>(self.echo.tx[i]);
        tx.send_slice(data, remote.ip()).map_err(|e| match e {
            icmp::SendError::BufferFull => AGAIN,
            icmp::SendError::Unaddressable => INVALID,
        })?;
        let client = &mut self.echo.clients[i];
        client.pending[client.next] = Some(req);
        client.next = (client.next + 1) % client.pending.len();
        Ok(data.len())
    }

    pub(crate) fn recv_echo(
        &mut self,
        i: usize,
        out: &mut [u8],
        peek: bool,
    ) -> Result<(usize, Address)> {
        self.echo.read(i, out, peek)
    }

    pub(crate) fn echo_ttl(&self, i: usize) -> u8 {
        self.sockets
            .get::<icmp::Socket>(self.echo.tx[i])
            .hop_limit()
            .unwrap_or(64)
    }

    pub(crate) fn set_echo_ttl(&mut self, i: usize, value: i32) -> Result<()> {
        let ttl = match value {
            -1 => None,
            1..=255 => Some(value as u8),
            _ => return Err(INVALID),
        };
        self.sockets
            .get_mut::<icmp::Socket>(self.echo.tx[i])
            .set_hop_limit(ttl);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply(remote: [u8; 4], local: [u8; 4], sequence: u16) -> [u8; 29] {
        let mut bytes = [0; 29];
        bytes[0] = 0x45;
        bytes[3] = 29;
        bytes[8] = 59;
        bytes[9] = 1;
        bytes[12..16].copy_from_slice(&remote);
        bytes[16..20].copy_from_slice(&local);
        bytes[24..26].copy_from_slice(&13u16.to_be_bytes());
        bytes[26..28].copy_from_slice(&sequence.to_be_bytes());
        bytes[28] = 23;
        Icmpv4Packet::new_unchecked(&mut bytes[20..]).fill_checksum();
        Ipv4Packet::new_unchecked(&mut bytes[..]).fill_checksum();
        bytes
    }

    #[test]
    fn only_one_matching_reply_is_delivered_and_reconfiguration_forgets_requests() {
        use smoltcp::iface::SocketStorage;
        let mut buffers = Buffers::empty();
        let mut storage = [const { SocketStorage::EMPTY }; HANDLES];
        let mut sockets = SocketSet::new(&mut storage[..]);
        let mut service = buffers.attach(&mut sockets);
        let remote = [192, 0, 2, 2];
        let local = [192, 0, 2, 5];
        let other = [192, 0, 2, 6];
        let request = Request {
            remote,
            ident: 13,
            sequence: 7,
            size: 9,
        };
        service.clients[1].used = true;
        service.clients[1].pending[0] = Some(request);
        let good = reply(remote, local, 7);
        let mut bad = good;
        bad[28] ^= 1;
        for packet in [
            bad,
            reply(other, local, 7),
            reply(remote, other, 7),
            reply(remote, local, 8),
        ] {
            service.deliver(&packet, local);
            assert_eq!(service.queued(1), 0);
        }
        service.deliver(&good, local);
        service.deliver(&good, local);
        assert_eq!(service.queued(0), 0);
        assert_eq!(service.queued(1), 29);
        let mut out = [0; 29];
        assert_eq!(service.read(1, &mut out, false).unwrap().0, 29);
        assert_eq!(out, good);
        assert_eq!(service.queued(1), 0);
        service.clients[1].pending[1] = Some(request);
        service.reconfigure();
        service.deliver(&good, local);
        assert_eq!(service.queued(1), 0);
    }
}
