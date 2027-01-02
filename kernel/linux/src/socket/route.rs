//! NETLINK_ROUTE datagrams are consumed only after all user copies succeed.
//! Only kernel-bound, unicast dump requests are supported.
use super::{DONTWAIT, INVALID, Kernel, NOSIGNAL, NOT_SUPPORTED, PEEK, Result, SOCK_FLAGS, number};
use crate::net::route::{FAMILY, REPLY, REQUEST};

const NAME: usize = 12;
const TRUNC: u32 = 32;

fn name(port: u32) -> [u8; NAME] {
    let mut bytes = [0; NAME];
    bytes[0..2].copy_from_slice(&FAMILY.to_le_bytes());
    bytes[4..8].copy_from_slice(&port.to_le_bytes());
    bytes
}

enum Source {
    From {
        addr: usize,
        lenp: usize,
    },
    Message {
        header: usize,
        addr: usize,
        capacity: usize,
    },
}

impl Kernel<'_> {
    pub(super) fn create_route(&mut self, a: [usize; 6]) -> Result<usize> {
        if a[2] as i32 != 0 {
            return Err(97);
        }
        let flags = a[1] as u32;
        if flags & !(SOCK_FLAGS | 15) != 0 {
            return Err(INVALID);
        }
        self.files
            .check_install(self.fds(), self.process().nofile)?;
        let id = self.net.routes.open(flags & 15)?;
        self.install_socket(id, flags)
    }

    fn netlink_port(&self, addr: usize, len: usize, local: bool) -> Result<u32> {
        if !(NAME..=128).contains(&len) {
            return Err(INVALID);
        }
        let mut bytes = [0; NAME];
        self.copyin(addr, &mut bytes)?;
        if bytes[..2] != FAMILY.to_le_bytes() {
            return Err(97);
        }
        let port = number(&bytes, 4);
        if number(&bytes, 8) != 0 || (!local && port != 0) {
            return Err(NOT_SUPPORTED);
        }
        Ok(port)
    }

    fn send_route(
        &mut self,
        slot: usize,
        flags: u32,
        iov: &[(usize, usize)],
        dest: usize,
        len: usize,
    ) -> Result<usize> {
        if flags & !(DONTWAIT | NOSIGNAL) != 0 {
            return Err(NOT_SUPPORTED);
        }
        if dest != 0 {
            self.netlink_port(dest, len, false)?;
        }
        let mut data = [0; REQUEST];
        let mut offset = 0;
        for &(ptr, n) in iov {
            if n > data.len() - offset {
                return Err(90);
            }
            self.copyin(ptr, &mut data[offset..offset + n])?;
            offset += n;
        }
        self.net
            .route_request(slot, self.process().pid, &data[..offset])
    }

    fn recv_route(
        &mut self,
        slot: usize,
        flags: u32,
        iov: &[(usize, usize)],
        source: Source,
    ) -> Result<usize> {
        if flags & !(DONTWAIT | PEEK | TRUNC | NOSIGNAL) != 0 {
            return Err(NOT_SUPPORTED);
        }
        let mut bytes = [0; REPLY];
        let size = self.net.routes.read(slot, &mut bytes, true)?;
        let mut offset = 0;
        for &(ptr, len) in iov {
            let n = len.min(size - offset);
            if n != 0 {
                self.copyout(ptr, &bytes[offset..offset + n])?;
            }
            offset += n;
            if offset == size {
                break;
            }
        }
        match source {
            Source::From { addr, lenp } if addr != 0 => {
                let n = self.output_length(addr, lenp, NAME)?;
                self.copyout(addr, &name(0)[..n])?;
                self.copyout(lenp, &(NAME as u32).to_le_bytes())?;
            }
            Source::From { .. } => {}
            Source::Message {
                header,
                addr,
                capacity,
            } => {
                let addrlen = if addr == 0 {
                    0
                } else {
                    self.copyout(addr, &name(0)[..capacity.min(NAME)])?;
                    NAME as u32
                };
                self.copyout(header + 8, &addrlen.to_le_bytes())?;
                self.copyout(header + 40, &0usize.to_le_bytes())?;
                let out_flags = if size > offset { TRUNC } else { 0 };
                self.copyout(header + 48, &out_flags.to_le_bytes())?;
            }
        }
        if flags & PEEK == 0 {
            self.net.routes.read(slot, &mut [], false)?;
        }
        Ok(if flags & TRUNC != 0 { size } else { offset })
    }

    pub(super) fn route_call(&mut self, num: usize, slot: usize, a: [usize; 6]) -> Result<usize> {
        match num {
            200 | 203 => {
                let port = self.netlink_port(a[1], a[2] as u32 as usize, num == 200)?;
                self.net.routes.bind(slot, port, self.process().pid)?;
                Ok(0)
            }
            204 | 205 => {
                let port = if num == 204 {
                    self.net.routes.id(slot)
                } else {
                    0
                };
                let n = self.output_length(a[1], a[2], NAME)?;
                self.copyout(a[1], &name(port)[..n])?;
                self.copyout(a[2], &(NAME as u32).to_le_bytes())?;
                Ok(0)
            }
            206 => self.send_route(
                slot,
                a[3] as u32,
                &[(a[1], a[2])],
                a[4],
                a[5] as u32 as usize,
            ),
            207 => self.recv_route(
                slot,
                a[3] as u32,
                &[(a[1], a[2])],
                Source::From {
                    addr: a[4],
                    lenp: a[5],
                },
            ),
            211 | 212 => {
                let msg = self.socket_message(a[1])?;
                let iov = &msg.iov[..msg.count];
                if num == 211 {
                    if msg.control_len != 0 {
                        return Err(NOT_SUPPORTED);
                    }
                    self.send_route(slot, a[2] as u32, iov, msg.name, msg.name_len)
                } else {
                    self.recv_route(
                        slot,
                        a[2] as u32,
                        iov,
                        Source::Message {
                            header: a[1],
                            addr: msg.name,
                            capacity: msg.name_len,
                        },
                    )
                }
            }
            209 if a[1] as i32 == 1 => {
                let value = match a[2] as i32 {
                    3 => self.net.routes.kind(slot),
                    4 | 38 => 0,
                    39 => u32::from(FAMILY),
                    _ => return Err(92),
                };
                let n = self.output_length(a[3], a[4], 4)?;
                self.copyout(a[3], &value.to_le_bytes()[..n])?;
                self.copyout(a[4], &(n as u32).to_le_bytes())?;
                Ok(0)
            }
            _ => Err(NOT_SUPPORTED),
        }
    }
}
