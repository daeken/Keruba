//! AArch64 Linux socket ABI. Only staged copies cross this boundary. A retry
//! holds syscall scalars and is resolved against the caller's descriptors.

#[cfg(keruba_net_client)]
mod datagram;
#[cfg(feature = "xavier-ethernet")]
mod echo;
mod local;
mod route;

use crate::{
    Kernel, RETRY,
    net::{self, Address},
};
use keruba_linux::{
    fd::{O_CLOEXEC, O_NONBLOCK, Target},
    signal::SignalInfo,
    vfs::Result,
};

const AF_INET: u16 = 2;
const AGAIN: i32 = 11;
const INVALID: i32 = 22;
const NOT_SUPPORTED: i32 = 95;
const SOCK_FLAGS: u32 = O_NONBLOCK | O_CLOEXEC;
const DONTWAIT: u32 = 0x40;
const NOSIGNAL: u32 = 0x4000;
const PEEK: u32 = 2;
const MORE: u32 = 0x8000;
const STAGE: usize = 16384;
const CMSG_HEADER: usize = 16;
const CTRUNC: u32 = 0x8;

fn decode(data: &[u8]) -> Result<Address> {
    if data.len() < 16 || data[..2] != AF_INET.to_le_bytes() {
        return Err(97);
    }
    Ok(Address {
        ip: data[4..8].try_into().unwrap(),
        port: u16::from_be_bytes([data[2], data[3]]),
    })
}
fn encode(addr: Address) -> [u8; 16] {
    let mut data = [0; 16];
    data[..2].copy_from_slice(&AF_INET.to_le_bytes());
    data[2..4].copy_from_slice(&addr.port.to_be_bytes());
    data[4..8].copy_from_slice(&addr.ip);
    data
}

// SIOCGIFCONF returns one full LP64 ifreq per IPv4 address. A null
// destination is a size query. Linux never emits a partial record.
fn interface_record(ip: [u8; 4], length: i32, query: bool) -> Option<[u8; 40]> {
    if ip == [0; 4] || (!query && length < 40) {
        return None;
    }
    let mut out = [0; 40];
    out[..4].copy_from_slice(b"eth0");
    out[16..32].copy_from_slice(&encode(Address { ip, port: 0 }));
    Some(out)
}

// Linux uses the same LP64 msghdr and iovec layout on both architectures.
// Copy the descriptors once per message. Unix and IP sockets validate their
// own address and control layouts before consuming the staged data.
const MAX_IOV: usize = 64;
type Views = [(usize, usize); MAX_IOV];

/// Append a control record with the Linux LP64 header, including
/// partially fitting records. The caller pre-zeroes alignment padding.
fn write_control(out: &mut [u8], level: i32, kind: i32, payload: &[u8], flags: &mut u32) -> usize {
    let full = CMSG_HEADER + payload.len();
    if out.len() < full {
        *flags |= CTRUNC;
    }
    if out.len() < CMSG_HEADER {
        return 0;
    }
    let len = full.min(out.len());
    out[..8].copy_from_slice(&len.to_le_bytes());
    out[8..12].copy_from_slice(&level.to_le_bytes());
    out[12..16].copy_from_slice(&kind.to_le_bytes());
    out[CMSG_HEADER..len].copy_from_slice(&payload[..len - CMSG_HEADER]);
    full.next_multiple_of(8).min(out.len())
}

fn word(data: &[u8], offset: usize) -> usize {
    usize::from_le_bytes(data[offset..offset + 8].try_into().unwrap())
}

fn number(data: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(data[offset..offset + 4].try_into().unwrap())
}

struct Message {
    name: usize,
    name_len: usize,
    control: usize,
    control_len: usize,
    iov: Views,
    count: usize,
    length: usize,
}

