//! Read-only rtnetlink dumps for BusyBox's IPv4/link display.
//!
//! Native-endian Linux netlink headers and attributes carry one eth0 snapshot.
//! IPv4 addresses retain network byte order. The caller supplies the bound port
//! ID for reply headers, and a kernel sender (pid 0) for recvmsg's sockaddr_nl.

use super::{Ipv4Config, LinkStats};

const INVALID: i32 = 22;
const MESSAGE_SIZE: i32 = 90;
const NOT_SUPPORTED: i32 = 95;
const ADDRESS_FAMILY: i32 = 97;

const HEADER: usize = 16;
const MULTI: u16 = 2;
const REQUEST_DUMP: u16 = 0x301;
const DONE: u16 = 3;
const NEWLINK: u16 = 16;
const GETLINK: u16 = 18;
const NEWADDR: u16 = 20;
const GETADDR: u16 = 22;
const NEWROUTE: u16 = 24;
const GETROUTE: u16 = 26;
const UNSPEC: u8 = 0;
const INET: u8 = 2;
const PACKET: u8 = 17;

const IFNAME: &[u8] = b"eth0\0";
const IFLA_ADDRESS: u16 = 1;
const IFLA_BROADCAST: u16 = 2;
const IFLA_IFNAME: u16 = 3;
const IFLA_MTU: u16 = 4;
const IFLA_OPERSTATE: u16 = 16;
const IFLA_STATS64: u16 = 23;
const IFLA_CARRIER: u16 = 33;
const IFA_ADDRESS: u16 = 1;
const IFA_LOCAL: u16 = 2;
const IFA_LABEL: u16 = 3;
const IFA_BROADCAST: u16 = 4;
const RTA_DST: u16 = 1;
const RTA_OIF: u16 = 4;
const RTA_GATEWAY: u16 = 5;
const RTA_PREFSRC: u16 = 7;

pub(super) struct Interface {
    pub mac: [u8; 6],
    pub index: u32,
    pub up: bool,
    pub config: Option<Ipv4Config>,
    pub stats: LinkStats,
}

struct Writer<'a> {
    out: &'a mut [u8],
    used: usize,
    seq: u32,
    port: u32,
}

impl Writer<'_> {
    fn take(&mut self, n: usize) -> Result<&mut [u8], i32> {
        let end = self.used.checked_add(n).ok_or(MESSAGE_SIZE)?;
        let buffer = self.out.get_mut(self.used..end).ok_or(MESSAGE_SIZE)?;
        self.used = end;
        Ok(buffer)
    }

    fn start(&mut self, kind: u16, body: &[u8]) -> Result<usize, i32> {
        let start = self.used;
        let seq = self.seq;
        let port = self.port;
        let msg = self.take(HEADER + body.len())?;
        msg[4..6].copy_from_slice(&kind.to_ne_bytes());
        msg[6..8].copy_from_slice(&MULTI.to_ne_bytes());
        msg[8..12].copy_from_slice(&seq.to_ne_bytes());
        msg[12..HEADER].copy_from_slice(&port.to_ne_bytes());
        msg[HEADER..].copy_from_slice(body);
        Ok(start)
    }

    fn attr(&mut self, kind: u16, value: &[u8]) -> Result<(), i32> {
        let length = 4 + value.len();
        let attr = self.take(length.next_multiple_of(4))?;
        attr[..2].copy_from_slice(&(length as u16).to_ne_bytes());
        attr[2..4].copy_from_slice(&kind.to_ne_bytes());
        attr[4..length].copy_from_slice(value);
        attr[length..].fill(0);
        Ok(())
    }

    fn finish(&mut self, start: usize) {
        let length = (self.used - start) as u32;
        self.out[start..start + 4].copy_from_slice(&length.to_ne_bytes());
    }
}

