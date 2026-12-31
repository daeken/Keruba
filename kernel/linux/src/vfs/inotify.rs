//! Bounded inode watches and Linux inotify event queues.
use super::{DirectoryEntry, EBUSY, EINVAL, ENOSPC, NAME_MAX, Name, Node, Result, S_IFDIR, Vfs};

pub const ACCESS: u32 = 0x0001;
pub const MODIFY: u32 = 0x0002;
pub const ATTRIB: u32 = 0x0004;
pub const CLOSE_WRITE: u32 = 0x0008;
pub const CLOSE_NOWRITE: u32 = 0x0010;
pub const OPEN: u32 = 0x0020;
pub const MOVED_FROM: u32 = 0x0040;
pub const MOVED_TO: u32 = 0x0080;
pub const CREATE: u32 = 0x0100;
pub const DELETE: u32 = 0x0200;
pub const DELETE_SELF: u32 = 0x0400;
pub const MOVE_SELF: u32 = 0x0800;
pub const UNMOUNT: u32 = 0x2000;
pub const Q_OVERFLOW: u32 = 0x4000;
pub const IGNORED: u32 = 0x8000;
pub const ONLYDIR: u32 = 0x0100_0000;
pub const DONT_FOLLOW: u32 = 0x0200_0000;
pub const EXCL_UNLINK: u32 = 0x0400_0000;
pub const MASK_CREATE: u32 = 0x1000_0000;
pub const MASK_ADD: u32 = 0x2000_0000;
pub const ISDIR: u32 = 0x4000_0000;
pub const ONESHOT: u32 = 0x8000_0000;
pub const ALL_EVENTS: u32 = 0x0fff;
const USER_MASK: u32 = ALL_EVENTS
    | UNMOUNT
    | Q_OVERFLOW
    | IGNORED
    | ONLYDIR
    | DONT_FOLLOW
    | EXCL_UNLINK
    | MASK_CREATE
    | MASK_ADD
    | ISDIR
    | ONESHOT;
const INSTANCE_COUNT: usize = if cfg!(feature = "large-root") { 8 } else { 4 };
const QUEUE_EVENTS: usize = if cfg!(feature = "large-root") { 24 } else { 16 };
const WATCH_COUNT: usize = if cfg!(feature = "large-root") { 64 } else { 32 };
const QUEUE_SLOTS: usize = QUEUE_EVENTS + 1;
const HEADER_SIZE: usize = 16;
pub const MAX_EVENT_SIZE: usize = HEADER_SIZE + (NAME_MAX + 1).next_multiple_of(HEADER_SIZE);
const EBADF: i32 = 9;
const EAGAIN: i32 = 11;
const EEXIST: i32 = 17;
const ENOTDIR: i32 = 20;
const EMFILE: i32 = 24;

#[derive(Clone, Copy, PartialEq, Eq)]
struct Record {
    wd: i32,
    mask: u32,
    cookie: u32,
    name: Name,
}

impl Record {
    const EMPTY: Self = Self {
        wd: 0,
        mask: 0,
        cookie: 0,
        name: Name::EMPTY,
    };
    const OVERFLOW: Self = Self {
        wd: -1,
        mask: Q_OVERFLOW,
        ..Self::EMPTY
    };

    fn len(&self) -> usize {
        HEADER_SIZE
            + if self.name.len == 0 {
                0
            } else {
                (usize::from(self.name.len) + 1).next_multiple_of(HEADER_SIZE)
            }
    }

    fn encode(&self, output: &mut [u8; MAX_EVENT_SIZE]) -> usize {
        let size = self.len();
        output[..size].fill(0);
        output[0..4].copy_from_slice(&self.wd.to_le_bytes());
        output[4..8].copy_from_slice(&self.mask.to_le_bytes());
        output[8..12].copy_from_slice(&self.cookie.to_le_bytes());
        output[12..16].copy_from_slice(&((size - HEADER_SIZE) as u32).to_le_bytes());
        let name = self.name.bytes();
        output[HEADER_SIZE..HEADER_SIZE + name.len()].copy_from_slice(name);
        size
    }
}