impl Kernel<'_> {
    fn socket_message(&self, address: usize) -> Result<Message> {
        let mut header = [0; 56];
        self.copyin(address, &mut header)?;
        let count = word(&header, 24);
        if count > MAX_IOV {
            return Err(90);
        }
        let mut raw = [0; 16 * MAX_IOV];
        self.copyin(word(&header, 16), &mut raw[..count * 16])?;
        let mut iov = [(0, 0); MAX_IOV];
        let mut length = 0usize;
        for (view, record) in iov[..count].iter_mut().zip(raw.as_chunks::<16>().0) {
            *view = (word(record, 0), word(record, 8));
            length = length
                .checked_add(view.1)
                .filter(|n| *n <= isize::MAX as usize)
                .ok_or(INVALID)?;
        }
        Ok(Message {
            name: word(&header, 0),
            name_len: number(&header, 8) as usize,
            control: word(&header, 32),
            control_len: word(&header, 40),
            iov,
            count,
            length,
        })
    }
    fn signed32(&self, ptr: usize) -> Result<i32> {
        let mut data = [0; 4];
        self.copyin(ptr, &mut data)?;
        Ok(i32::from_le_bytes(data))
    }
    fn socket_address(&self, ptr: usize, len: usize) -> Result<Address> {
        if (len as i32) < 16 || len as u32 > 128 {
            return Err(INVALID);
        }
        let mut data = [0; 16];
        self.copyin(ptr, &mut data)?;
        decode(&data)
    }
    fn output_length(&self, ptr: usize, lenp: usize, max: usize) -> Result<usize> {
        let n = usize::try_from(self.signed32(lenp)?)
            .map_err(|_| INVALID)?
            .min(max);
        self.check_write(lenp, 4)?;
        self.check_write(ptr, n)?;
        Ok(n)
    }
    fn output_address(&mut self, ptr: usize, lenp: usize, n: usize, addr: Address) -> Result<()> {
        self.copyout(ptr, &encode(addr)[..n])?;
        self.copyout(lenp, &16i32.to_le_bytes())
    }
    fn install_socket(&mut self, id: usize, flags: u32) -> Result<usize> {
        let limit = self.process().nofile;
        match self.files.install(
            &mut self.tables[self.tasks[self.current].fd_table],
            limit,
            Target::Socket(id),
            2 | (flags & O_NONBLOCK),
            flags & O_CLOEXEC != 0,
        ) {
            Ok(fd) => Ok(fd as usize),
            Err(e) => {
                self.net.close(id);
                Err(e)
            }
        }
    }
    fn create_socket(&mut self, a: [usize; 6]) -> Result<usize> {
        if a[0] as i32 == 1 {
            return self.create_unix(a);
        }
        if a[0] as i32 == i32::from(net::route::FAMILY) {
            return self.create_route(a);
        }
        if a[0] as i32 != i32::from(AF_INET) {
            return Err(97);
        }
        let flags = a[1] as u32;
        if flags & !(SOCK_FLAGS | 15) != 0 {
            return Err(INVALID);
        }
        #[cfg(feature = "xavier-ethernet")]
        if flags & 15 == 3 && a[2] as i32 == 1 {
            self.files
                .check_install(self.fds(), self.process().nofile)?;
            let id = self.net.open_echo()?;
            return self.install_socket(id, flags);
        }
        let udp = match (flags & 15, a[2] as i32) {
            (1, 0 | 6) => false,
            (2, 0 | 17) => true,
            (1 | 2, _) => return Err(93),
            _ => return Err(94),
        };
        self.files
            .check_install(self.fds(), self.process().nofile)?;
        let id = self.net.open(udp)?;
        self.install_socket(id, flags)
    }
    fn accept_socket(&mut self, id: usize, addr: usize, lenp: usize, flags: u32) -> Result<usize> {
        if flags & !SOCK_FLAGS != 0 {
            return Err(INVALID);
        }
        self.files
            .check_install(self.fds(), self.process().nofile)?;
        let len = if addr != 0 {
            self.output_length(addr, lenp, 16)?
        } else {
            0
        };
        let (child, peer) = self.net.accept(id)?;
        let fd = self.install_socket(child, flags)?;
        if addr != 0 {
            self.output_address(addr, lenp, len, peer)?
        }
        Ok(fd)
    }
    fn receive_from(&mut self, id: usize, a: [usize; 6]) -> Result<usize> {
        let flags = a[3] as u32;
        if flags & !(PEEK | DONTWAIT | NOSIGNAL) != 0 {
            return Err(NOT_SUPPORTED);
        }
        let mut bytes = [0u8; STAGE];
        let len = a[2].min(STAGE);
        self.check_write(a[1], len)?;
        let with_peer = a[4] != 0 && self.net.datagram(id);
        let n = if with_peer {
            self.output_length(a[4], a[5], 16)?
        } else {
            0
        };
        let (read, peer) = self.net.receive(id, &mut bytes[..len], flags & PEEK != 0)?;
        self.copyout(a[1], &bytes[..read])?;
        if with_peer {
            self.output_address(a[4], a[5], n, peer)?
        }
        Ok(read)
    }
    fn send_to(&mut self, id: usize, a: [usize; 6]) -> Result<usize> {
        let flags = a[3] as u32;
        if flags & !(DONTWAIT | NOSIGNAL | MORE) != 0 {
            return Err(NOT_SUPPORTED);
        }
        if self.net.datagram(id) && a[2] > 1472 {
            return Err(90);
        }
        let dest = if a[4] == 0 {
            None
        } else {
            Some(self.socket_address(a[4], a[5])?)
        };
        let mut bytes = [0u8; STAGE];
        let data = &mut bytes[..a[2].min(STAGE)];
        self.copyin(a[1], data)?;
        let result = self.net.send(id, data, dest);
        if result == Err(32) && flags & NOSIGNAL == 0 {
            let _ = self.queue_local(self.current, SignalInfo::new(13, 128));
        }
        result
    }
    fn getrandom(&mut self, a: [usize; 6]) -> Result<usize> {
        let flags = a[2] as u32;
        if flags & !7 != 0 || flags & 6 == 6 {
            return Err(INVALID);
        }
        // Linux allows a short result. Bound the time spent in the polling
        // driver and never expose partially supplied or uninitialized bytes.
        let mut data = [0u8; 512];
        let n = a[1].min(data.len());
        self.check_write(a[0], n)?;
        self.net.entropy(&mut data[..n])?;
        self.copyout(a[0], &data[..n])?;
        Ok(n)
    }
    #[cfg(keruba_net_client)]
    fn connect_ipv4(&mut self, id: usize, a: [usize; 6], nonblock: bool) -> Result<usize> {
        let addr = self.socket_address(a[1], a[2])?;
        match self.net.connect(id, addr, nonblock, crate::memory::nanos()) {
            Err(AGAIN) => {
                self.task_mut().pending.connect = Some(self.net.connect_wait(id));
                Err(RETRY)
            }
            result => result.map(|_| 0),
        }
    }

    pub(crate) fn socket_call(&mut self, num: usize, a: [usize; 6]) -> Result<usize> {
        match num {
            198 => return self.create_socket(a),
            199 => return self.unix_pair(a),
            278 => return self.getrandom(a),
            _ => {}
        }
        let fd = a[0] as i32;
        let Target::Socket(id) = self.fd_target(fd)? else {
            return Err(88);
        };
        #[cfg(keruba_net_client)]
        if num == 203
            && let Some(wait) = self.task().pending.connect
        {
            return match self.net.resume_connect(id, wait) {
                Err(AGAIN) => Err(RETRY),
                result => result.map(|_| 0),
            };
        }
        let nonblock = self.files.getfl(self.fds(), fd)? & O_NONBLOCK != 0
            || matches!(num, 206 | 207 | 269) && a[3] as u32 & DONTWAIT != 0
            || matches!(num, 211 | 212) && a[2] as u32 & DONTWAIT != 0;
        #[cfg(feature = "xavier-ethernet")]
        if let Some(slot) = net::echo::slot(id) {
            let result = self.echo_call(num, slot, a);
            return if result == Err(AGAIN) && !nonblock {
                Err(RETRY)
            } else {
                result
            };
        }
        let result = if let Some(slot) = net::unix_slot(id) {
            self.unix_call(num, slot, a, nonblock)
        } else if let Some(slot) = net::route::slot(id) {
            self.route_call(num, slot, a)
        } else {
            match num {
                200 => {
                    let addr = self.socket_address(a[1], a[2])?;
                    self.net.bind(id, addr).map(|_| 0)
                }
                201 => self.net.listen(id).map(|_| 0),
                202 | 242 => {
                    self.accept_socket(id, a[1], a[2], if num == 242 { a[3] as u32 } else { 0 })
                }
                #[cfg(keruba_net_client)]
                203 => self.connect_ipv4(id, a, nonblock),
                #[cfg(not(keruba_net_client))]
                203 => Err(NOT_SUPPORTED),
                204 | 205 => {
                    let addr = self.net.address(id, num == 205)?;
                    let n = self.output_length(a[1], a[2], 16)?;
                    self.output_address(a[1], a[2], n, addr)?;
                    Ok(0)
                }
                206 => self.send_to(id, a),
                207 => self.receive_from(id, a),
                208 => {
                    if (a[4] as i32) < 4 {
                        return Err(INVALID);
                    }
                    let value = self.signed32(a[3])?;
                    self.net
                        .set_opt(id, a[1] as i32, a[2] as i32, value)
                        .map(|_| 0)
                }
                209 => {
                    let value = self.net.get_opt(id, a[1] as i32, a[2] as i32)?;
                    let n = self.output_length(a[3], a[4], 4)?;
                    self.copyout(a[3], &value.to_le_bytes()[..n])?;
                    self.copyout(a[4], &(n as i32).to_le_bytes())?;
                    #[cfg(keruba_net_client)]
                    if (a[1] as i32, a[2] as i32) == (1, 4) {
                        self.net.clear_socket_error(id);
                    }
                    Ok(0)
                }
                210 => self.net.shutdown(id, a[1] as i32).map(|_| 0),
                #[cfg(keruba_net_client)]
                211 if self.net.datagram(id) => self.udp_sendmsg(id, a[1], a[2] as u32),
                #[cfg(keruba_net_client)]
                212 if self.net.datagram(id) => self.udp_recvmsg(id, a[1], a[2] as u32),
                #[cfg(keruba_net_client)]
                269 if self.net.datagram(id) => self.udp_sendmmsg(id, a),
                _ => Err(NOT_SUPPORTED),
            }
        };
        if result == Err(AGAIN) && !nonblock {
            #[cfg(keruba_net_client)]
            if num == 212 && a[2] as u32 & datagram::ERRQUEUE != 0 {
                return Err(AGAIN);
            }
            if matches!(num, 207 | 212) && self.net.datagram_read_closed(id) {
                return Ok(0);
            }
            if matches!(num, 202 | 207 | 212 | 242) {
                return self.wait_socket_receive(id);
            }
            Err(RETRY)
        } else {
            result
        }
    }

    pub(crate) fn socket_ioctl(&mut self, id: usize, req: u32, ptr: usize) -> Result<usize> {
        if req == 0x541b {
            let n = self.net.queued(id)? as i32;
            self.copyout(ptr, &n.to_le_bytes())?;
            return Ok(0);
        }
        if net::unix_slot(id).is_some() {
            return Err(25);
        }
        if req == 0x8912 {
            let mut header = [0; 16];
            self.copyin(ptr, &mut header)?;
            let length = i32::from_le_bytes(header[..4].try_into().unwrap());
            let buffer = usize::from_le_bytes(header[8..].try_into().unwrap());
            let mut written = 0;
            if let Some(row) = interface_record(self.net.ip(), length, buffer == 0) {
                if buffer != 0 {
                    self.copyout(buffer, &row)?;
                }
                written = row.len() as i32;
            }
            self.copyout(ptr, &written.to_le_bytes())?;
            return Ok(0);
        }
        if !matches!(
            req,
            0x8913..=0x8916 | 0x8919 | 0x891b | 0x891c | 0x8921 | 0x8927 | 0x8933 | 0x8942
        ) {
            return Err(25);
        }
        let mut ifreq = [0; 40];
        self.copyin(ptr, &mut ifreq)?;
        if ifreq.split(|b| *b == 0).next() != Some(b"eth0".as_slice()) {
            return Err(19);
        }
        let ip = self.net.ip();
        let mask = self.net.mask();
        let up = self.net.up();
        let data = &mut ifreq[16..];
        match req {
            0x8913 => {
                let flags = 0x1002u16 | if up { 0x41 } else { 0 };
                data[..2].copy_from_slice(&flags.to_le_bytes())
            }
            0x8914 => {
                let flags = u16::from_le_bytes([data[0], data[1]]);
                if flags & !(0x1002 | 0x41) != 0 {
                    return Err(NOT_SUPPORTED);
                }
                self.net.configure(ip, mask, flags & 1 != 0)?;
                return Ok(0);
            }
            0x8916 | 0x891c => {
                let addr = decode(data)?.ip;
                if req == 0x8916 {
                    self.net.configure(addr, mask, up)?
                } else {
                    self.net.configure(ip, addr, up)?
                }
                return Ok(0);
            }
            0x8915 | 0x8919 | 0x891b => {
                if ip == [0; 4] {
                    return Err(99);
                }
                let addr = match req {
                    0x8915 => ip,
                    0x891b => mask,
                    _ => (u32::from_be_bytes(ip) | !u32::from_be_bytes(mask)).to_be_bytes(),
                };
                data[..16].copy_from_slice(&encode(Address { ip: addr, port: 0 }));
            }
            0x8921 => data[..4].copy_from_slice(&1500i32.to_le_bytes()),
            0x8927 => {
                data[..16].fill(0);
                data[..2].copy_from_slice(&1u16.to_le_bytes());
                data[2..8].copy_from_slice(&self.net.mac()?)
            }
            0x8933 => data[..4].copy_from_slice(&1i32.to_le_bytes()),
            // SIOCGIFTXQLEN. The stack has no software queuing discipline.
            0x8942 => data[..4].copy_from_slice(&0i32.to_le_bytes()),
            _ => unreachable!(),
        }
        self.copyout(ptr, &ifreq)?;
        Ok(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ifconf_sizes_only_configured_ipv4_addresses_and_writes_whole_records() {
        let addr = [192, 0, 2, 7];
        assert!(interface_record([0; 4], 1000, false).is_none());
        assert!(interface_record([0; 4], 0, true).is_none());
        for room in [-1, 0, 39] {
            assert!(interface_record(addr, room, false).is_none());
        }
        let record = interface_record(addr, 0, true).unwrap();
        assert_eq!(interface_record(addr, 40, false), Some(record));
        assert_eq!(&record[..5], b"eth0\0");
        assert_eq!(&record[16..24], &[2, 0, 0, 0, 192, 0, 2, 7]);
        assert!(record[24..].iter().all(|&v| v == 0));
    }

    #[test]
    fn native_ipv4_sockaddr_preserves_family_byte_order_and_network_fields() {
        let address = Address {
            ip: [192, 0, 2, 15],
            port: 0x1234,
        };
        let encoded = [2, 0, 0x12, 0x34, 192, 0, 2, 15, 0, 0, 0, 0, 0, 0, 0, 0];
        assert_eq!(encode(address), encoded);
        assert_eq!(decode(&encoded), Ok(address));

        let mut padded = [0xff; 24];
        padded[..8].copy_from_slice(&encoded[..8]);
        assert_eq!(decode(&padded), Ok(address));
    }

    #[test]
    fn malformed_sockaddrs_do_not_decode_as_ipv4() {
        let ipv4 = encode(Address::default());
        for size in 0..ipv4.len() {
            assert_eq!(decode(&ipv4[..size]), Err(97));
        }
        let mut wrong_family = ipv4;
        wrong_family[..2].copy_from_slice(&[0, 2]);
        assert_eq!(decode(&wrong_family), Err(97));
    }
}