fn link(wire: &mut Writer<'_>, eth: &Interface) -> Result<(), i32> {
    let mut body = [0; 16]; // ifinfomsg
    body[2..4].copy_from_slice(&1u16.to_ne_bytes()); // ARPHRD_ETHER
    body[4..8].copy_from_slice(&eth.index.to_ne_bytes());
    let mut flags = 0x1002u32; // IFF_MULTICAST | IFF_BROADCAST
    if eth.up {
        flags |= 0x10041; // IFF_LOWER_UP | IFF_RUNNING | IFF_UP
    }
    body[8..12].copy_from_slice(&flags.to_ne_bytes());
    let start = wire.start(NEWLINK, &body)?;
    wire.attr(IFLA_IFNAME, IFNAME)?;
    wire.attr(IFLA_ADDRESS, &eth.mac)?;
    wire.attr(IFLA_BROADCAST, &[0xff; 6])?;
    wire.attr(IFLA_MTU, &1500u32.to_ne_bytes())?;
    wire.attr(IFLA_OPERSTATE, &[if eth.up { 6 } else { 2 }])?; // UP or DOWN
    wire.attr(IFLA_CARRIER, &[u8::from(eth.up)])?;

    // struct rtnl_link_stats64 in Linux UAPI order. Counters absent from the
    // snapshot are zero. The first 24 fields also match older Linux layouts.
    let s = eth.stats;
    let mut counters = [0; 25 * 8];
    for (field, count) in counters.chunks_exact_mut(8).zip([
        s.rx_packets,
        s.tx_packets,
        s.rx_bytes,
        s.tx_bytes,
        0,
        s.tx_errors,
    ]) {
        field.copy_from_slice(&count.to_ne_bytes());
    }
    wire.attr(IFLA_STATS64, &counters)?;
    wire.finish(start);
    Ok(())
}

fn subnet_mask(prefix: u8) -> u32 {
    u32::MAX.checked_shl(32 - u32::from(prefix)).unwrap_or(0)
}

fn address(wire: &mut Writer<'_>, index: u32, config: Ipv4Config) -> Result<(), i32> {
    let flags = if config.dhcp { 0 } else { 0x80 }; // IFA_F_PERMANENT
    let mut body = [INET, config.prefix, flags, 0, 0, 0, 0, 0]; // ifaddrmsg
    body[4..].copy_from_slice(&index.to_ne_bytes());
    let start = wire.start(NEWADDR, &body)?;
    wire.attr(IFA_ADDRESS, &config.address)?;
    wire.attr(IFA_LOCAL, &config.address)?;
    wire.attr(IFA_LABEL, IFNAME)?;
    if config.prefix <= 30 {
        let broadcast = u32::from_be_bytes(config.address) | !subnet_mask(config.prefix);
        wire.attr(IFA_BROADCAST, &broadcast.to_be_bytes())?;
    }
    wire.finish(start);
    Ok(())
}

fn routes(wire: &mut Writer<'_>, index: u32, config: Ipv4Config) -> Result<(), i32> {
    // A /32 has no connected subnet in the main table. The local host route
    // belongs in the local table, which this interface does not expose.
    if config.prefix < 32 {
        let body = [INET, config.prefix, 0, 0, 254, 2, 253, 1, 0, 0, 0, 0]; // rtmsg
        let start = wire.start(NEWROUTE, &body)?;
        if config.prefix != 0 {
            let subnet = u32::from_be_bytes(config.address) & subnet_mask(config.prefix);
            wire.attr(RTA_DST, &subnet.to_be_bytes())?;
        }
        wire.attr(RTA_OIF, &index.to_ne_bytes())?;
        wire.attr(RTA_PREFSRC, &config.address)?;
        wire.finish(start);
    }

    if let Some(gateway) = config.gateway.filter(|_| config.prefix != 0) {
        let protocol = if config.dhcp { 16 } else { 4 }; // DHCP or STATIC
        let body = [INET, 0, 0, 0, 254, protocol, 0, 1, 0, 0, 0, 0]; // rtmsg
        let start = wire.start(NEWROUTE, &body)?;
        wire.attr(RTA_OIF, &index.to_ne_bytes())?;
        wire.attr(RTA_GATEWAY, &gateway)?;
        wire.attr(RTA_PREFSRC, &config.address)?;
        wire.finish(start);
    }
    Ok(())
}

