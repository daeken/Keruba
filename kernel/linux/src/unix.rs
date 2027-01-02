//! Bounded local sockets. The scheduler owns one provider, so no reference
//! into userspace or another task survives an operation or a blocking retry.
#[cfg(feature = "disk")]
use keruba_linux::vfs::Node;
use keruba_linux::{
    fd::{POLLERR, POLLHUP, POLLIN, POLLOUT, PassedFd},
    vfs::{Result, Timespec},
};

mod send;
mod timeout;
use send::{AGAIN, SendRequest, TOO_LARGE, send_plan};
pub(crate) use timeout::ReceiveTimeout;

pub(crate) const SOCKETS: usize = if cfg!(feature = "server-root") {
    96
} else {
    32
};
// Every listener and queued descriptor must fit the ownership traversal.
#[cfg(feature = "server-root")]
type SocketMask = u128;
#[cfg(not(feature = "server-root"))]
type SocketMask = u32;
const _: () = assert!(SOCKETS <= SocketMask::BITS as usize);
// Hold one complete ordinary staged write. With a smaller socket queue
// blocking callers saw a short write even on an empty stream.
pub(crate) const BUFFER: usize = crate::io::STAGE;
pub(crate) const ADDRESS_MAX: usize = 110;
const RECORDS: usize = 8;
pub(crate) const MAX_RIGHTS: usize = 8;
const MAX_IN_FLIGHT: usize = SOCKETS * RECORDS * MAX_RIGHTS;
const BACKLOG: usize = 8;

const INVALID: i32 = 22;
const PIPE: i32 = 32;
const DEST_REQUIRED: i32 = 89;
const WRONG_TYPE: i32 = 91;
const NOT_SUPPORTED: i32 = 95;
const ADDRESS_IN_USE: i32 = 98;
const RESET: i32 = 104;
const NO_BUFFER: i32 = 105;
const ALREADY_CONNECTED: i32 = 106;
const NOT_CONNECTED: i32 = 107;
const REFUSED: i32 = 111;
const RDHUP: u16 = 0x2000;

pub(crate) type Buffers = [[u8; BUFFER]; SOCKETS];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Stream = 1,
    Datagram = 2,
    Seqpacket = 5,
}

impl Kind {
    pub(crate) fn decode(value: u32) -> Result<Self> {
        match value {
            1 => Ok(Self::Stream),
            2 => Ok(Self::Datagram),
            5 => Ok(Self::Seqpacket),
            _ => Err(94),
        }
    }

