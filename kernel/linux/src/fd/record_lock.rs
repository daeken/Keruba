//! Process and open-file-description byte-range locks share a conflict table.
//! BSD whole-file locks use their own independent table.
use super::{EAGAIN, EBADF, EINVAL, Fds, Files, MAX_OFD, Node, O_ACCMODE, O_PATH, Result, Target};

const CAPACITY: usize = 128;
const EOF: u64 = 1 << 63;
const ENOLCK: i32 = 37;
const EOVERFLOW: i32 = 75;
const _: () = assert!(MAX_OFD <= u32::MAX as usize);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecordKind {
    Read,
    Write,
}

#[derive(Clone, Copy)]
pub enum RecordScope {
    Process,
    OpenDescription,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RecordOwner {
    Table((usize, u64)),
    OpenDescription(u32),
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
}

#[derive(Clone, Copy)]
struct HeldLock {
    node: Node,
    owner: RecordOwner,
    pid: i32,
    kind: RecordKind,
    range: FileRange,
}

pub(super) struct RecordLocks {
    entries: [Option<HeldLock>; CAPACITY],
}

impl RecordLocks {
    pub(super) fn assert_drained(&self) {
        assert!(self.entries.iter().all(Option::is_none));
    }

    pub(super) const fn new() -> Self {
        Self {
            entries: [None; CAPACITY],
        }
    }

    fn conflict(
        &self,
        node: Node,
        owner: RecordOwner,
        kind: RecordKind,
        range: FileRange,
    ) -> Option<RecordLock> {
        self.entries
            .iter()
            .flatten()
            .filter(|lock| {
                lock.node == node
                    && lock.owner != owner
                    && lock.range.overlaps(range)
                    && (lock.kind == RecordKind::Write || kind == RecordKind::Write)
            })
            .min_by_key(|lock| (lock.range.start, lock.pid))
            .map(|lock| RecordLock {
                pid: lock.pid,
                kind: lock.kind,
                range: lock.range,
            })
    }

    fn update(
        &mut self,
        node: Node,
        owner: RecordOwner,
        mut pid: i32,
        kind: Option<RecordKind>,
        mut range: FileRange,
    ) -> Result<()> {
        if let Some(kind) = kind {
            if self.conflict(node, owner, kind, range).is_some() {
                return Err(EAGAIN);
            }
            // Existing ranges of a particular owner and type are already
            // coalesced. Linux reuses the leftmost matching lock, including
            // the PID that established it. Storage order need not be file order.
            let mut leftmost = EOF;
            for lock in self.entries.iter().flatten() {
                if lock.node == node
                    && lock.owner == owner
                    && lock.kind == kind
                    && lock.range.touches(range)
                {
                    if lock.range.start < leftmost {
                        leftmost = lock.range.start;
                        pid = lock.pid;
                    }
                    range = range.union(lock.range);
                }
            }
        }
        let overlaps =
            |lock: HeldLock| lock.node == node && lock.owner == owner && lock.range.overlaps(range);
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
                left = Some(HeldLock {
                    range: FileRange {
                        end: range.start,
                        ..lock.range
                    },
                    ..lock
                });
            }
            if lock.range.end > range.end {
                right = Some(HeldLock {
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
            kind.map(|kind| HeldLock {
                node,
                owner,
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

    /// Closing any ordinary fd for this inode drops its table's POSIX
    /// locks, even if an alias or SCM_RIGHTS still pins the description.
    pub(super) fn close_file(&mut self, node: Node, table: (usize, u64)) {
        self.remove(|lock| lock.node == node && lock.owner == RecordOwner::Table(table));
    }

    /// Release only when no descriptor or in-flight reference owns this slot.
    pub(super) fn close_description(&mut self, index: usize) {
        self.remove(|lock| lock.owner == RecordOwner::OpenDescription(index as u32));
    }

    fn remove(&mut self, matches: impl Fn(HeldLock) -> bool) {
        for entry in &mut self.entries {
            if entry.is_some_and(&matches) {
                *entry = None;
            }
        }
    }
}

impl Files {
    fn record_owner(
        &self,
        fds: &Fds,
        fd: i32,
        scope: RecordScope,
    ) -> Result<(Node, RecordOwner, u32)> {
        let index = Self::index(fds, fd)?;
        let ofd = self.ofds[index].as_ref().ok_or(EBADF)?;
        let Target::File(node) = ofd.target else {
            return Err(EBADF);
        };
        if ofd.flags & O_PATH != 0 {
            return Err(EBADF);
        }
        let owner = match scope {
            RecordScope::Process => RecordOwner::Table(fds.record_owner.ok_or(EBADF)?),
            RecordScope::OpenDescription => RecordOwner::OpenDescription(index as u32),
        };
        Ok((node, owner, ofd.flags & O_ACCMODE))
    }

    pub fn get_record_lock(
        &self,
        fds: &Fds,
        fd: i32,
        kind: RecordKind,
        range: FileRange,
    ) -> Result<Option<RecordLock>> {
        self.get_record_lock_for(fds, fd, RecordScope::Process, kind, range)
    }

    pub fn get_record_lock_for(
        &self,
        fds: &Fds,
        fd: i32,
        scope: RecordScope,
        kind: RecordKind,
        range: FileRange,
    ) -> Result<Option<RecordLock>> {
        let (node, owner, _) = self.record_owner(fds, fd, scope)?;
        Ok(self.records.conflict(node, owner, kind, range))
    }

    pub fn set_record_lock(
        &mut self,
        fds: &Fds,
        pid: i32,
        fd: i32,
        kind: Option<RecordKind>,
        range: FileRange,
    ) -> Result<()> {
        self.set_record_lock_for(fds, pid, fd, RecordScope::Process, kind, range)
    }

    pub fn set_record_lock_for(
        &mut self,
        fds: &Fds,
        pid: i32,
        fd: i32,
        scope: RecordScope,
        kind: Option<RecordKind>,
        range: FileRange,
    ) -> Result<()> {
        let (node, owner, access) = self.record_owner(fds, fd, scope)?;
        if matches!(
            (kind, access),
            (Some(RecordKind::Read), 1 | 3) | (Some(RecordKind::Write), 0 | 3)
        ) {
            return Err(EBADF);
        }
        let reported = match owner {
            RecordOwner::Table(_) if pid > 0 => pid,
            RecordOwner::Table(_) => return Err(EINVAL),
            RecordOwner::OpenDescription(_) => -1,
        };
        self.records.update(node, owner, reported, kind, range)
    }
}

#[cfg(test)]
mod tests;