#[derive(Clone, Copy)]
struct Instance {
    // Zero means the instance is unused. Watch IDs start at one.
    next_wd: i32,
    head: usize,
    len: usize,
    overflow: bool,
    queue: [Record; QUEUE_SLOTS],
}

impl Instance {
    const EMPTY: Self = Self {
        next_wd: 0,
        head: 0,
        len: 0,
        overflow: false,
        queue: [Record::EMPTY; QUEUE_SLOTS],
    };

    fn push(&mut self, record: Record) {
        let tail = (self.head + self.len) % QUEUE_SLOTS;
        if self.len != 0 && self.queue[(tail + QUEUE_SLOTS - 1) % QUEUE_SLOTS] == record {
            return;
        }
        if self.len < QUEUE_EVENTS {
            self.queue[tail] = record;
            self.len += 1;
        } else if !self.overflow {
            self.queue[tail] = Record::OVERFLOW;
            self.len += 1;
            self.overflow = true;
        }
    }

    fn consume(&mut self) -> Result<()> {
        if self.len == 0 {
            return Err(EAGAIN);
        }
        if self.queue[self.head].mask == Q_OVERFLOW {
            self.overflow = false;
        }
        self.head = (self.head + 1) % QUEUE_SLOTS;
        self.len -= 1;
        Ok(())
    }
}

#[derive(Clone, Copy)]
struct Watch {
    instance: usize,
    wd: i32,
    node: Node,
    mask: u32,
}

#[derive(Clone, Copy)]
pub(super) struct State {
    instances: [Instance; INSTANCE_COUNT],
    watches: [Option<Watch>; WATCH_COUNT],
    watched: usize,
    move_cookie: u32,
}

impl State {
    pub(super) const EMPTY: Self = Self {
        instances: [Instance::EMPTY; INSTANCE_COUNT],
        watches: [None; WATCH_COUNT],
        watched: 0,
        move_cookie: 0,
    };

    fn instance(&self, id: usize) -> Result<&Instance> {
        self.instances
            .get(id)
            .filter(|i| i.next_wd != 0)
            .ok_or(EBADF)
    }

    fn instance_mut(&mut self, id: usize) -> Result<&mut Instance> {
        self.instances
            .get_mut(id)
            .filter(|i| i.next_wd != 0)
            .ok_or(EBADF)
    }

    fn add(&mut self, id: usize, node: Node, mask: u32) -> Result<i32> {
        self.instance(id)?;
        if let Some(watch) = self
            .watches
            .iter_mut()
            .flatten()
            .find(|w| w.instance == id && w.node == node)
        {
            if mask & MASK_CREATE != 0 {
                return Err(EEXIST);
            }
            if mask & MASK_ADD != 0 {
                watch.mask |= mask;
            } else {
                watch.mask = mask;
            }
            return Ok(watch.wd);
        }
        let index = self
            .watches
            .iter()
            .position(Option::is_none)
            .ok_or(ENOSPC)?;
        let instance = self.instance_mut(id)?;
        let wd = instance.next_wd;
        instance.next_wd = wd.checked_add(1).ok_or(ENOSPC)?;
        self.watches[index] = Some(Watch {
            instance: id,
            wd,
            node,
            mask,
        });
        self.watched += 1;
        Ok(wd)
    }

    fn ignore(&mut self, index: usize) {
        let watch = self.watches[index].take().expect("live watch");
        self.watched -= 1;
        self.instances[watch.instance].push(Record {
            wd: watch.wd,
            mask: IGNORED,
            ..Record::EMPTY
        });
    }

    pub(super) fn active(&self) -> bool {
        self.watched != 0
    }

    pub(super) fn cookie(&mut self) -> u32 {
        self.move_cookie = self.move_cookie.wrapping_add(1).max(1);
        self.move_cookie
    }

    pub(super) fn emit(&mut self, node: Node, mask: u32, cookie: u32, name: Name, unlinked: bool) {
        if !self.active() {
            return;
        }
        for index in 0..WATCH_COUNT {
            let Some(watch) = self.watches[index] else {
                continue;
            };
            if watch.node != node
                || watch.mask & mask & ALL_EVENTS == 0
                || (unlinked && watch.mask & EXCL_UNLINK != 0)
            {
                continue;
            }
            self.instances[watch.instance].push(Record {
                wd: watch.wd,
                mask,
                cookie,
                name,
            });
            if watch.mask & ONESHOT != 0 {
                self.ignore(index);
            }
        }
    }

