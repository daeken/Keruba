//! AF_UNIX ABI. Validate output buffers before consuming a queued packet or
//! installing an accepted socket. Retry from user scalars when an operation waits.
use super::{
    CMSG_HEADER, CTRUNC, DONTWAIT, INVALID, Kernel, MORE, Message, NOSIGNAL, NOT_SUPPORTED, PEEK,
    SOCK_FLAGS, number, word,
};
use crate::{
    net::UNIX_BASE,
    unix::{
        ADDRESS_MAX, Address, BUFFER, BoundName, Credentials, Kind, MAX_RIGHTS, ReceiveTimeout,
        Right, Rights, SendOptions,
    },
};
use keruba_linux::{
    fd::{PassedFd, Target},
    signal::SignalInfo,
    vfs::Result,
};

const AF_UNIX: i32 = 1;
const TRUNC: u32 = 0x20;
const CMSG_CLOEXEC: u32 = 0x40000000;
const CMSG_LEN: usize = CMSG_HEADER + 12;
const CMSG_SPACE: usize = 32;
// Receive timestamps, credentials and descriptor rights may arrive together.
const CONTROL_OUT: usize = 2 * CMSG_SPACE + CMSG_HEADER + MAX_RIGHTS * 4;
const CONTROL_IN: usize = MAX_RIGHTS * (CMSG_HEADER + 8) + CMSG_SPACE;

fn put_control(out: &mut [u8], kind: i32, payload: &[u8], flags: &mut u32) -> usize {
    super::write_control(out, 1, kind, payload, flags)
}

fn timestamp_bytes(kind: i32, time: keruba_linux::vfs::Timespec) -> [u8; 16] {
    let subsecond = if matches!(kind, 29 | 63) {
        time.nsec / 1000
    } else {
        time.nsec
    };
    let mut bytes = [0; 16];
    bytes[..8].copy_from_slice(&time.sec.to_le_bytes());
    bytes[8..].copy_from_slice(&i64::from(subsecond).to_le_bytes());
    bytes
}

fn credentials_bytes(cred: Credentials) -> [u8; 12] {
    let mut bytes = [0; 12];
    bytes[..4].copy_from_slice(&cred.pid.to_le_bytes());
    bytes[4..8].copy_from_slice(&cred.uid.to_le_bytes());
    bytes[8..].copy_from_slice(&cred.gid.to_le_bytes());
    bytes
}

struct SendControls {
    credentials: Credentials,
    fds: [i32; MAX_RIGHTS],
    count: usize,
}

