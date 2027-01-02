//! The Linux raw ICMP entry point is deliberately limited to unicast echo.
//! Only echo requests enter smoltcp. The kernel chooses the IP header.
use super::{DONTWAIT, INVALID, Kernel, NOSIGNAL, NOT_SUPPORTED, PEEK, Result, net};
const TRUNC: u32 = 32;

impl Kernel<'_> {
    pub(super) fn echo_call(&mut self, num: usize, slot: usize, a: [usize; 6]) -> Result<usize> {
        match num {
            200 | 203 => {
                let addr = self.socket_address(a[1], a[2])?;
                if num == 200 {
                    self.net.bind_echo(slot, addr)?;
                } else {
                    self.net.connect_echo(slot, addr)?;
                }
                Ok(0)
            }
            204 | 205 => {
                let addr = self.net.echo_name(slot, num == 205)?;
                let n = self.output_length(a[1], a[2], 16)?;
                self.output_address(a[1], a[2], n, addr)?;
                Ok(0)
            }
            206 => {
                if a[3] as u32 & !(DONTWAIT | NOSIGNAL) != 0 {
                    return Err(NOT_SUPPORTED);
                }
                let dest = if a[4] == 0 {
                    None
                } else {
                    Some(self.socket_address(a[4], a[5])?)
                };
                let mut data = [0; net::echo::MAX];
                let packet = data.get_mut(..a[2]).ok_or(90)?;
                self.copyin(a[1], packet)?;
                self.net.send_echo(slot, packet, dest)
            }
            207 => {
                let flags = a[3] as u32;
                if flags & !(DONTWAIT | NOSIGNAL | PEEK | TRUNC) != 0 {
                    return Err(NOT_SUPPORTED);
                }
                let mut packet = [0; net::echo::MAX + 20];
                let (size, peer) = self.net.recv_echo(slot, &mut packet, true)?;
                let n = size.min(a[2]);
                self.copyout(a[1], &packet[..n])?;
                if a[4] != 0 {
                    let cap = self.output_length(a[4], a[5], 16)?;
                    self.output_address(a[4], a[5], cap, peer)?;
                }
                if flags & PEEK == 0 {
                    self.net.recv_echo(slot, &mut [], false)?;
                }
                Ok(if flags & TRUNC == 0 { n } else { size })
            }
            208 => {
                if (a[4] as i32) < 4 {
                    return Err(INVALID);
                }
                let value = self.signed32(a[3])?;
                match (a[1] as i32, a[2] as i32) {
                    (0, 2) => self.net.set_echo_ttl(slot, value)?,
                    _ => return Err(92),
                }
                Ok(0)
            }
            209 => {
                let value: i32 = match (a[1] as i32, a[2] as i32) {
                    (0, 2) => self.net.echo_ttl(slot).into(),
                    (1, 3) => 3,
                    (1, 4) => 0,
                    (1, 38) => 1,
                    (1, 39) => 2,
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
