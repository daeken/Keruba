//! POSIX byte-range locks belong to a process and inode, independently of
//! BSD whole-file locks and independent opens of the same inode.
use super::{EAGAIN, EBADF, EINVAL, Fds, Files, Node, O_ACCMODE, Result, Target};

const CAPACITY: usize = 128;
const EOF: u64 = 1 << 63;
const ENOLCK: i32 = 37;
const EOVERFLOW: i32 = 75;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecordKind {
    Read,
    Write,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileRange {
    start: u64,
    end: u64,
}

impl FileRange {
    pub fn from_relative(base: u64, start: i64, len: i64) -> Result<Self> {
        let offset = i128::from(base) + i128::from(start);
        if offset < 0 {
            return Err(EINVAL);
        }
        if offset >= i128::from(EOF) {
            return Err(EOVERFLOW);
        }
        let (start, end) = match len {
            0 => (offset, i128::from(EOF)),
            1.. => (offset, offset + i128::from(len)),
            _ => (offset + i128::from(len), offset),
        };
        if start < 0 {
            return Err(EINVAL);
        }
        if end > i128::from(EOF) {
            return Err(EOVERFLOW);
        }
        Ok(Self {
            start: start as u64,
            end: end as u64,
        })
    }

    pub fn start(self) -> i64 {
        self.start as i64
    }

    pub fn length(self) -> i64 {
        if self.end == EOF {
            0
        } else {
            (self.end - self.start) as i64
        }
    }

    fn overlaps(self, other: Self) -> bool {
        self.start < other.end && other.start < self.end
    }

    fn touches(self, other: Self) -> bool {
        self.start <= other.end && other.start <= self.end
    }

    fn union(self, other: Self) -> Self {
        Self {
            start: self.start.min(other.start),
            end: self.end.max(other.end),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RecordLock {
    pub pid: i32,
    pub kind: RecordKind,
    pub range: FileRange,
    node: Node,
}

pub(super) struct RecordLocks {
    entries: [Option<RecordLock>; CAPACITY],
}

impl RecordLocks {
    pub(super) const fn new() -> Self {
        Self {
            entries: [None; CAPACITY],
        }
    }

    fn conflict(
        &self,
        node: Node,
        pid: i32,
        kind: RecordKind,
        range: FileRange,
    ) -> Option<RecordLock> {
        self.entries
            .iter()
            .flatten()
            .filter(|lock| {
                lock.node == node
                    && lock.pid != pid
                    && lock.range.overlaps(range)
                    && (lock.kind == RecordKind::Write || kind == RecordKind::Write)
            })
            .min_by_key(|lock| (lock.range.start, lock.pid))
            .copied()
    }

    fn update(
        &mut self,
        node: Node,
        pid: i32,
        kind: Option<RecordKind>,
        mut range: FileRange,
    ) -> Result<()> {
        if let Some(kind) = kind {
            if self.conflict(node, pid, kind, range).is_some() {
                return Err(EAGAIN);
            }
            // Existing ranges of a particular owner and type are already
            // coalesced. Join the matching adjacent pieces before replacement.
            for lock in self.entries.iter().flatten() {
                if lock.node == node
                    && lock.pid == pid
                    && lock.kind == kind
                    && lock.range.touches(range)
                {
                    range = range.union(lock.range);
                }
            }
        }
        let overlaps =
            |lock: RecordLock| lock.node == node && lock.pid == pid && lock.range.overlaps(range);
        let mut left = None;
        let mut right = None;
        let mut available = 0;
        for entry in self.entries.iter().copied() {
            let Some(lock) = entry else {
                available += 1;
                continue;
            };
            if !overlaps(lock) {
                continue;
            }
            available += 1;
            if lock.range.start < range.start {
                left = Some(RecordLock {
                    range: FileRange {
                        end: range.start,
                        ..lock.range
                    },
                    ..lock
                });
            }
            if lock.range.end > range.end {
                right = Some(RecordLock {
                    range: FileRange {
                        start: range.end,
                        ..lock.range
                    },
                    ..lock
                });
            }
        }
        let added = [
            left,
            kind.map(|kind| RecordLock {
                node,
                pid,
                kind,
                range,
            }),
            right,
        ];
        if added.iter().flatten().count() > available {
            return Err(ENOLCK);
        }
        for entry in &mut self.entries {
            if entry.is_some_and(overlaps) {
                *entry = None;
            }
        }
        for (entry, lock) in self
            .entries
            .iter_mut()
            .filter(|entry| entry.is_none())
            .zip(added.into_iter().flatten())
        {
            *entry = Some(lock);
        }
        Ok(())
    }

    /// Closing any fd for this inode drops all locks by this process, even
    /// when a duplicate or a recipient of SCM_RIGHTS still holds the OFD.
    pub(super) fn close_file(&mut self, node: Node, pid: i32) {
        for entry in &mut self.entries {
            if entry.is_some_and(|lock| lock.node == node && lock.pid == pid) {
                *entry = None;
            }
        }
    }
}

impl Files {
    fn record_owner(&self, fds: &Fds, fd: i32) -> Result<(Node, i32, u32)> {
        let ofd = self.entry(fds, fd)?;
        let Target::File(node) = ofd.target else {
            return Err(EBADF);
        };
        if fds.record_owner <= 0 {
            return Err(EBADF);
        }
        Ok((node, fds.record_owner, ofd.flags & O_ACCMODE))
    }

    pub fn get_record_lock(
        &self,
        fds: &Fds,
        fd: i32,
        kind: RecordKind,
        range: FileRange,
    ) -> Result<Option<RecordLock>> {
        let (node, pid, _) = self.record_owner(fds, fd)?;
        Ok(self.records.conflict(node, pid, kind, range))
    }

    pub fn set_record_lock(
        &mut self,
        fds: &Fds,
        fd: i32,
        kind: Option<RecordKind>,
        range: FileRange,
    ) -> Result<()> {
        let (node, pid, access) = self.record_owner(fds, fd)?;
        if matches!(
            (kind, access),
            (Some(RecordKind::Read), 1 | 3) | (Some(RecordKind::Write), 0 | 3)
        ) {
            return Err(EBADF);
        }
        self.records.update(node, pid, kind, range)
    }
}

#[cfg(test)]
mod tests;
