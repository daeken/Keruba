//! Connected and addressed UDP messages for the developer profile.
use super::{AGAIN, DONTWAIT, NOSIGNAL, NOT_SUPPORTED, PEEK, encode, write_control};
use crate::Kernel;
use crate::net::udp_error::Report;
use keruba_linux::vfs::Result;

// A single IPv4 datagram must fit the 1500-byte MTU, including both headers.
const PAYLOAD: usize = 1472;
pub(super) const ERRQUEUE: u32 = 0x2000;
const TRUNC: u32 = 0x20;
const CMSG_CLOEXEC: u32 = 0x4000_0000;
const ERROR_SPACE: usize = 48;
const MMSG_SIZE: usize = 64;
const LENGTH_OFFSET: usize = 56;
const LIMIT: usize = 1024;

fn message_address(base: usize, index: usize) -> Result<(usize, usize)> {
    let offset = index.checked_mul(MMSG_SIZE).ok_or(14)?;
    let address = base.checked_add(offset).ok_or(14)?;
    let result = address.checked_add(LENGTH_OFFSET).ok_or(14)?;
    Ok((address, result))
}

// Only a failure on the first message may ask the dispatcher to block.
// Once a datagram has been accepted, return a count, never replay the batch.
fn send_batch(count: usize, mut send: impl FnMut(usize) -> Result<()>) -> Result<usize> {
    let count = count.min(LIMIT);
    for index in 0..count {
        if let Err(error) = send(index) {
            return if index == 0 { Err(error) } else { Ok(index) };
        }
    }
    Ok(count)
}

// sock_extended_err followed by the IPv4 address of the reporting host.
fn error_control(report: &Report, control: &mut [u8], flags: &mut u32) -> usize {
    let mut data = [0; 32];
    data[..4].copy_from_slice(&report.errno.to_le_bytes());
    data[4] = 2; // SO_EE_ORIGIN_ICMP
    data[5] = report.kind;
    data[6] = report.code;
    data[8..12].copy_from_slice(&report.info.to_le_bytes());
    data[16..].copy_from_slice(&encode(report.offender));
    write_control(control, 0, 11, &data, flags)
}

