//! AF_UNIX ABI. Validate output buffers before consuming a queued packet or
//! installing an accepted socket. Retry from user scalars when an operation waits.
use super::{DONTWAIT, INVALID, Kernel, MORE, NOSIGNAL, NOT_SUPPORTED, PEEK, SOCK_FLAGS};
use crate::{
    net::UNIX_BASE,
    unix::{ADDRESS_MAX, Address, BUFFER, BoundName, Credentials, Kind},
};
use keruba_linux::{signal::SignalInfo, vfs::Result};

const AF_UNIX: i32 = 1;
const TRUNC: u32 = 0x20;
const CTRUNC: u32 = 0x8;
const CMSG_CLOEXEC: u32 = 0x40000000;
const MAX_IOV: usize = 64;
const CMSG_HEADER: usize = 16;
const CMSG_LEN: usize = CMSG_HEADER + 12;
const CMSG_SPACE: usize = 32;

type Views = [(usize, usize); MAX_IOV];

fn word(data: &[u8], offset: usize) -> usize {
    usize::from_le_bytes(data[offset..offset + 8].try_into().unwrap())
}

fn number(data: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(data[offset..offset + 4].try_into().unwrap())
}

fn credentials_bytes(cred: Credentials) -> [u8; 12] {
    let mut bytes = [0; 12];
    bytes[..4].copy_from_slice(&cred.pid.to_le_bytes());
    bytes[4..8].copy_from_slice(&cred.uid.to_le_bytes());
    bytes[8..].copy_from_slice(&cred.gid.to_le_bytes());
    bytes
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
    fn unix_credentials(&self) -> Credentials {
        Credentials::root(self.task().pid)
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
        self.files.check_install(&self.task().fds)?;
        let slot = self.net.unix.open(kind)?;
        self.install_socket(UNIX_BASE + slot, flags)
    }

    pub(super) fn unix_pair(&mut self, a: [usize; 6]) -> Result<usize> {
        if a[0] as i32 != AF_UNIX {
            return Err(97);
        }
        let (kind, flags) = Self::unix_kind(a)?;
        self.check_write(a[3], 8)?;
        self.files.check_install(&self.task().fds)?;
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
                    &mut self.tasks[self.current].fds,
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
            let node = self.fs.lookup(self.task().cwd, path, true)?;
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
                    .bind_tmpfs_socket(self.task().cwd, path, self.task().umask)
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
        self.files.check_install(&self.task().fds)?;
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
            let _ = self.task_mut().signals.queue(SignalInfo::new(13, 128));
        }
        result
    }

    fn unix_send(&mut self, slot: usize, a: [usize; 6]) -> Result<usize> {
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
        let result = self
            .net
            .unix
            .send(slot, data, name, self.unix_credentials());
        self.unix_send_result(result, flags)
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

    fn unix_message(&self, address: usize) -> Result<Message> {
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
        for (view, record) in iov[..count].iter_mut().zip(raw.chunks_exact(16)) {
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

    fn unix_send_credentials(&self, message: &Message) -> Result<Credentials> {
        let actual = self.unix_credentials();
        if message.control_len == 0 {
            return Ok(actual);
        }
        if !(CMSG_HEADER..=CMSG_SPACE).contains(&message.control_len) {
            return Err(NOT_SUPPORTED);
        }
        let mut control = [0; CMSG_SPACE];
        self.copyin(message.control, &mut control[..message.control_len])?;
        let len = word(&control, 0);
        if len < CMSG_HEADER || len > message.control_len {
            return Err(INVALID);
        }
        if (number(&control, 8), number(&control, 12)) != (1, 2) {
            return Err(NOT_SUPPORTED);
        }
        if len != CMSG_LEN {
            return Err(INVALID);
        }
        if control[CMSG_HEADER..CMSG_LEN] != credentials_bytes(actual) {
            return Err(1);
        }
        Ok(actual)
    }

    fn unix_sendmsg(&mut self, slot: usize, address: usize, flags: u32) -> Result<usize> {
        if flags & !(DONTWAIT | NOSIGNAL | MORE) != 0 {
            return Err(NOT_SUPPORTED);
        }
        let message = self.unix_message(address)?;
        if self.net.unix.kind(slot).packet() && message.length > BUFFER {
            return Err(90);
        }
        let dest = if message.name == 0 || message.name_len == 0 {
            None
        } else {
            self.unix_destination(message.name, message.name_len, false)?
        };
        let credentials = self.unix_send_credentials(&message)?;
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
        let result = self
            .net
            .unix
            .send(slot, &stage[..copied], dest, credentials);
        self.unix_send_result(result, flags)
    }

    fn unix_recvmsg(&mut self, slot: usize, address: usize, flags: u32) -> Result<usize> {
        if flags & !(DONTWAIT | PEEK | TRUNC | NOSIGNAL | CMSG_CLOEXEC) != 0 {
            return Err(NOT_SUPPORTED);
        }
        let message = self.unix_message(address)?;
        self.check_write(address + 8, 4)?;
        self.check_write(address + 40, 12)?;
        let capacity = message.name_len.min(ADDRESS_MAX);
        let with_source = message.name != 0 && self.net.unix.kind(slot) == Kind::Datagram;
        if with_source {
            self.check_write(message.name, capacity)?;
        }
        let control_capacity = message.control_len.min(CMSG_SPACE);
        if message.control != 0 {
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
        let mut control_len = 0;
        if let Some(credentials) = received.credentials {
            if message.control == 0 || control_capacity < CMSG_LEN {
                out_flags |= CTRUNC;
            }
            if message.control != 0 && control_capacity >= CMSG_HEADER {
                let mut control = [0; CMSG_SPACE];
                control[..8].copy_from_slice(&CMSG_LEN.min(control_capacity).to_le_bytes());
                control[8..12].copy_from_slice(&1u32.to_le_bytes());
                control[12..16].copy_from_slice(&2u32.to_le_bytes());
                control[16..CMSG_LEN].copy_from_slice(&credentials_bytes(credentials));
                control_len = control_capacity;
                self.copyout(message.control, &control[..control_len])?;
            }
        }
        self.copyout(address + 40, &control_len.to_le_bytes())?;
        self.copyout(address + 48, &out_flags.to_le_bytes())?;
        Ok(if flags & TRUNC != 0 {
            received.size
        } else {
            received.copied
        })
    }

    pub(super) fn unix_call(&mut self, num: usize, slot: usize, a: [usize; 6]) -> Result<usize> {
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
            206 => self.unix_send(slot, a),
            207 => self.unix_recv(slot, a),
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
            211 => self.unix_sendmsg(slot, a[1], a[2] as u32),
            212 => self.unix_recvmsg(slot, a[1], a[2] as u32),
            _ => Err(NOT_SUPPORTED),
        }
    }
}