impl Kernel<'_> {
    fn unix_credentials(&self) -> Credentials {
        Credentials::root(self.process().pid)
    }

    fn unix_kind(a: [usize; 6]) -> Result<(Kind, u32)> {
        let flags = a[1] as u32;
        if flags & !(SOCK_FLAGS | 15) != 0 {
            return Err(INVALID);
        }
        if !matches!(a[2] as i32, 0 | AF_UNIX) {
            return Err(93);
        }
        Ok((Kind::decode(flags & 15)?, flags))
    }

    pub(super) fn create_unix(&mut self, a: [usize; 6]) -> Result<usize> {
        let (kind, flags) = Self::unix_kind(a)?;
        self.files
            .check_install(self.fds(), self.process().nofile)?;
        let slot = self.net.unix.open(kind)?;
        self.install_socket(UNIX_BASE + slot, flags)
    }

    pub(super) fn unix_pair(&mut self, a: [usize; 6]) -> Result<usize> {
        if a[0] as i32 != AF_UNIX {
            return Err(97);
        }
        let (kind, flags) = Self::unix_kind(a)?;
        self.check_write(a[3], 8)?;
        self.files
            .check_install(self.fds(), self.process().nofile)?;
        let (left, right) = self.net.unix.pair(kind, self.unix_credentials())?;
        let first = match self.install_socket(UNIX_BASE + left, flags) {
            Ok(fd) => fd,
            Err(error) => {
                self.net.unix.close(right);
                return Err(error);
            }
        };
        let second = match self.install_socket(UNIX_BASE + right, flags) {
            Ok(fd) => fd,
            Err(error) => {
                self.files.close(
                    &mut self.tables[self.tasks[self.current].fd_table],
                    first as i32,
                    &mut self.fs,
                    |id| self.net.close(id),
                )?;
                return Err(error);
            }
        };
        let mut descriptors = [0; 8];
        descriptors[..4].copy_from_slice(&(first as i32).to_le_bytes());
        descriptors[4..].copy_from_slice(&(second as i32).to_le_bytes());
        self.copyout(a[3], &descriptors)?;
        Ok(0)
    }

    fn read_unix_address(
        &self,
        ptr: usize,
        len: usize,
        disconnect: bool,
    ) -> Result<Option<Address>> {
        if !(2..=ADDRESS_MAX).contains(&len) {
            return Err(INVALID);
        }
        let mut raw = [0; ADDRESS_MAX];
        self.copyin(ptr, &mut raw[..len])?;
        if disconnect && raw[..2] == [0, 0] {
            return Ok(None);
        }
        Address::decode(&raw[..len]).map(Some)
    }

    fn unix_destination(
        &self,
        ptr: usize,
        len: usize,
        disconnect: bool,
    ) -> Result<Option<BoundName>> {
        let Some(addr) = self.read_unix_address(ptr, len, disconnect)? else {
            return Ok(None);
        };
        if addr.unnamed() {
            return Err(INVALID);
        }
        if let Some(path) = addr.path() {
            let node = self.fs.lookup(self.process().cwd, path, true)?;
            #[cfg(feature = "disk")]
            if self.fs.stat(node)?.mode & keruba_linux::vfs::S_IFMT
                == keruba_linux::vfs::tmpfs::S_IFSOCK
            {
                self.fs.access(node, 2)?;
                return Ok(Some(BoundName::Path(node)));
            }
            #[cfg(not(feature = "disk"))]
            let _ = node;
            return Err(111);
        }
        Ok(Some(BoundName::Abstract(addr)))
    }

    fn unix_bind(&mut self, slot: usize, ptr: usize, len: usize) -> Result<()> {
        let addr = self.read_unix_address(ptr, len, false)?.ok_or(INVALID)?;
        self.net.unix.check_bind(slot)?;
        if addr.unnamed() {
            return self.net.unix.autobind(slot);
        }
        let name = if let Some(path) = addr.path() {
            #[cfg(not(feature = "disk"))]
            {
                let _ = path;
                return Err(NOT_SUPPORTED);
            }
            #[cfg(feature = "disk")]
            {
                let node = self
                    .fs
                    .bind_tmpfs_socket(self.process().cwd, path, self.process().umask)
                    .map_err(|e| if e == 17 { 98 } else { e })?;
                BoundName::Path(node)
            }
        } else {
            BoundName::Abstract(addr)
        };
        self.net.unix.bind(slot, addr, name)
    }

    fn write_unix_address(
        &mut self,
        ptr: usize,
        capacity: usize,
        addr: Address,
        unnamed: bool,
    ) -> Result<usize> {
        if unnamed && addr.unnamed() {
            return Ok(0);
        }
        let mut raw = [0; ADDRESS_MAX];
        let size = addr.encoded(&mut raw);
        self.copyout(ptr, &raw[..capacity.min(size)])?;
        Ok(size)
    }

    fn unix_accept(&mut self, slot: usize, addr: usize, lenp: usize, flags: u32) -> Result<usize> {
        if flags & !SOCK_FLAGS != 0 {
            return Err(INVALID);
        }
        self.files
            .check_install(self.fds(), self.process().nofile)?;
        let size = if addr == 0 {
            0
        } else {
            self.output_length(addr, lenp, ADDRESS_MAX)?
        };
        let (child, peer) = self.net.unix.accept(slot)?;
        let fd = self.install_socket(UNIX_BASE + child, flags)?;
        if addr != 0 {
            let len = self.write_unix_address(addr, size, peer, false)?;
            self.copyout(lenp, &(len as u32).to_le_bytes())?;
        }
        Ok(fd)
    }

    fn unix_send_result(&mut self, result: Result<usize>, flags: u32) -> Result<usize> {
        if result == Err(32) && flags & NOSIGNAL == 0 {
            let _ = self.queue_local(self.current, SignalInfo::new(13, 128));
        }
        result
    }

    fn unix_send(&mut self, slot: usize, a: [usize; 6], nonblock: bool) -> Result<usize> {
        let flags = a[3] as u32;
        if flags & !(DONTWAIT | NOSIGNAL | MORE) != 0 {
            return Err(NOT_SUPPORTED);
        }
        if (a[2] as isize) < 0 {
            return Err(INVALID);
        }
        if self.net.unix.kind(slot).packet() && a[2] > BUFFER {
            return Err(90);
        }
        let name = if a[4] == 0 {
            None
        } else {
            self.unix_destination(a[4], a[5], false)?
        };
        let mut bytes = [0; BUFFER];
        let data = &mut bytes[..a[2].min(BUFFER)];
        self.copyin(a[1], data)?;
        self.net.unix.maybe_autobind(slot)?;
        let result = self.net.unix.send_with_rights(
            slot,
            data,
            name,
            SendOptions {
                credentials: self.unix_credentials(),
                rights: Rights::EMPTY,
                arrival: self.now(),
                nonblock,
            },
        );
        self.unix_send_result(result, flags)
    }

    /// Called after an empty blocking read or accept. Data, EOF and hard errors
    /// are checked first on every retry, including at the deadline.
    pub(crate) fn wait_socket_receive(&mut self, id: usize) -> Result<usize> {
        let Some(slot) = crate::net::unix_slot(id) else {
            return Err(crate::RETRY);
        };
        if self.net.unix.kind(slot) != Kind::Stream {
            return Err(crate::RETRY);
        }
        let now = crate::memory::nanos();
        if !self.task().pending.unix_receiving {
            let deadline = self.net.unix.receive_timeout(slot).deadline(now);
            let pending = &mut self.task_mut().pending;
            pending.unix_receiving = true;
            pending.deadline = deadline;
        }
        if self.task().pending.deadline.is_some_and(|end| now >= end) {
            Err(super::AGAIN)
        } else {
            Err(crate::RETRY)
        }
    }

    fn unix_recv(&mut self, slot: usize, a: [usize; 6]) -> Result<usize> {
        let flags = a[3] as u32;
        if flags & !(DONTWAIT | NOSIGNAL | PEEK | TRUNC) != 0 {
            return Err(NOT_SUPPORTED);
        }
        if (a[2] as isize) < 0 {
            return Err(INVALID);
        }
        let mut bytes = [0; BUFFER];
        let data = &mut bytes[..a[2].min(BUFFER)];
        self.check_write(a[1], data.len())?;
        let with_source = a[4] != 0 && self.net.unix.kind(slot) == Kind::Datagram;
        let capacity = if with_source {
            self.output_length(a[4], a[5], ADDRESS_MAX)?
        } else {
            0
        };
        let received = self
            .net
            .unix
            .receive(slot, data, flags & PEEK != 0, false)?;
        self.copyout(a[1], &data[..received.copied])?;
        if with_source {
            let size = self.write_unix_address(a[4], capacity, received.from, true)?;
            self.copyout(a[5], &(size as u32).to_le_bytes())?;
        }
        Ok(if flags & TRUNC != 0 {
            received.size
        } else {
            received.copied
        })
    }

    fn unix_send_controls(&self, message: &Message) -> Result<SendControls> {
        let actual = self.unix_credentials();
        let mut controls = SendControls {
            credentials: actual,
            fds: [0; MAX_RIGHTS],
            count: 0,
        };
        if message.control_len == 0 {
            return Ok(controls);
        }
        if !(CMSG_HEADER..=CONTROL_IN).contains(&message.control_len) {
            return Err(NOT_SUPPORTED);
        }
        let mut raw = [0; CONTROL_IN];
        self.copyin(message.control, &mut raw[..message.control_len])?;
        let mut control = &raw[..message.control_len];
        while control.len() >= CMSG_HEADER {
            let len = word(control, 0);
            if len < CMSG_HEADER || len > control.len() {
                return Err(INVALID);
            }
            let bytes = &control[CMSG_HEADER..len];
            match (number(control, 8), number(control, 12)) {
                (1, 1) => {
                    if bytes.len() % 4 != 0 {
                        return Err(INVALID);
                    }
                    if controls.count + bytes.len() / 4 > MAX_RIGHTS {
                        return Err(90);
                    }
                    for fd in bytes.as_chunks::<4>().0 {
                        controls.fds[controls.count] = i32::from_le_bytes(*fd);
                        controls.count += 1;
                    }
                }
                (1, 2) => {
                    if len != CMSG_LEN {
                        return Err(INVALID);
                    }
                    if bytes != credentials_bytes(actual) {
                        return Err(1);
                    }
                }
                _ => return Err(NOT_SUPPORTED),
            }
            let next = len.next_multiple_of(8).min(control.len());
            control = &control[next..];
        }
        Ok(controls)
    }

    fn release_unix_right(&mut self, fd: PassedFd) {
        self.files
            .release_passed(fd, &mut self.fs, |id| self.net.close(id))
            .expect("retained UNIX file description");
    }

    pub(crate) fn reap_unix_rights(&mut self) {
        while let Some(fd) = self.net.unix.released_fd() {
            self.release_unix_right(fd);
        }
    }

    fn hold_unix_rights(&mut self, fds: &[i32]) -> Result<Rights> {
        let mut rights = Rights::EMPTY;
        for (index, &fd) in fds.iter().enumerate() {
            let (held, target) = match self
                .files
                .hold_passed(&self.tables[self.tasks[self.current].fd_table], fd)
            {
                Ok(value) => value,
                Err(error) => {
                    for right in rights.iter() {
                        self.release_unix_right(right.fd);
                    }
                    return Err(error);
                }
            };
            let socket = if let Target::Socket(id) = target {
                crate::net::unix_slot(id)
            } else {
                None
            };
            rights.0[index] = Some(Right { fd: held, socket });
        }
        Ok(rights)
    }

    fn unix_sendmsg(
        &mut self,
        slot: usize,
        address: usize,
        flags: u32,
        nonblock: bool,
    ) -> Result<usize> {
        if flags & !(DONTWAIT | NOSIGNAL | MORE) != 0 {
            return Err(NOT_SUPPORTED);
        }
        let message = self.socket_message(address)?;
        if self.net.unix.kind(slot).packet() && message.length > BUFFER {
            return Err(90);
        }
        let dest = if message.name == 0 || message.name_len == 0 {
            None
        } else {
            self.unix_destination(message.name, message.name_len, false)?
        };
        let controls = self.unix_send_controls(&message)?;
        let mut stage = [0; BUFFER];
        let mut copied = 0;
        for &(address, length) in &message.iov[..message.count] {
            let size = length.min(BUFFER - copied);
            self.copyin(address, &mut stage[copied..copied + size])?;
            copied += size;
            if copied == BUFFER {
                break;
            }
        }
        self.net.unix.maybe_autobind(slot)?;
        let rights = self.hold_unix_rights(&controls.fds[..controls.count])?;
        let result = self.net.unix.send_with_rights(
            slot,
            &stage[..copied],
            dest,
            SendOptions {
                credentials: controls.credentials,
                rights,
                arrival: self.now(),
                nonblock,
            },
        );
        if result.is_err() {
            for right in rights.iter() {
                self.release_unix_right(right.fd);
            }
        }
        self.unix_send_result(result, flags)
    }

    fn write_unix_rights(
        &mut self,
        control: &mut [u8],
        rights: Rights,
        cloexec: bool,
    ) -> (usize, bool) {
        let space = control.len().saturating_sub(CMSG_HEADER) / 4;
        let total = rights.iter().count();
        let mut installed = 0;
        let limit = self.process().nofile;
        for right in rights.iter().take(space) {
            let Ok(fd) = self.files.install_passed(
                &mut self.tables[self.tasks[self.current].fd_table],
                limit,
                right.fd,
                cloexec,
            ) else {
                break;
            };
            let start = CMSG_HEADER + installed * 4;
            control[start..start + 4].copy_from_slice(&fd.to_le_bytes());
            installed += 1;
        }
        if installed == 0 {
            return (0, total != 0);
        }
        let len = CMSG_HEADER + installed * 4;
        control[..8].copy_from_slice(&len.to_le_bytes());
        control[8..12].copy_from_slice(&1u32.to_le_bytes());
        control[12..16].copy_from_slice(&1u32.to_le_bytes());
        (
            len.next_multiple_of(8).min(control.len()),
            installed != total,
        )
    }

    fn unix_recvmsg(&mut self, slot: usize, address: usize, flags: u32) -> Result<usize> {
        if flags & !(DONTWAIT | PEEK | TRUNC | NOSIGNAL | CMSG_CLOEXEC) != 0 {
            return Err(NOT_SUPPORTED);
        }
        let message = self.socket_message(address)?;
        self.check_write(address + 8, 4)?;
        self.check_write(address + 40, 12)?;
        let capacity = message.name_len.min(ADDRESS_MAX);
        let with_source = message.name != 0 && self.net.unix.kind(slot) == Kind::Datagram;
        if with_source {
            self.check_write(message.name, capacity)?;
        }
        let control_capacity = if message.control == 0 {
            0
        } else {
            message.control_len.min(CONTROL_OUT)
        };
        if control_capacity != 0 {
            self.check_write(message.control, control_capacity)?;
        }
        let mut stage = [0; BUFFER];
        let mut total = 0;
        for &(ptr, length) in &message.iov[..message.count] {
            let size = length.min(BUFFER - total);
            self.check_write(ptr, size)?;
            total += size;
            if total == BUFFER {
                break;
            }
        }
        let received = self
            .net
            .unix
            .receive(slot, &mut stage[..total], flags & PEEK != 0, true)?;
        let mut copied = 0;
        for &(ptr, length) in &message.iov[..message.count] {
            let size = length.min(received.copied - copied);
            self.copyout(ptr, &stage[copied..copied + size])?;
            copied += size;
            if copied == received.copied {
                break;
            }
        }
        let addr_size = if with_source {
            self.write_unix_address(message.name, capacity, received.from, true)?
        } else {
            0
        };
        self.copyout(address + 8, &(addr_size as u32).to_le_bytes())?;
        let mut out_flags = if received.copied < received.size {
            TRUNC
        } else {
            0
        };
        let mut control = [0; CONTROL_OUT];
        let mut control_len = 0;
        if let Some((kind, time)) = received.timestamp {
            control_len = put_control(
                &mut control[..control_capacity],
                kind,
                &timestamp_bytes(kind, time),
                &mut out_flags,
            );
        }
        if let Some(credentials) = received.credentials {
            control_len += put_control(
                &mut control[control_len..control_capacity],
                2,
                &credentials_bytes(credentials),
                &mut out_flags,
            );
        }
        let (rights_len, truncated) = self.write_unix_rights(
            &mut control[control_len..control_capacity],
            received.rights,
            flags & CMSG_CLOEXEC != 0,
        );
        if truncated {
            out_flags |= CTRUNC;
        }
        control_len += rights_len;
        if control_len != 0 {
            self.copyout(message.control, &control[..control_len])?;
        }
        self.copyout(address + 40, &control_len.to_le_bytes())?;
        self.copyout(address + 48, &out_flags.to_le_bytes())?;
        Ok(if flags & TRUNC != 0 {
            received.size
        } else {
            received.copied
        })
    }

    pub(super) fn unix_call(
        &mut self,
        num: usize,
        slot: usize,
        a: [usize; 6],
        nonblock: bool,
    ) -> Result<usize> {
        match num {
            200 => self.unix_bind(slot, a[1], a[2]).map(|_| 0),
            201 => self
                .net
                .unix
                .listen(slot, a[1] as i32, self.unix_credentials())
                .map(|_| 0),
            202 | 242 => {
                self.unix_accept(slot, a[1], a[2], if num == 242 { a[3] as u32 } else { 0 })
            }
            203 => {
                let name = self.unix_destination(a[1], a[2], true)?;
                if name.is_some() {
                    self.net.unix.maybe_autobind(slot)?;
                }
                self.net
                    .unix
                    .connect(slot, name, self.unix_credentials())
                    .map(|_| 0)
            }
            204 | 205 => {
                let addr = self.net.unix.address(slot, num == 205)?;
                let size = self.output_length(a[1], a[2], ADDRESS_MAX)?;
                let len = self.write_unix_address(a[1], size, addr, false)?;
                self.copyout(a[2], &(len as u32).to_le_bytes())?;
                Ok(0)
            }
            206 => self.unix_send(slot, a, nonblock),
            207 => self.unix_recv(slot, a),
            208 | 209 if matches!((a[1] as i32, a[2] as i32), (1, 20 | 66)) => {
                if self.net.unix.kind(slot) != Kind::Stream {
                    return Err(92);
                }
                if num == 208 {
                    if (a[4] as i32) < 16 {
                        return Err(INVALID);
                    }
                    let mut bytes = [0; 16];
                    self.copyin(a[3], &mut bytes)?;
                    self.net
                        .unix
                        .set_receive_timeout(slot, ReceiveTimeout::decode(bytes)?);
                } else {
                    let bytes = self.net.unix.receive_timeout(slot).timeval();
                    let n = self.output_length(a[3], a[4], bytes.len())?;
                    self.copyout(a[3], &bytes[..n])?;
                    self.copyout(a[4], &(n as i32).to_le_bytes())?;
                }
                Ok(0)
            }
            208 => {
                if (a[4] as i32) < 4 {
                    return Err(INVALID);
                }
                let value = self.signed32(a[3])?;
                self.net
                    .unix
                    .set_opt(slot, a[1] as i32, a[2] as i32, value)
                    .map(|_| 0)
            }
            209 => {
                let mut bytes = [0; 12];
                let peer_credentials = (a[1] as i32, a[2] as i32) == (1, 17);
                let n = self.output_length(a[3], a[4], if peer_credentials { 12 } else { 4 })?;
                if peer_credentials {
                    bytes.copy_from_slice(&credentials_bytes(self.net.unix.peer_credentials(slot)));
                } else {
                    let value = self.net.unix.get_opt(slot, a[1] as i32, a[2] as i32)?;
                    bytes[..4].copy_from_slice(&value.to_le_bytes());
                }
                self.copyout(a[3], &bytes[..n])?;
                self.copyout(a[4], &(n as u32).to_le_bytes())?;
                Ok(0)
            }
            210 => self.net.unix.shutdown(slot, a[1] as i32).map(|_| 0),
            211 => self.unix_sendmsg(slot, a[1], a[2] as u32, nonblock),
            212 => self.unix_recvmsg(slot, a[1], a[2] as u32),
            _ => Err(NOT_SUPPORTED),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use keruba_linux::vfs::Timespec;

    #[test]
    fn timestamps_and_credentials_share_aligned_control_space() {
        let t = Timespec {
            sec: 123,
            nsec: 987_654_321,
        };
        for (kind, sub) in [
            (29, 987_654),
            (35, 987_654_321),
            (63, 987_654),
            (64, 987_654_321),
        ] {
            let time = timestamp_bytes(kind, t);
            let mut control = [0u8; 64];
            let mut flags = 0;
            let n = put_control(&mut control, kind, &time, &mut flags);
            assert_eq!(n, 32);
            assert_eq!(
                put_control(
                    &mut control[n..],
                    2,
                    &credentials_bytes(Credentials::root(9)),
                    &mut flags
                ),
                32
            );
            assert_eq!(flags, 0);
            assert_eq!(word(&control, 0), 32);
            assert_eq!(&control[12..16], &kind.to_le_bytes());
            assert_eq!(word(&control, 16), 123);
            assert_eq!(word(&control, 24), sub);
            assert_eq!(word(&control, 32), 28);
            assert_eq!(&control[48..52], &9_i32.to_le_bytes());
            for capacity in 0..32 {
                let mut limited = [0xff; 32];
                let mut flags = 0;
                let used = put_control(&mut limited[..capacity], kind, &time, &mut flags);
                assert_eq!(flags, CTRUNC);
                assert_eq!(used, if capacity < 16 { 0 } else { capacity });
                assert!(limited[used..].iter().all(|&b| b == 0xff));
                if used != 0 {
                    assert_eq!(word(&limited, 0), used);
                }
            }
        }
    }
}