    pub(crate) fn packet(self) -> bool {
        self != Self::Stream
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Address {
    bytes: [u8; ADDRESS_MAX - 2],
    len: u8,
    nul: bool,
}

impl Address {
    pub(crate) const UNNAMED: Self = Self {
        bytes: [0; ADDRESS_MAX - 2],
        len: 0,
        nul: false,
    };

    pub(crate) fn decode(raw: &[u8]) -> Result<Self> {
        if !(2..=ADDRESS_MAX).contains(&raw.len()) {
            return Err(INVALID);
        }
        if raw[..2] != [1, 0] {
            return Err(97);
        }
        let bytes = &raw[2..];
        if bytes.is_empty() {
            return Ok(Self::UNNAMED);
        }
        if bytes[0] == 0 {
            return Ok(Self::from_name(bytes, false));
        }
        let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
        Ok(Self::from_name(&bytes[..end], end < ADDRESS_MAX - 2))
    }

    fn from_name(bytes: &[u8], nul: bool) -> Self {
        let mut name = Self::UNNAMED;
        name.bytes[..bytes.len()].copy_from_slice(bytes);
        name.len = bytes.len() as u8;
        name.nul = nul;
        name
    }

    pub(crate) fn encoded(self, out: &mut [u8; ADDRESS_MAX]) -> usize {
        let len = usize::from(self.len);
        out[..2].copy_from_slice(&[1, 0]);
        out[2..2 + len].copy_from_slice(&self.bytes[..len]);
        if self.nul {
            out[2 + len] = 0;
        }
        2 + len + usize::from(self.nul)
    }

    pub(crate) fn unnamed(self) -> bool {
        self.len == 0
    }

    pub(crate) fn path(&self) -> Option<&[u8]> {
        (!self.unnamed() && self.bytes[0] != 0).then(|| &self.bytes[..usize::from(self.len)])
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BoundName {
    #[cfg(feature = "disk")]
    Path(Node),
    Abstract(Address),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Credentials {
    pub(crate) pid: i32,
    pub(crate) uid: u32,
    pub(crate) gid: u32,
}

impl Credentials {
    pub(crate) const fn root(pid: i32) -> Self {
        Self {
            pid,
            uid: 0,
            gid: 0,
        }
    }

    pub(crate) const UNKNOWN: Self = Self {
        pid: 0,
        uid: u32::MAX,
        gid: u32::MAX,
    };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Peer {
    slot: usize,
    generation: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Right {
    pub(crate) fd: PassedFd,
    pub(crate) socket: Option<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Rights(pub(crate) [Option<Right>; MAX_RIGHTS]);

impl Rights {
    pub(crate) const EMPTY: Self = Self([None; MAX_RIGHTS]);

    pub(crate) fn iter(self) -> impl Iterator<Item = Right> {
        self.0.into_iter().flatten()
    }

    fn socket_mask(self) -> SocketMask {
        self.iter()
            .filter_map(|right| right.socket)
            .fold(0, |set, socket| set | (1 << socket))
    }
}

pub(crate) struct SendOptions {
    pub(crate) credentials: Credentials,
    pub(crate) rights: Rights,
    pub(crate) arrival: Timespec,
    pub(crate) nonblock: bool,
}

#[derive(Clone, Copy)]
struct Record {
    size: usize,
    from: Address,
    arrival: Timespec,
    credentials: Credentials,
    rights: Rights,
}

impl Record {
    const EMPTY: Self = Self {
        size: 0,
        from: Address::UNNAMED,
        arrival: Timespec { sec: 0, nsec: 0 },
        credentials: Credentials::UNKNOWN,
        rights: Rights::EMPTY,
    };
}

struct Queue {
    records: [Record; RECORDS],
    count: usize,
    first: usize,
    bytes: usize,
    head: usize,
}

impl Queue {
    const EMPTY: Self = Self {
        records: [Record::EMPTY; RECORDS],
        count: 0,
        first: 0,
        bytes: 0,
        head: 0,
    };

    fn front(&self) -> Option<Record> {
        (self.count != 0).then(|| self.records[self.first])
    }

    fn records(&self) -> impl Iterator<Item = &Record> {
        (0..self.count).map(|i| &self.records[(self.first + i) % RECORDS])
    }

    fn tail(&self) -> usize {
        (self.first + self.count) % RECORDS
    }

    fn last(&self) -> usize {
        (self.first + self.count - 1) % RECORDS
    }

    fn send(
        &mut self,
        buffer: &mut [u8; BUFFER],
        payload: &[u8],
        mut record: Record,
        packet: bool,
        capacity: usize,
        nonblock: bool,
    ) -> Result<usize> {
        let merge = !packet
            && self.count != 0
            && self.records[self.last()].credentials == record.credentials
            && self.records[self.last()].rights == Rights::EMPTY
            && record.rights == Rights::EMPTY;
        // Enrol a blocking send for retry before touching bytes or rights.
        // The plan also distinguishes an empty stream write from a packet
        // with a zero-length payload, which still needs a record.
        let Some(plan) = send_plan(SendRequest {
            buffer: BUFFER,
            head: self.head,
            queued: self.bytes,
            capacity,
            length: payload.len(),
            packet,
            nonblock,
            can_record: merge || self.count < RECORDS,
        })?
        else {
            return Ok(0);
        };
        let (size, tail, first) = (plan.size, plan.tail, plan.first);
        buffer[tail..tail + first].copy_from_slice(&payload[..first]);
        buffer[..size - first].copy_from_slice(&payload[first..size]);
        self.bytes = plan.next_queued;
        if merge {
            let last = self.last();
            self.records[last].size += size;
        } else {
            record.size = size;
            let tail = self.tail();
            self.records[tail] = record;
            self.count += 1;
        }
        Ok(size)
    }

    fn receive(
        &mut self,
        buffer: &[u8; BUFFER],
        out: &mut [u8],
        packet: bool,
        peek: bool,
        passcred: bool,
    ) -> Result<Received> {
        let record = self.front().ok_or(AGAIN)?;
        // A credential-bearing stream receive stops at a change of sender.
        let available = if packet || passcred || record.rights != Rights::EMPTY {
            record.size
        } else {
            self.records()
                .take_while(|packet| packet.rights == Rights::EMPTY)
                .map(|packet| packet.size)
                .sum()
        };
        let copied = available.min(out.len());
        let first = copied.min(BUFFER - self.head);
        out[..first].copy_from_slice(&buffer[self.head..self.head + first]);
        out[first..copied].copy_from_slice(&buffer[..copied - first]);
        if !peek {
            let consumed = if packet { record.size } else { copied };
            self.head = (self.head + consumed) % BUFFER;
            self.bytes -= consumed;
            if consumed != 0 {
                self.records[self.first].rights = Rights::EMPTY;
            }
            if packet {
                self.pop();
            } else {
                let mut remaining = consumed;
                while remaining != 0 {
                    let record = &mut self.records[self.first];
                    if remaining < record.size {
                        record.size -= remaining;
                        break;
                    }
                    remaining -= record.size;
                    self.pop();
                }
            }
        }
        Ok(Received {
            copied,
            size: if packet { available } else { copied },
            from: record.from,
            timestamp: None,
            credentials: passcred.then_some(record.credentials),
            rights: record.rights,
        })
    }

    fn pop(&mut self) {
        self.first = (self.first + 1) % RECORDS;
        self.count -= 1;
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Received {
    pub(crate) copied: usize,
    pub(crate) size: usize,
    pub(crate) from: Address,
    pub(crate) timestamp: Option<(i32, Timespec)>,
    pub(crate) credentials: Option<Credentials>,
    pub(crate) rights: Rights,
}

impl Received {
    const EOF: Self = Self {
        copied: 0,
        size: 0,
        from: Address::UNNAMED,
        timestamp: None,
        credentials: None,
        rights: Rights::EMPTY,
    };
}

struct Listener {
    queue: [usize; BACKLOG],
    first: usize,
    count: usize,
    limit: usize,
    credentials: Credentials,
}

struct Endpoint {
    generation: u32,
    kind: Option<Kind>,
    local: Address,
    bound: Option<BoundName>,
    peer: Option<Peer>,
    peer_name: Address,
    peer_credentials: Credentials,
    listener: Option<Listener>,
    rx: Queue,
    rcvbuf: usize,
    receive_timeout: ReceiveTimeout,
    sndbuf: usize,
    reuse_addr: bool,
    passcred: bool,
    timestamp: Option<i32>,
    error: Option<i32>,
    read_closed: bool,
    write_closed: bool,
}

impl Endpoint {
    const EMPTY: Self = Self {
        generation: 0,
        kind: None,
        local: Address::UNNAMED,
        bound: None,
        peer: None,
        peer_name: Address::UNNAMED,
        peer_credentials: Credentials::UNKNOWN,
        listener: None,
        rx: Queue::EMPTY,
        rcvbuf: BUFFER,
        receive_timeout: ReceiveTimeout::UNLIMITED,
        sndbuf: BUFFER,
        reuse_addr: false,
        passcred: false,
        timestamp: None,
        error: None,
        read_closed: false,
        write_closed: false,
    };

    fn key(&self, slot: usize) -> Peer {
        Peer {
            slot,
            generation: self.generation,
        }
    }
}

pub(crate) struct Unix<'a> {
    entries: [Endpoint; SOCKETS],
    buffers: &'a mut Buffers,
    next_name: u32,
    released: [Option<PassedFd>; MAX_IN_FLIGHT],
    released_count: usize,
}

impl<'a> Unix<'a> {
    pub(crate) const fn new(buffers: &'a mut Buffers) -> Self {
        Self {
            entries: [const { Endpoint::EMPTY }; SOCKETS],
            buffers,
            next_name: 0,
            released: [None; MAX_IN_FLIGHT],
            released_count: 0,
        }
    }

    pub(crate) fn open(&mut self, kind: Kind) -> Result<usize> {
        let slot = self
            .entries
            .iter()
            .position(|e| e.kind.is_none() && e.generation != u32::MAX)
            .ok_or(NO_BUFFER)?;
        self.entries[slot].generation += 1;
        self.entries[slot].kind = Some(kind);
        Ok(slot)
    }

    fn reset(&mut self, slot: usize) {
        self.entries[slot] = Endpoint {
            generation: self.entries[slot].generation,
            ..Endpoint::EMPTY
        };
    }

    pub(crate) fn close(&mut self, slot: usize) {
        if let Some(listener) = self.entries[slot].listener.take() {
            for index in 0..listener.count {
                self.close_connection(listener.queue[(listener.first + index) % BACKLOG], true);
            }
        }
        self.close_connection(slot, false);
    }

    fn close_connection(&mut self, slot: usize, unaccepted: bool) {
        let endpoint = &self.entries[slot];
        if endpoint.kind != Some(Kind::Datagram)
            && (unaccepted || endpoint.rx.count != 0)
            && let Some(peer) = endpoint.peer
            && self.live_peer(peer).is_some()
        {
            self.entries[peer.slot].error = Some(RESET);
        }
        let first = self.entries[slot].rx.first;
        for i in 0..self.entries[slot].rx.count {
            let rights = self.entries[slot].rx.records[(first + i) % RECORDS].rights;
            self.defer_release(rights);
        }
        self.reset(slot);
    }

    fn defer_release(&mut self, rights: Rights) {
        for right in rights.iter() {
            self.released[self.released_count] = Some(right.fd);
            self.released_count += 1;
        }
    }

    pub(crate) fn released_fd(&mut self) -> Option<PassedFd> {
        self.released_count = self.released_count.checked_sub(1)?;
        self.released[self.released_count].take()
    }

    pub(crate) fn kind(&self, slot: usize) -> Kind {
        self.entries[slot].kind.expect("open UNIX socket")
    }

    fn live_peer(&self, key: Peer) -> Option<&Endpoint> {
        let endpoint = &self.entries[key.slot];
        (endpoint.kind.is_some() && endpoint.generation == key.generation).then_some(endpoint)
    }

    fn link(&mut self, local: usize, remote: usize, credentials: Credentials) {
        self.entries[local].peer = Some(self.entries[remote].key(remote));
        self.entries[local].peer_name = self.entries[remote].local;
        self.entries[local].peer_credentials = credentials;
    }

    pub(crate) fn pair(&mut self, kind: Kind, credentials: Credentials) -> Result<(usize, usize)> {
        let left = self.open(kind)?;
        let right = match self.open(kind) {
            Ok(right) => right,
            Err(e) => {
                self.reset(left);
                return Err(e);
            }
        };
        self.link(left, right, credentials);
        self.link(right, left, credentials);
        Ok((left, right))
    }

    pub(crate) fn check_bind(&self, slot: usize) -> Result<()> {
        if self.entries[slot].bound.is_some() || !self.entries[slot].local.unnamed() {
            return Err(INVALID);
        }
        Ok(())
    }

    pub(crate) fn bind(&mut self, slot: usize, addr: Address, name: BoundName) -> Result<()> {
        self.check_bind(slot)?;
        if self
            .entries
            .iter()
            .any(|endpoint| endpoint.bound == Some(name))
        {
            return Err(ADDRESS_IN_USE);
        }
        self.entries[slot].local = addr;
        self.entries[slot].bound = Some(name);
        Ok(())
    }

    pub(crate) fn autobind(&mut self, slot: usize) -> Result<()> {
        self.check_bind(slot)?;
        for _ in 0..=SOCKETS {
            let mut bytes = [0; 6];
            for (i, out) in bytes[1..].iter_mut().rev().enumerate() {
                *out = b"0123456789abcdef"[((self.next_name >> (i * 4)) & 15) as usize];
            }
            self.next_name = (self.next_name + 1) & 0xfffff;
            let addr = Address::from_name(&bytes, false);
            match self.bind(slot, addr, BoundName::Abstract(addr)) {
                Err(ADDRESS_IN_USE) => continue,
                result => return result,
            }
        }
        Err(ADDRESS_IN_USE)
    }

    pub(crate) fn maybe_autobind(&mut self, slot: usize) -> Result<()> {
        if self.entries[slot].passcred && self.entries[slot].local.unnamed() {
            self.autobind(slot)?;
        }
        Ok(())
    }

    fn resolve(&self, name: BoundName, kind: Kind) -> Result<usize> {
        let target = self
            .entries
            .iter()
            .position(|endpoint| endpoint.bound == Some(name))
            .ok_or(REFUSED)?;
        if self.kind(target) != kind {
            return Err(WRONG_TYPE);
        }
        Ok(target)
    }

    pub(crate) fn listen(
        &mut self,
        slot: usize,
        backlog: i32,
        credentials: Credentials,
    ) -> Result<()> {
        if self.kind(slot) == Kind::Datagram {
            return Err(NOT_SUPPORTED);
        }
        let endpoint = &mut self.entries[slot];
        if endpoint.bound.is_none() || endpoint.peer.is_some() {
            return Err(INVALID);
        }
        let limit = (backlog.max(0) as usize + 1).min(BACKLOG);
        if let Some(listener) = &mut endpoint.listener {
            listener.limit = limit;
        } else {
            endpoint.listener = Some(Listener {
                queue: [0; BACKLOG],
                first: 0,
                count: 0,
                limit,
                credentials,
            });
        }
        Ok(())
    }

    pub(crate) fn connect(
        &mut self,
        slot: usize,
        name: Option<BoundName>,
        credentials: Credentials,
    ) -> Result<()> {
        let kind = self.kind(slot);
        if kind == Kind::Datagram {
            if let Some(name) = name {
                let remote = self.resolve(name, kind)?;
                self.link(slot, remote, Credentials::UNKNOWN);
            } else {
                self.entries[slot].peer = None;
            }
            return Ok(());
        }
        if self.entries[slot].peer.is_some() {
            return Err(ALREADY_CONNECTED);
        }
        if self.entries[slot].listener.is_some() {
            return Err(INVALID);
        }
        let remote = self.resolve(name.ok_or(INVALID)?, kind)?;
        let listener = self.entries[remote].listener.as_ref().ok_or(REFUSED)?;
        if listener.count >= listener.limit {
            return Err(AGAIN);
        }
        let peer_credentials = listener.credentials;
        let child = self.open(kind)?;
        self.entries[child].local = self.entries[remote].local;
        self.entries[child].reuse_addr = self.entries[remote].reuse_addr;
        self.entries[child].passcred = self.entries[remote].passcred;
        self.entries[child].timestamp = self.entries[remote].timestamp;
        self.entries[child].rcvbuf = self.entries[remote].rcvbuf;
        self.entries[child].sndbuf = self.entries[remote].sndbuf;
        self.link(slot, child, peer_credentials);
        self.link(child, slot, credentials);
        let listener = self.entries[remote].listener.as_mut().unwrap();
        listener.queue[(listener.first + listener.count) % BACKLOG] = child;
        listener.count += 1;
        Ok(())
    }

    pub(crate) fn accept(&mut self, slot: usize) -> Result<(usize, Address)> {
        let listener = self.entries[slot].listener.as_mut().ok_or(INVALID)?;
        if listener.count == 0 {
            return Err(AGAIN);
        }
        let child = listener.queue[listener.first];
        listener.first = (listener.first + 1) % BACKLOG;
        listener.count -= 1;
        Ok((child, self.entries[child].peer_name))
    }

    pub(crate) fn address(&self, slot: usize, peer: bool) -> Result<Address> {
        let endpoint = &self.entries[slot];
        if !peer {
            return Ok(endpoint.local);
        }
        let key = endpoint.peer.ok_or(NOT_CONNECTED)?;
        Ok(self.live_peer(key).map_or(endpoint.peer_name, |e| e.local))
    }

    pub(crate) fn queued(&self, slot: usize) -> usize {
        let queue = &self.entries[slot].rx;
        if self.kind(slot).packet() {
            queue.front().map_or(0, |r| r.size)
        } else {
            queue.bytes
        }
    }

    pub(crate) fn ready(&self, slot: usize) -> u16 {
        let src = &self.entries[slot];
        let Some(kind) = src.kind else { return POLLERR };
        if let Some(listener) = &src.listener {
            return if listener.count != 0 { POLLIN } else { 0 };
        }
        let key = src.peer;
        let dst = key.and_then(|key| self.live_peer(key));
        let eof = src.read_closed
            || kind != Kind::Datagram && key.is_some() && dst.is_none_or(|p| p.write_closed);
        let mut ready = if src.rx.count != 0 || eof { POLLIN } else { 0 };
        if src.error.is_some() {
            ready |= POLLERR;
        }
        if eof {
            ready |= RDHUP;
        }
        if src.write_closed
            || dst.is_some_and(|p| p.read_closed)
            || dst.is_none()
            || dst.is_some_and(|p| p.rx.count < RECORDS && p.rx.bytes < p.rcvbuf)
        {
            ready |= POLLOUT;
        }
        if kind != Kind::Datagram && dst.is_none() || src.read_closed && src.write_closed {
            ready |= POLLHUP;
        }
        ready
    }

    pub(crate) fn shutdown(&mut self, slot: usize, how: i32) -> Result<()> {
        if !(0..=2).contains(&how) {
            return Err(INVALID);
        }
        let endpoint = &mut self.entries[slot];
        if endpoint.peer.is_none() {
            return Err(NOT_CONNECTED);
        }
        if how != 1 {
            endpoint.read_closed = true;
        }
        if how != 0 {
            endpoint.write_closed = true;
        }
        Ok(())
    }

    #[cfg(test)]
    fn send(
        &mut self,
        slot: usize,
        bytes: &[u8],
        destination: Option<BoundName>,
        credentials: Credentials,
    ) -> Result<usize> {
        self.send_with_rights(
            slot,
            bytes,
            destination,
            SendOptions {
                credentials,
                rights: Rights::EMPTY,
                arrival: Timespec::default(),
                nonblock: false,
            },
        )
    }

    fn ownership_edges(&self, slot: usize) -> SocketMask {
        let endpoint = &self.entries[slot];
        let queued = endpoint
            .rx
            .records()
            .fold(0, |set, record| set | record.rights.socket_mask());
        endpoint.listener.as_ref().map_or(queued, |listener| {
            (0..listener.count).fold(queued, |set, i| {
                set | (1 << listener.queue[(listener.first + i) % BACKLOG])
            })
        })
    }

    // Endpoints own queued references and listeners own unaccepted children.
    // Peers are weak references. Reject cycles so ordinary close can release
    // every queued reference without a separate collector.
    fn creates_cycle(&self, destination: usize, rights: Rights) -> bool {
        let mut pending = rights.socket_mask();
        let mut visited = 0;
        while pending != 0 {
            let slot = pending.trailing_zeros() as usize;
            if slot == destination {
                return true;
            }
            visited |= 1 << slot;
            pending |= self.ownership_edges(slot);
            pending &= !visited;
        }
        false
    }

    pub(crate) fn send_with_rights(
        &mut self,
        slot: usize,
        bytes: &[u8],
        destination: Option<BoundName>,
        options: SendOptions,
    ) -> Result<usize> {
        let SendOptions {
            credentials,
            rights,
            arrival,
            nonblock,
        } = options;
        let kind = self.kind(slot);
        if kind == Kind::Stream && bytes.is_empty() && rights != Rights::EMPTY {
            return Err(INVALID);
        }
        let source = &self.entries[slot];
        if source.write_closed {
            return Err(PIPE);
        }
        if kind != Kind::Datagram && destination.is_some() {
            return Err(if source.peer.is_some() {
                ALREADY_CONNECTED
            } else {
                NOT_SUPPORTED
            });
        }
        let remote = if let Some(name) = destination {
            self.resolve(name, kind)?
        } else {
            let key = source.peer.ok_or(if kind == Kind::Datagram {
                DEST_REQUIRED
            } else {
                NOT_CONNECTED
            })?;
            self.live_peer(key).ok_or(if kind == Kind::Datagram {
                REFUSED
            } else {
                PIPE
            })?;
            key.slot
        };
        if self.entries[remote].read_closed {
            return Err(PIPE);
        }
        if kind == Kind::Datagram
            && self.entries[remote]
                .peer
                .is_some_and(|peer| peer != source.key(slot))
        {
            return Err(1);
        }
        if self.creates_cycle(remote, rights) {
            return Err(40);
        }
        let record = Record {
            size: 0,
            from: if kind == Kind::Datagram {
                source.local
            } else {
                Address::UNNAMED
            },
            arrival,
            credentials,
            rights,
        };
        let capacity = self.entries[remote].rcvbuf;
        if kind.packet() && bytes.len() > source.sndbuf {
            return Err(TOO_LARGE);
        }
        self.entries[remote].rx.send(
            &mut self.buffers[remote],
            bytes,
            record,
            kind.packet(),
            capacity,
            nonblock,
        )
    }

    pub(crate) fn receive(
        &mut self,
        slot: usize,
        bytes: &mut [u8],
        peek: bool,
        read_control: bool,
    ) -> Result<Received> {
        let kind = self.kind(slot);
        let endpoint = &self.entries[slot];
        if kind != Kind::Datagram && endpoint.peer.is_none() {
            return Err(NOT_CONNECTED);
        }
        if endpoint.rx.count == 0 || !kind.packet() && bytes.is_empty() {
            if let Some(error) = endpoint.error {
                self.entries[slot].error = None;
                return Err(error);
            }
            if endpoint.read_closed
                || kind != Kind::Datagram
                    && endpoint
                        .peer
                        .is_some_and(|peer| self.live_peer(peer).is_none_or(|p| p.write_closed))
                || !kind.packet() && bytes.is_empty()
            {
                return Ok(Received::EOF);
            }
            return Err(AGAIN);
        }
        let passcred = read_control && endpoint.passcred;
        // Local datagrams and sequenced packets are delivered to the
        // receive queue at send time. Peeking must retain their timestamp.
        let timestamp = if read_control && kind.packet() {
            endpoint
                .timestamp
                .zip(endpoint.rx.front().map(|r| r.arrival))
        } else {
            None
        };
        let mut message = self.entries[slot].rx.receive(
            &self.buffers[slot],
            bytes,
            kind.packet(),
            peek,
            passcred,
        )?;
        message.timestamp = timestamp;
        if !peek {
            self.defer_release(message.rights);
        }
        if !read_control {
            message.rights = Rights::EMPTY;
        }
        Ok(message)
    }

    pub(crate) fn peer_credentials(&self, slot: usize) -> Credentials {
        self.entries[slot].peer_credentials
    }

    pub(crate) fn get_opt(&mut self, slot: usize, level: i32, opt: i32) -> Result<i32> {
        let kind = self.kind(slot);
        let endpoint = &mut self.entries[slot];
        match (level, opt) {
            (1, 2) => Ok(i32::from(endpoint.reuse_addr)),
            (1, 3) => Ok(kind as i32),
            (1, 4) => Ok(endpoint.error.take().unwrap_or(0)),
            (1, 38) => Ok(0),
            (1, 7) => Ok(endpoint.sndbuf as i32),
            (1, 8) => Ok(endpoint.rcvbuf as i32),
            (1, 16) => Ok(i32::from(endpoint.passcred)),
            (1, 29 | 35 | 63 | 64) => Ok(i32::from(endpoint.timestamp == Some(opt))),
            (1, 30) => Ok(i32::from(endpoint.listener.is_some())),
            (1, 39) => Ok(1),
            _ => Err(92),
        }
    }

    pub(crate) fn receive_timeout(&self, slot: usize) -> ReceiveTimeout {
        self.entries[slot].receive_timeout
    }

    pub(crate) fn set_receive_timeout(&mut self, slot: usize, timeout: ReceiveTimeout) {
        self.entries[slot].receive_timeout = timeout;
    }

    pub(crate) fn set_opt(&mut self, slot: usize, level: i32, opt: i32, value: i32) -> Result<()> {
        let endpoint = &mut self.entries[slot];
        match (level, opt) {
            (1, 2) => endpoint.reuse_addr = value != 0,
            (1, 7 | 32) => {
                endpoint.sndbuf = value.max(1024).saturating_mul(2).min(BUFFER as i32) as usize
            }
            (1, 8 | 33) => {
                endpoint.rcvbuf = value.max(1024).saturating_mul(2).min(BUFFER as i32) as usize
            }
            (1, 16) => endpoint.passcred = value != 0,
            (1, 29 | 35 | 63 | 64) => endpoint.timestamp = (value != 0).then_some(opt),
            _ => return Err(92),
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
