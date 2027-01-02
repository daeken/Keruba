//! One outstanding IPv4 error report per UDP endpoint on client builds.
//! Only the kernel uses this receive-only ICMP tap. It has no user descriptor.
use super::{Address, DATAGRAMS, Network, Role, STREAMS};
use smoltcp::{
    iface::{SocketHandle, SocketSet},
    socket::raw,
    wire::{Icmpv4Message, Icmpv4Packet, IpProtocol, IpVersion, Ipv4Packet},
};

const PAYLOAD: usize = 1472;

pub(super) struct Buffers {
    packet: [raw::PacketMetadata; 1],
    data: [u8; 1536],
    reports: [Option<Report>; DATAGRAMS],
}

impl Buffers {
    pub(super) const fn empty() -> Self {
        Self {
            packet: [raw::PacketMetadata::EMPTY],
            data: [0; 1536],
            reports: [None; DATAGRAMS],
        }
    }

    pub(super) fn attach<'a>(&'a mut self, sockets: &mut SocketSet<'a>) -> Errors<'a> {
        let rx = raw::PacketBuffer::new(&mut self.packet[..], &mut self.data[..]);
        let tx = raw::PacketBuffer::new(&mut [][..], &mut [][..]);
        let handle = sockets.add(raw::Socket::new(
            Some(IpVersion::Ipv4),
            Some(IpProtocol::Icmp),
            rx,
            tx,
        ));
        Errors {
            handle,
            reports: &mut self.reports,
        }
    }
}

pub(super) struct Errors<'a> {
    handle: SocketHandle,
    reports: &'a mut [Option<Report>; DATAGRAMS],
}

impl Errors<'_> {
    pub(super) fn queued(&self, id: usize) -> bool {
        self.reports[id - STREAMS].is_some()
    }

    pub(super) fn clear(&mut self, id: usize) {
        self.reports[id - STREAMS] = None;
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Report {
    pub(crate) errno: i32,
    pub(crate) kind: u8,
    pub(crate) code: u8,
    pub(crate) info: u32,
    pub(crate) offender: Address,
    pub(crate) destination: Address,
    pub(crate) size: usize,
    pub(crate) payload: [u8; PAYLOAD],
}

// ICMP can quote just the original IP and UDP headers. A complete
// IPv4 packet parser would reject that valid, shortened quotation.
fn report(packet: &[u8], local: [u8; 4]) -> Option<(u16, Report)> {
    let outer = Ipv4Packet::new_checked(packet).ok()?;
    if outer.dst_addr().octets() != local || outer.next_header() != IpProtocol::Icmp {
        return None;
    }
    let icmp = Icmpv4Packet::new_checked(outer.payload()).ok()?;
    if !icmp.verify_checksum() {
        return None;
    }
    let code = icmp.msg_code();
    let (kind, errno) = match (icmp.msg_type(), code) {
        (Icmpv4Message::DstUnreachable, 0) => (3, 101),
        (Icmpv4Message::DstUnreachable, 1) => (3, 113),
        (Icmpv4Message::DstUnreachable, 2) => (3, 92),
        (Icmpv4Message::DstUnreachable, 3) => (3, 111),
        (Icmpv4Message::DstUnreachable, 4) => (3, 90),
        (Icmpv4Message::TimeExceeded, 0..=1) => (11, 113),
        _ => return None,
    };
    let bytes = outer.payload();
    let quote = bytes.get(8..)?;
    let header_len = usize::from(quote.first()? & 15) * 4;
    if header_len < 20
        || quote.len() < header_len + 8
        || quote[0] >> 4 != 4
        || quote[9] != 17
        || quote[12..16] != local
        || u16::from_be_bytes([quote[6], quote[7]]) & 0x3fff != 0
    {
        return None;
    }
    let total = usize::from(u16::from_be_bytes([quote[2], quote[3]]));
    let udp = &quote[header_len..];
    let length = usize::from(u16::from_be_bytes([udp[4], udp[5]]));
    if !(8..=PAYLOAD + 8).contains(&length) || length + header_len != total {
        return None;
    }
    let size = udp.len().min(length) - 8;
    let mut payload = [0; PAYLOAD];
    payload[..size].copy_from_slice(&udp[8..8 + size]);
    Some((
        u16::from_be_bytes([udp[0], udp[1]]),
        Report {
            errno,
            kind,
            code,
            info: if errno == 90 {
                u32::from(u16::from_be_bytes([bytes[6], bytes[7]]))
            } else {
                0
            },
            offender: Address {
                ip: outer.src_addr().octets(),
                port: 0,
            },
            destination: Address {
                ip: quote[16..20].try_into().ok()?,
                port: u16::from_be_bytes([udp[2], udp[3]]),
            },
            size,
            payload,
        },
    ))
}

impl Network<'_> {
    // Called once per ingress frame, before polling for the next one.
    pub(super) fn collect_icmp(&mut self) {
        let receiver = self
            .sockets
            .get_mut::<raw::Socket>(self.datagram_errors.handle);
        let Ok(packet) = receiver.recv() else { return };
        #[cfg(feature = "xavier-ethernet")]
        self.echo.deliver(packet, self.addr);
        let Some((port, report)) = report(packet, self.addr) else {
            return;
        };
        for (entry, slot) in self.entries[STREAMS..]
            .iter_mut()
            .zip(self.datagram_errors.reports.iter_mut())
        {
            // Only associate a reply with a destination this socket used.
            if entry.role != Role::Datagram
                || entry.local.port != port
                || entry.last_datagram != Some(report.destination)
                || entry.peer.is_some_and(|peer| peer != report.destination)
            {
                continue;
            }
            if entry.recv_errors {
                if slot.is_some() {
                    return;
                }
                *slot = Some(report);
            } else if entry.peer.is_none() || !matches!(report.errno, 90 | 92 | 111) {
                return;
            }
            entry.pending_error = Some(report.errno);
            return;
        }
    }

    pub(crate) fn datagram_error(&self, id: usize) -> Option<Report> {
        self.datagram_errors.reports[id - STREAMS]
    }

    pub(crate) fn pop_datagram_error(&mut self, id: usize) {
        self.datagram_errors.clear(id);
        self.entries[id].pending_error = None;
    }
}