    pub(super) fn remove_inode(&mut self, node: Node) {
        self.emit(node, DELETE_SELF, 0, Name::EMPTY, false);
        if self.active() {
            for index in 0..WATCH_COUNT {
                if self.watches[index].is_some_and(|w| w.node == node) {
                    self.ignore(index);
                }
            }
        }
    }

    pub(super) fn unmount(&mut self, covers: impl Fn(Node) -> bool) {
        if self.active() {
            for index in 0..WATCH_COUNT {
                if let Some(watch) = self.watches[index].filter(|w| covers(w.node)) {
                    self.instances[watch.instance].push(Record {
                        wd: watch.wd,
                        mask: UNMOUNT,
                        ..Record::EMPTY
                    });
                    self.ignore(index);
                }
            }
        }
    }
}

impl Vfs<'_> {
    pub fn inotify_init(&mut self) -> Result<usize> {
        let id = self.notifications[0]
            .instances
            .iter()
            .position(|instance| instance.next_wd == 0)
            .ok_or(EMFILE)?;
        self.notifications[0].instances[id].next_wd = 1;
        Ok(id)
    }

    pub fn inotify_add(&mut self, id: usize, node: Node, mask: u32) -> Result<i32> {
        if mask & !USER_MASK != 0
            || mask & ALL_EVENTS == 0
            || mask & (MASK_CREATE | MASK_ADD) == (MASK_CREATE | MASK_ADD)
        {
            return Err(EINVAL);
        }
        let inode = self.inode(node)?;
        if mask & ONLYDIR != 0 && inode.kind() != S_IFDIR {
            return Err(ENOTDIR);
        }
        if inode.metadata.nlink == 0 {
            return Err(EBUSY);
        }
        self.notifications[0].add(id, node, mask)
    }

    pub fn inotify_remove(&mut self, id: usize, wd: i32) -> Result<()> {
        let state = &mut self.notifications[0];
        state.instance(id)?;
        let index = state
            .watches
            .iter()
            .position(|w| w.is_some_and(|w| w.instance == id && w.wd == wd))
            .ok_or(EINVAL)?;
        state.ignore(index);
        Ok(())
    }

    pub fn inotify_close(&mut self, id: usize) -> Result<()> {
        let state = &mut self.notifications[0];
        let instance = state.instance_mut(id)?;
        instance.next_wd = 0;
        instance.head = 0;
        instance.len = 0;
        instance.overflow = false;
        for watch in &mut state.watches {
            if watch.is_some_and(|w| w.instance == id) {
                *watch = None;
                state.watched -= 1;
            }
        }
        Ok(())
    }

    pub fn inotify_ready(&self, id: usize) -> bool {
        self.notifications[0].instance(id).is_ok_and(|i| i.len != 0)
    }

    pub fn inotify_bytes(&self, id: usize) -> Result<usize> {
        let instance = self.notifications[0].instance(id)?;
        Ok((0..instance.len)
            .map(|i| instance.queue[(instance.head + i) % QUEUE_SLOTS].len())
            .sum())
    }

    /// Peek a complete record so the syscall can check its user destination
    /// before removing the event from the shared open description.
    pub fn inotify_first(&self, id: usize, output: &mut [u8; MAX_EVENT_SIZE]) -> Result<usize> {
        let instance = self.notifications[0].instance(id)?;
        if instance.len == 0 {
            return Err(EAGAIN);
        }
        Ok(instance.queue[instance.head].encode(output))
    }

    pub fn inotify_consume(&mut self, id: usize) -> Result<()> {
        self.notifications[0].instance_mut(id)?.consume()
    }

    pub(in crate::vfs) fn notify_name(
        &mut self,
        parent: Node,
        mask: u32,
        cookie: u32,
        name: Name,
        dir: bool,
    ) {
        let dir = if dir { ISDIR } else { 0 };
        self.notifications[0].emit(parent, mask | dir, cookie, name, false);
    }

    pub(in crate::vfs) fn notify_move(
        &mut self,
        old: DirectoryEntry,
        new: DirectoryEntry,
        dir: bool,
    ) {
        if self.notifications[0].active() {
            let cookie = self.notifications[0].cookie();
            self.notify_name(old.parent, MOVED_FROM, cookie, old.name, dir);
            self.notify_name(new.parent, MOVED_TO, cookie, new.name, dir);
            self.notifications[0].emit(old.node, MOVE_SELF, 0, Name::EMPTY, false);
        }
    }

    pub(in crate::vfs) fn notify_file(
        &mut self,
        node: Node,
        mask: u32,
        opened: Option<&DirectoryEntry>,
    ) {
        if !self.notifications[0].active() {
            return;
        }
        let Ok(inode) = self.inode(node) else { return };
        let parent = inode.parent;
        let mask = if inode.kind() == S_IFDIR {
            mask | ISDIR
        } else {
            mask
        };
        self.notifications[0].emit(node, mask, 0, Name::EMPTY, false);
        let (entry, unlinked) = if let Some(entry) = opened {
            let live = self
                .entry_index(entry.parent, entry.name.bytes())
                .and_then(|slot| self.entries[slot])
                .is_some_and(|live| live.same_entry(entry));
            (Some(*entry), !live)
        } else {
            let alias = self
                .regular_entry_slots_from(parent, 0)
                .filter_map(|slot| self.entries[slot])
                .find(|entry| entry.node == node);
            // Regular inodes may have moved or acquired a different link
            // since creation. Use a live alias when the caller has no dentry.
            let alias = alias.or_else(|| {
                self.entries[..super::MAX_DIRENTS]
                    .iter()
                    .flatten()
                    .find(|entry| entry.node == node)
                    .copied()
            });
            (alias, false)
        };
        if let Some(entry) = entry {
            self.notifications[0].emit(entry.parent, mask, 0, entry.name, unlinked);
        }
    }

    pub(crate) fn inotify_file_closed(
        &mut self,
        node: Node,
        written: bool,
        entry: Option<&DirectoryEntry>,
    ) {
        self.notify_file(
            node,
            if written { CLOSE_WRITE } else { CLOSE_NOWRITE },
            entry,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vfs::{OpenOptions, ROOT};

    fn next(fs: &mut Vfs<'_>, id: usize) -> (i32, u32, u32, Vec<u8>) {
        let mut record = [0; MAX_EVENT_SIZE];
        let len = fs.inotify_first(id, &mut record).unwrap();
        fs.inotify_consume(id).unwrap();
        assert_eq!(
            u32::from_le_bytes(record[12..16].try_into().unwrap()) as usize,
            len - HEADER_SIZE
        );
        assert_eq!(len % HEADER_SIZE, 0);
        let name = record[HEADER_SIZE..len].split(|&b| b == 0).next().unwrap();
        assert!(
            record[HEADER_SIZE + name.len()..len]
                .iter()
                .all(|&b| b == 0)
        );
        (
            i32::from_le_bytes(record[0..4].try_into().unwrap()),
            u32::from_le_bytes(record[4..8].try_into().unwrap()),
            u32::from_le_bytes(record[8..12].try_into().unwrap()),
            name.to_vec(),
        )
    }

    #[test]
    fn ephemeral_file_changes_deliver_named_events_and_shared_move_cookies() {
        let mut ram = [0; 32];
        let mut fs = Vfs::new(&mut ram);
        let id = fs.inotify_init().unwrap();
        let dir = fs
            .inotify_add(id, ROOT, CREATE | MODIFY | MOVED_FROM | MOVED_TO | DELETE)
            .unwrap();
        let file = fs
            .open(
                ROOT,
                b"old",
                OpenOptions {
                    write: true,
                    create: true,
                    truncate: true,
                    mode: 0o600,
                    ..OpenOptions::default()
                },
            )
            .unwrap();
        assert_eq!(fs.inotify_bytes(id), Ok(32));
        assert_eq!(next(&mut fs, id), (dir, CREATE, 0, b"old".to_vec()));
        let watch = fs
            .inotify_add(id, file, MODIFY | MOVE_SELF | DELETE_SELF)
            .unwrap();
        fs.write(file, 0, b"payload", false).unwrap();
        assert_eq!(next(&mut fs, id), (watch, MODIFY, 0, vec![]));
        assert_eq!(next(&mut fs, id), (dir, MODIFY, 0, b"old".to_vec()));

        fs.rename(ROOT, b"old", ROOT, b"new").unwrap();
        let (from, mask, cookie, name) = next(&mut fs, id);
        assert_eq!((from, mask, &name[..]), (dir, MOVED_FROM, &b"old"[..]));
        assert_ne!(cookie, 0);
        assert_eq!(next(&mut fs, id), (dir, MOVED_TO, cookie, b"new".to_vec()));
        assert_eq!(next(&mut fs, id), (watch, MOVE_SELF, 0, vec![]));

        fs.unlink(ROOT, b"new", false).unwrap();
        assert_eq!(next(&mut fs, id), (dir, DELETE, 0, b"new".to_vec()));
        assert!(!fs.inotify_ready(id));
        fs.release(file).unwrap();
        assert_eq!(next(&mut fs, id), (watch, DELETE_SELF, 0, vec![]));
        assert_eq!(next(&mut fs, id), (watch, IGNORED, 0, vec![]));
        assert!(!fs.inotify_ready(id));
    }

    #[test]
    fn one_shot_watch_is_retired_without_affecting_other_instances() {
        let mut fs = Vfs::new(&mut []);
        let first = fs.inotify_init().unwrap();
        let second = fs.inotify_init().unwrap();
        let a = fs
            .inotify_add(first, ROOT, CREATE | ONESHOT | ONLYDIR)
            .unwrap();
        let b = fs.inotify_add(second, ROOT, DELETE).unwrap();
        assert_eq!(
            fs.inotify_add(second, ROOT, CREATE | MASK_CREATE),
            Err(EEXIST)
        );
        assert_eq!(fs.inotify_add(second, ROOT, CREATE | MASK_ADD), Ok(b));
        fs.mkdir(ROOT, b"child", 0o755, 0).unwrap();
        assert_eq!(
            next(&mut fs, first),
            (a, CREATE | ISDIR, 0, b"child".to_vec())
        );
        assert_eq!(next(&mut fs, first), (a, IGNORED, 0, vec![]));
        assert_eq!(
            next(&mut fs, second),
            (b, CREATE | ISDIR, 0, b"child".to_vec())
        );
        fs.unlink(ROOT, b"child", true).unwrap();
        assert!(!fs.inotify_ready(first));
        assert_eq!(
            next(&mut fs, second),
            (b, DELETE | ISDIR, 0, b"child".to_vec())
        );
        fs.inotify_remove(second, b).unwrap();
        assert_eq!(next(&mut fs, second), (b, IGNORED, 0, vec![]));
        fs.inotify_close(first).unwrap();
        assert_eq!(fs.inotify_init(), Ok(first));
        assert!(!fs.inotify_ready(first));
    }

    #[test]
    fn queue_merges_adjacent_duplicates_and_places_one_overflow_record() {
        let mut fs = Vfs::new(&mut []);
        let id = fs.inotify_init().unwrap();
        let watch = fs.inotify_add(id, ROOT, CREATE).unwrap();
        for i in 0..QUEUE_EVENTS + 8 {
            let name = format!("file-{i}");
            fs.notify_name(ROOT, CREATE, 0, Name::new(name.as_bytes()).unwrap(), false);
            fs.notify_name(ROOT, CREATE, 0, Name::new(name.as_bytes()).unwrap(), false);
        }
        assert_eq!(fs.inotify_bytes(id), Ok(QUEUE_EVENTS * 32 + 16));
        for i in 0..QUEUE_EVENTS {
            assert_eq!(
                next(&mut fs, id),
                (watch, CREATE, 0, format!("file-{i}").into_bytes())
            );
        }
        assert_eq!(next(&mut fs, id), (-1, Q_OVERFLOW, 0, vec![]));
        let name = Name::new(b"again").unwrap();
        fs.notify_name(ROOT, CREATE, 0, name, false);
        assert_eq!(next(&mut fs, id), (watch, CREATE, 0, b"again".to_vec()));
        assert_eq!(fs.inotify_first(id, &mut [0; MAX_EVENT_SIZE]), Err(EAGAIN));
    }
}