impl Kernel<'_> {
    pub(super) fn udp_recvmsg(&mut self, id: usize, address: usize, flags: u32) -> Result<usize> {
        if flags & !(DONTWAIT | NOSIGNAL | ERRQUEUE | TRUNC | PEEK | CMSG_CLOEXEC) != 0 {
            return Err(NOT_SUPPORTED);
        }
        let message = self.socket_message(address)?;
        let capacity = message.length.min(PAYLOAD);
        let name_len = if message.name == 0 { 0 } else { 16 };
        let mut control = [0; ERROR_SPACE];
        let mut control_len = 0;
        let mut result_flags = flags & (ERRQUEUE | CMSG_CLOEXEC);
        let mut bytes = [0; PAYLOAD];
        let report = if flags & ERRQUEUE != 0 {
            let report = self.net.datagram_error(id).ok_or(AGAIN)?;
            let limit = message.control_len.min(ERROR_SPACE);
            control_len = error_control(&report, &mut control[..limit], &mut result_flags);
            Some(report)
        } else {
            None
        };

        // Validate every writable span before removing data or a report.
        self.check_write(address + 8, 4)?;
        self.check_write(address + 40, 12)?;
        let name_capacity = message.name_len.min(name_len);
        self.check_write(message.name, name_capacity)?;
        self.check_write(message.control, control_len)?;
        let mut left = capacity;
        for &(ptr, len) in &message.iov[..message.count] {
            let n = len.min(left);
            self.check_write(ptr, n)?;
            left -= n;
            if left == 0 {
                break;
            }
        }
        let (size, source) = if let Some(report) = &report {
            bytes[..report.size].copy_from_slice(&report.payload[..report.size]);
            (report.size, report.destination)
        } else {
            let size = self.net.queued(id)?;
            let (_, peer) = self.net.receive(id, &mut bytes, flags & PEEK != 0)?;
            (size, peer)
        };
        let copied = size.min(capacity);
        if copied < size {
            result_flags |= TRUNC;
        }
        let mut offset = 0;
        for &(ptr, len) in &message.iov[..message.count] {
            let end = offset + len.min(copied - offset);
            self.copyout(ptr, &bytes[offset..end])?;
            offset = end;
            if offset == copied {
                break;
            }
        }
        self.copyout(message.name, &encode(source)[..name_capacity])?;
        self.copyout(address + 8, &(name_len as u32).to_le_bytes())?;
        self.copyout(message.control, &control[..control_len])?;
        self.copyout(address + 40, &control_len.to_le_bytes())?;
        self.copyout(address + 48, &result_flags.to_le_bytes())?;
        if report.is_some() {
            self.net.pop_datagram_error(id);
        }
        Ok(if flags & TRUNC != 0 { size } else { copied })
    }

    pub(super) fn udp_sendmsg(&mut self, id: usize, address: usize, flags: u32) -> Result<usize> {
        if flags & !(DONTWAIT | NOSIGNAL) != 0 {
            return Err(NOT_SUPPORTED);
        }
        let message = self.socket_message(address)?;
        if message.control_len != 0 {
            return Err(NOT_SUPPORTED);
        }
        if message.length > PAYLOAD {
            return Err(90);
        }
        let dest = if message.name == 0 {
            None
        } else {
            Some(self.socket_address(message.name, message.name_len)?)
        };
        let mut data = [0; PAYLOAD];
        let mut start = 0;
        for &(ptr, size) in &message.iov[..message.count] {
            let end = start + size;
            self.copyin(ptr, &mut data[start..end])?;
            start = end;
        }
        self.net.send(id, &data[..start], dest)
    }

    pub(super) fn udp_sendmmsg(&mut self, id: usize, a: [usize; 6]) -> Result<usize> {
        send_batch(a[2] as u32 as usize, |index| {
            let (address, result) = message_address(a[1], index)?;
            self.check_write(result, 4)?;
            let length = self.udp_sendmsg(id, address, a[3] as u32)?;
            self.copyout(result, &(length as u32).to_le_bytes())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn datagram_error_control_records_fit_the_linux_lp64_header() {
        use crate::net::Address;
        let offender = Address {
            ip: [192, 0, 2, 2],
            port: 0,
        };
        let report = Report {
            errno: 111,
            kind: 3,
            code: 3,
            info: 0,
            offender,
            destination: Address {
                port: 53,
                ..offender
            },
            size: 0,
            payload: [0; PAYLOAD],
        };
        let mut out = [0; ERROR_SPACE];
        let mut flags = ERRQUEUE;
        assert_eq!(error_control(&report, &mut out, &mut flags), 48);
        assert_eq!(flags, ERRQUEUE);
        assert_eq!(&out[..8], &48usize.to_le_bytes());
        assert_eq!(&out[8..16], &[0, 0, 0, 0, 11, 0, 0, 0]);
        assert_eq!(&out[16..24], &[111, 0, 0, 0, 2, 3, 3, 0]);
        assert_eq!(&out[24..32], &[0; 8]);
        assert_eq!(&out[32..], &encode(offender));
        for capacity in 0..48 {
            let mut small = [0; ERROR_SPACE];
            let mut flags = ERRQUEUE;
            let n = error_control(&report, &mut small[..capacity], &mut flags);
            assert_eq!(flags, ERRQUEUE | super::super::CTRUNC);
            assert_eq!(n, if capacity < 16 { 0 } else { capacity });
            if n != 0 {
                assert_eq!(&small[..8], &n.to_le_bytes());
                assert_eq!(&small[8..n], &out[8..n]);
            }
        }
    }

    #[test]
    fn mmsg_array_uses_the_lp64_stride_and_returns_a_partial_count_once() {
        assert_eq!(message_address(0x1000, 1), Ok((0x1040, 0x1078)));
        assert_eq!(message_address(usize::MAX - 55, 0), Err(14));
        assert_eq!(message_address(usize::MAX - 63, 1), Err(14));
        assert_eq!(message_address(0, usize::MAX), Err(14));
        assert_eq!(send_batch(0, |_| unreachable!()), Ok(0));
        assert_eq!(send_batch(2, |_| Err(11)), Err(11));
        for err in [11, 14, 90] {
            let mut calls = 0;
            let result = send_batch(5, |i| {
                calls += 1;
                if i == 2 { Err(err) } else { Ok(()) }
            });
            assert_eq!(result, Ok(2));
            assert_eq!(calls, 3);
        }
        assert_eq!(send_batch(2048, |_| Ok(())), Ok(1024));
    }
}
