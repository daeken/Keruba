//! Bounded /dev/kmsg record stream. Each open description stores its next
//! sequence number, so dup and fork share a cursor and separate opens don't.
use super::{EAGAIN, EINVAL, EPIPE, Fds, Files, POLLERR, POLLIN, Result};
use core::fmt::{self, Write};

const SLOTS: usize = 64;
const BYTES: usize = 1024;
const LOG_USER: u16 = 8;
const DEFAULT_LEVEL: u16 = 4;

#[derive(Clone, Copy)]
struct Record {
    timestamp_us: u64,
    priority: u16,
    len: u16,
    message: [u8; BYTES],
}

pub(super) struct Ring {
    next: u64,
    records: [Record; SLOTS],
}

impl Ring {
    pub(super) const EMPTY: Self = Self {
        next: 0,
        records: [Record {
            timestamp_us: 0,
            priority: 0,
            len: 0,
            message: [0; BYTES],
        }; SLOTS],
    };

    fn first(&self) -> u64 {
        self.next.saturating_sub(SLOTS as u64)
    }

    fn append(&mut self, priority: u16, timestamp_ns: u64, message: &[u8]) -> Result<()> {
        let message = message.strip_suffix(b"\n").unwrap_or(message);
        if message.len() > BYTES {
            return Err(EINVAL);
        }
        let next = self.next.checked_add(1).ok_or(75)?;
        let slot = &mut self.records[self.next as usize % SLOTS];
        slot.timestamp_us = timestamp_ns / 1000;
        slot.priority = priority;
        slot.message[..message.len()].copy_from_slice(message);
        slot.len = message.len() as u16;
        self.next = next;
        Ok(())
    }

    fn ready(&self, sequence: u64) -> u16 {
        if sequence < self.first() {
            POLLIN | POLLERR
        } else if sequence < self.next {
            POLLIN
        } else {
            0
        }
    }

    fn read(&self, cursor: &mut u64, bytes: &mut [u8]) -> Result<usize> {
        if *cursor < self.first() {
            *cursor = self.first();
            return Err(EPIPE);
        }
        if *cursor >= self.next {
            return Err(EAGAIN);
        }
        let sequence = *cursor;
        let record = &self.records[sequence as usize % SLOTS];
        *cursor += 1;
        record.render(sequence, bytes).map_err(|_| EINVAL)
    }
}

struct Output<'a> {
    bytes: &'a mut [u8],
    used: usize,
}

impl Write for Output<'_> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let end = self.used + s.len();
        self.bytes
            .get_mut(self.used..end)
            .ok_or(fmt::Error)?
            .copy_from_slice(s.as_bytes());
        self.used = end;
        Ok(())
    }
}

impl Record {
    fn render(&self, sequence: u64, bytes: &mut [u8]) -> core::result::Result<usize, fmt::Error> {
        let mut out = Output { bytes, used: 0 };
        write!(
            &mut out,
            "{},{sequence},{},-;",
            self.priority, self.timestamp_us
        )?;
        for &b in &self.message[..self.len as usize] {
            if (b' '..=b'~').contains(&b) && b != b'\\' {
                out.write_char(char::from(b))?;
            } else {
                write!(&mut out, "\\x{b:02x}")?;
            }
        }
        out.write_char('\n')?;
        Ok(out.used)
    }
}

fn parse_prefix(data: &[u8]) -> Option<(u16, &[u8])> {
    let digits = data.strip_prefix(b"<")?;
    let end = digits.iter().position(|&b| b == b'>')?;
    if end == 0 || end > 4 || !digits[..end].iter().all(u8::is_ascii_digit) {
        return None;
    }
    let priority = digits[..end]
        .iter()
        .fold(0u16, |n, b| n * 10 + u16::from(*b - b'0'));
    if priority > 2047 {
        return None;
    }
    // Facility zero belongs to kernel messages.
    let priority = if priority < LOG_USER {
        priority | LOG_USER
    } else {
        priority
    };
    Some((priority, &digits[end + 1..]))
}

impl Files {
    pub fn boot_log(&mut self, timestamp_ns: u64) {
        self.kmsg
            .append(6, timestamp_ns, b"Keruba started PID 1")
            .expect("boot record");
    }