/// Encode one bounded multipart dump, including its zero-status NLMSG_DONE.
/// Empty snapshots produce only NLMSG_DONE. The output is unchanged on error.
/// A BusyBox rtgenmsg request may contain three unspecified padding bytes
/// inside its declared length. Any alignment bytes after that length are zero.
pub(super) fn dump(
    request: &[u8],
    port: u32,
    interface: Option<Interface>,
    out: &mut [u8],
) -> Result<usize, i32> {
    let header = request.get(..HEADER).ok_or(INVALID)?;
    let length = u32::from_ne_bytes(header[..4].try_into().unwrap()) as usize;
    if !matches!(length, 17 | 20)
        || request.len() < length
        || request.len() > length.next_multiple_of(4)
        || request[length..].iter().any(|&byte| byte != 0)
    {
        return Err(INVALID);
    }
    let kind = u16::from_ne_bytes(header[4..6].try_into().unwrap());
    let flags = u16::from_ne_bytes(header[6..8].try_into().unwrap());
    if flags != REQUEST_DUMP || !matches!(kind, GETLINK | GETADDR | GETROUTE) {
        return Err(NOT_SUPPORTED);
    }
    let family = request[HEADER];
    if !matches!(family, UNSPEC | INET) && !(kind == GETLINK && family == PACKET) {
        return Err(ADDRESS_FAMILY);
    }

    // The largest reply is one link with statistics and the done message.
    let mut bytes = [0; 320];
    let mut wire = Writer {
        out: &mut bytes,
        used: 0,
        seq: u32::from_ne_bytes(header[8..12].try_into().unwrap()),
        port,
    };
    if let Some(eth) = interface {
        if eth.index == 0 || eth.index > i32::MAX as u32 {
            return Err(INVALID);
        }
        if kind == GETLINK {
            link(&mut wire, &eth)?;
        } else if let Some(config) = eth.config.filter(|config| config.address != [0; 4]) {
            if config.prefix > 32 {
                return Err(INVALID);
            }
            if kind == GETADDR {
                address(&mut wire, eth.index, config)?;
            } else {
                routes(&mut wire, eth.index, config)?;
            }
        }
    }
    let done = wire.start(DONE, &[0; 4])?;
    wire.finish(done);
    let length = wire.used;
    out.get_mut(..length)
        .ok_or(MESSAGE_SIZE)?
        .copy_from_slice(&bytes[..length]);
    Ok(length)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SEQ: u32 = 0x1234_5678;
    const PORT: u32 = 87;
    const IP: [u8; 4] = [192, 0, 2, 203];
    const GATEWAY: [u8; 4] = [192, 0, 2, 193];

    fn request(kind: u16, family: u8) -> [u8; 20] {
        let mut req = [0; 20];
        req[..4].copy_from_slice(&20u32.to_ne_bytes());
        req[4..6].copy_from_slice(&kind.to_ne_bytes());
        req[6..8].copy_from_slice(&0x301u16.to_ne_bytes());
        req[8..12].copy_from_slice(&SEQ.to_ne_bytes());
        // The request may leave nlmsg_pid zero. Replies use the bound port.
        req[16..].copy_from_slice(&[family, 0x11, 0x22, 0x33]);
        req
    }

    fn snapshot() -> Interface {
        Interface {
            mac: [2, 1, 2, 3, 4, 5],
            index: 9,
            up: true,
            config: Some(Ipv4Config {
                address: IP,
                prefix: 26,
                gateway: Some(GATEWAY),
                dhcp: true,
                ..Ipv4Config::default()
            }),
            stats: LinkStats {
                rx_packets: 0x1_0000_0003,
                rx_bytes: 0x2_0000_0004,
                tx_packets: 5,
                tx_bytes: 6,
                tx_errors: 7,
            },
        }
    }

    fn message<'a>(bytes: &mut &'a [u8], kind: u16) -> &'a [u8] {
        let len = u32::from_ne_bytes(bytes[..4].try_into().unwrap()) as usize;
        assert!(len >= 16 && len <= bytes.len() && len % 4 == 0);
        assert_eq!(bytes[4..6], kind.to_ne_bytes());
        assert_eq!(bytes[6..8], 2u16.to_ne_bytes());
        assert_eq!(bytes[8..12], SEQ.to_ne_bytes());
        assert_eq!(bytes[12..16], PORT.to_ne_bytes());
        let body = &bytes[16..len];
        *bytes = &bytes[len..];
        body
    }

    fn attr<'a>(bytes: &mut &'a [u8], kind: u16) -> &'a [u8] {
        let len = u16::from_ne_bytes(bytes[..2].try_into().unwrap()) as usize;
        assert!(len >= 4 && len.next_multiple_of(4) <= bytes.len());
        assert_eq!(bytes[2..4], kind.to_ne_bytes());
        let value = &bytes[4..len];
        let aligned = len.next_multiple_of(4);
        assert!(bytes[len..aligned].iter().all(|&padding| padding == 0));
        *bytes = &bytes[aligned..];
        value
    }

    fn done(mut bytes: &[u8]) {
        assert_eq!(message(&mut bytes, 3), [0; 4]);
        assert!(bytes.is_empty());
    }

    #[test]
    fn encodes_ethernet_fields_and_native_64_bit_counters() {
        let mut out = [0x99; 320];
        let n = dump(&request(18, 17), PORT, Some(snapshot()), &mut out).unwrap();
        assert_eq!(n, 316);
        assert_eq!(out[n..], [0x99; 4]);
        let mut bytes = &out[..n];
        let body = message(&mut bytes, 16);
        assert_eq!(body[..2], [0, 0]);
        assert_eq!(body[2..4], 1u16.to_ne_bytes());
        assert_eq!(body[4..8], 9u32.to_ne_bytes());
        assert_eq!(body[8..12], 0x11043u32.to_ne_bytes());
        let mut attrs = &body[16..];
        assert_eq!(attr(&mut attrs, 3), b"eth0\0");
        assert_eq!(attr(&mut attrs, 1), [2, 1, 2, 3, 4, 5]);
        assert_eq!(attr(&mut attrs, 2), [0xff; 6]);
        assert_eq!(attr(&mut attrs, 4), 1500u32.to_ne_bytes());
        assert_eq!(attr(&mut attrs, 16), [6]);
        assert_eq!(attr(&mut attrs, 33), [1]);
        let counters = attr(&mut attrs, 23);
        assert_eq!(counters.len(), 200);
        for (field, value) in
            counters
                .chunks_exact(8)
                .zip([0x1_0000_0003u64, 5, 0x2_0000_0004, 6, 0, 7])
        {
            assert_eq!(field, value.to_ne_bytes());
        }
        assert_eq!(counters[48..], [0; 152]);
        assert!(attrs.is_empty());
        done(bytes);
    }

    #[test]
    fn encodes_ipv4_address_and_default_and_connected_routes() {
        let mut out = [0; 320];
        let n = dump(&request(22, 2), PORT, Some(snapshot()), &mut out).unwrap();
        let mut bytes = &out[..n];
        let body = message(&mut bytes, 20);
        assert_eq!(body[..4], [2, 26, 0, 0]);
        assert_eq!(body[4..8], 9u32.to_ne_bytes());
        let mut attrs = &body[8..];
        assert_eq!(attr(&mut attrs, 1), IP);
        assert_eq!(attr(&mut attrs, 2), IP);
        assert_eq!(attr(&mut attrs, 3), b"eth0\0");
        assert_eq!(attr(&mut attrs, 4), [192, 0, 2, 255]);
        assert!(attrs.is_empty());
        done(bytes);

        let n = dump(&request(26, 2), PORT, Some(snapshot()), &mut out).unwrap();
        let mut bytes = &out[..n];
        let body = message(&mut bytes, 24);
        assert_eq!(body[..12], [2, 26, 0, 0, 254, 2, 253, 1, 0, 0, 0, 0]);
        let mut attrs = &body[12..];
        assert_eq!(attr(&mut attrs, 1), [192, 0, 2, 192]);
        assert_eq!(attr(&mut attrs, 4), 9u32.to_ne_bytes());
        assert_eq!(attr(&mut attrs, 7), IP);
        assert!(attrs.is_empty());

        let body = message(&mut bytes, 24);
        assert_eq!(body[..12], [2, 0, 0, 0, 254, 16, 0, 1, 0, 0, 0, 0]);
        let mut attrs = &body[12..];
        assert_eq!(attr(&mut attrs, 4), 9u32.to_ne_bytes());
        assert_eq!(attr(&mut attrs, 5), GATEWAY);
        assert_eq!(attr(&mut attrs, 7), IP);
        assert!(attrs.is_empty());
        done(bytes);
    }

    #[test]
    fn handles_down_link_host_prefix_and_missing_configuration() {
        let mut out = [0; 320];
        let mut eth = snapshot();
        eth.up = false;
        eth.config = None;
        let n = dump(&request(18, 2), PORT, Some(eth), &mut out).unwrap();
        let mut bytes = &out[..n];
        let body = message(&mut bytes, 16);
        assert_eq!(body[8..12], 0x1002u32.to_ne_bytes());
        done(bytes);

        let mut eth = snapshot();
        eth.config = Some(Ipv4Config {
            address: IP,
            prefix: 32,
            ..Ipv4Config::default()
        });
        let n = dump(&request(22, 0), PORT, Some(eth), &mut out).unwrap();
        let mut bytes = &out[..n];
        let body = message(&mut bytes, 20);
        assert_eq!(body[..4], [2, 32, 0x80, 0]);
        let mut attrs = &body[8..];
        attr(&mut attrs, 1);
        attr(&mut attrs, 2);
        attr(&mut attrs, 3);
        assert!(attrs.is_empty());
        done(bytes);

        let mut eth = snapshot();
        eth.config = None;
        let n = dump(&request(26, 2), PORT, Some(eth), &mut out).unwrap();
        done(&out[..n]);
        let n = dump(&request(18, 0), PORT, None, &mut out).unwrap();
        done(&out[..n]);
    }

    #[test]
    fn checks_request_sizes_families_flags_and_padding() {
        let mut out = [0; 320];
        let mut req = request(18, 0);
        req[..4].copy_from_slice(&17u32.to_ne_bytes());
        for end in [0, 16, 18, 19, 20] {
            assert_eq!(dump(&req[..end], PORT, None, &mut out), Err(22));
        }
        let n = dump(&req[..17], PORT, None, &mut out).unwrap();
        done(&out[..n]);
        req[17..].fill(0);
        let n = dump(&req, PORT, None, &mut out).unwrap();
        done(&out[..n]);

        let mut req = request(18, 0);
        req[6..8].copy_from_slice(&1u16.to_ne_bytes());
        assert_eq!(dump(&req, PORT, None, &mut out), Err(95));
        assert_eq!(dump(&request(16, 0), PORT, None, &mut out), Err(95));
        assert_eq!(dump(&request(22, 10), PORT, None, &mut out), Err(97));
        assert_eq!(dump(&request(26, 17), PORT, None, &mut out), Err(97));
    }

    #[test]
    fn capacity_and_invalid_snapshot_errors_do_not_modify_output() {
        let mut small = [0x5a; 315];
        assert_eq!(
            dump(&request(18, 0), PORT, Some(snapshot()), &mut small),
            Err(90)
        );
        assert_eq!(small, [0x5a; 315]);
        let mut out = [0x5a; 320];
        let mut eth = snapshot();
        eth.config.as_mut().unwrap().prefix = 33;
        assert_eq!(dump(&request(22, 2), PORT, Some(eth), &mut out), Err(22));
        assert_eq!(out, [0x5a; 320]);

        let mut eth = snapshot();
        eth.config.as_mut().unwrap().prefix = 0;
        let n = dump(&request(22, 2), PORT, Some(eth), &mut out).unwrap();
        let mut bytes = &out[..n];
        assert_eq!(message(&mut bytes, 20)[..4], [2, 0, 0, 0]);
        done(bytes);
    }
}