    pub fn kmsg_write(&mut self, timestamp_ns: u64, data: &[u8]) -> Result<usize> {
        let (priority, text) = parse_prefix(data).unwrap_or((LOG_USER | DEFAULT_LEVEL, data));
        self.kmsg.append(priority, timestamp_ns, text)?;
        Ok(data.len())
    }

    pub fn kmsg_read(&mut self, fds: &Fds, fd: i32, bytes: &mut [u8]) -> Result<usize> {
        let mut cursor = self.offset(fds, fd)?;
        let result = self.kmsg.read(&mut cursor, bytes);
        self.set_offset(fds, fd, cursor)?;
        result
    }

    pub fn kmsg_seek(&mut self, fds: &Fds, fd: i32, offset: i64, whence: i32) -> Result<usize> {
        if offset != 0 {
            return Err(29);
        }
        // No SYSLOG_ACTION_CLEAR interface yet. SEEK_DATA starts at the
        // first retained entry, as does SEEK_SET.
        let cursor = match whence {
            0 | 3 => self.kmsg.first(),
            2 => self.kmsg.next,
            _ => return Err(EINVAL),
        };
        self.set_offset(fds, fd, cursor)?;
        Ok(0)
    }

    pub fn kmsg_poll(&self, fds: &Fds, fd: i32) -> Result<u16> {
        Ok(self.kmsg.ready(self.offset(fds, fd)?))
    }

    pub fn kmsg_watch(&self, slot: usize) -> u16 {
        let ofd = self.ofds[self.events.watch_ofd(slot)]
            .as_ref()
            .expect("live watch");
        self.kmsg.ready(ofd.offset)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fd::{FileLimit, Target};

    #[test]
    fn whole_records_have_monotonic_cursors_and_separate_reader_positions() {
        let mut files = Files::new();
        let mut fds = Fds::new();
        let first = files
            .install(&mut fds, FileLimit::INITIAL, Target::Console, 0, false)
            .unwrap();
        let second = files
            .install(&mut fds, FileLimit::INITIAL, Target::Console, 0, false)
            .unwrap();
        let dup = files.dup(&mut fds, FileLimit::INITIAL, first).unwrap();
        let mut out = [0; 128];
        files.boot_log(1520);
        let message = b"<5>one\x01\\two\n";
        assert_eq!(files.kmsg_write(2534, message), Ok(message.len()));
        let n = files.kmsg_read(&fds, first, &mut out).unwrap();
        assert_eq!(&out[..n], b"6,0,1,-;Keruba started PID 1\n");
        let n = files.kmsg_read(&fds, dup, &mut out).unwrap();
        assert_eq!(&out[..n], b"13,1,2,-;one\\x01\\x5ctwo\n");
        assert_eq!(files.kmsg_read(&fds, first, &mut out), Err(EAGAIN));
        assert_eq!(files.kmsg_poll(&fds, dup), Ok(0));
        assert_eq!(files.kmsg_poll(&fds, second), Ok(POLLIN));
        assert_eq!(files.kmsg_seek(&fds, second, 0, 2), Ok(0));
        assert_eq!(files.kmsg_poll(&fds, second), Ok(0));
        assert_eq!(files.kmsg_seek(&fds, second, 1, 0), Err(29));
        assert_eq!(files.kmsg_seek(&fds, first, 0, 1), Err(EINVAL));
        assert_eq!(files.kmsg_seek(&fds, first, 0, 3), Ok(0));
        assert_eq!(files.kmsg_poll(&fds, dup), Ok(POLLIN));
    }

    #[test]
    fn overwritten_records_signal_loss_once_before_resuming() {
        let mut ring = Ring::EMPTY;
        let mut cursor = 0;
        let mut bytes = [0; 64];
        assert_eq!(ring.append(3, 0, &[0; BYTES + 1]), Err(EINVAL));
        for i in 0..=SLOTS {
            ring.append(10, i as u64 * 1000, b"abc").unwrap();
        }
        assert_eq!(ring.ready(cursor), POLLIN | POLLERR);
        assert_eq!(ring.read(&mut cursor, &mut bytes), Err(EPIPE));
        assert_eq!(cursor, 1);
        assert_eq!(ring.ready(cursor), POLLIN);
        let n = ring.read(&mut cursor, &mut bytes).unwrap();
        assert_eq!(&bytes[..n], b"10,1,1,-;abc\n");
        assert_eq!(ring.read(&mut cursor, &mut bytes[..3]), Err(EINVAL));
        assert_eq!(cursor, 3);
    }
}
