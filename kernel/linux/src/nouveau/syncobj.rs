//! Per-open DRM binary and ordered timeline synchronization objects.
//!
//! The renderer may complete a synchronous job directly. An asynchronous
//! caller can publish one fence for a batch of completion points and retire it
//! once that job actually finishes. Neither path invents GPU completion.
//!
//! https://github.com/torvalds/linux/blob/v6.12/drivers/gpu/drm/drm_syncobj.c
//! https://github.com/torvalds/linux/blob/v6.12/include/uapi/drm/drm.h
//! https://gitlab.freedesktop.org/mesa/mesa/-/blob/mesa-25.0.7/src/vulkan/runtime/vk_drm_syncobj.c

extern crate alloc;
use self::alloc::vec::Vec;

const ENOENT: i32 = 2;
const ENOMEM: i32 = 12;
const EFAULT: i32 = 14;
const EINVAL: i32 = 22;
const ENOTTY: i32 = 25;
const ENOSPC: i32 = 28;
const ETIME: i32 = 62;
const EOVERFLOW: i32 = 75;

const CREATE_SIGNALED: u32 = 1;
const WAIT_ALL: u32 = 1;
const WAIT_FOR_SUBMIT: u32 = 2;
const WAIT_AVAILABLE: u32 = 4;
const WAIT_DEADLINE: u32 = 8;
const LAST_SUBMITTED: u32 = 1;
const TRANSFER_TIMEOUT_NS: u64 = 5_000_000_000;

pub const MAX: usize = 48;
pub const MAX_POINTS: usize = 256;
const LIVE_FENCES: usize = 32;
const TIMELINE_POINTS: usize = 64;

const fn ioctl(number: u32, size: usize) -> u32 {
    3 << 30 | (size as u32) << 16 | (b'd' as u32) << 8 | number
}

pub const CREATE: u32 = ioctl(0xbf, 8);
pub const DESTROY: u32 = ioctl(0xc0, 8);
pub const WAIT_LEGACY: u32 = ioctl(0xc3, 32);
pub const WAIT: u32 = ioctl(0xc3, 40);
pub const RESET: u32 = ioctl(0xc4, 16);
pub const SIGNAL: u32 = ioctl(0xc5, 16);
pub const TIMELINE_WAIT_LEGACY: u32 = ioctl(0xca, 40);
pub const TIMELINE_WAIT: u32 = ioctl(0xca, 48);
pub const QUERY: u32 = ioctl(0xcb, 24);
pub const TRANSFER: u32 = ioctl(0xcc, 32);
pub const TIMELINE_SIGNAL: u32 = ioctl(0xcd, 24);

pub fn sizes(request: u32) -> Result<(usize, usize), i32> {
    let size = ((request >> 16) & 0x3fff) as usize;
    match request {
        CREATE | DESTROY | WAIT | WAIT_LEGACY | RESET | SIGNAL | TIMELINE_WAIT
        | TIMELINE_WAIT_LEGACY | QUERY | TRANSFER | TIMELINE_SIGNAL => Ok((size, size)),
        _ => Err(ENOTTY),
    }
}

pub trait UserMemory {
    fn read(&mut self, address: u64, dst: &mut [u8]) -> Result<(), i32>;
    fn write(&mut self, address: u64, src: &[u8]) -> Result<(), i32>;
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Outcome {
    Complete,
    /// Retry after progress or at this absolute CLOCK_MONOTONIC deadline.
    Pending {
        deadline_ns: u64,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Point {
    Binary(u32),
    Timeline { handle: u32, value: u64 },
}

impl Point {
    fn of(handle: u32, value: u64) -> Self {
        if value == 0 {
            Self::Binary(handle)
        } else {
            Self::Timeline { handle, value }
        }
    }

    fn parts(self) -> (u32, u64) {
        match self {
            Self::Binary(handle) => (handle, 0),
            Self::Timeline { handle, value } => (handle, value),
        }
    }
}

/// A submitted job. Only pass it back to the originating table.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Fence {
    slot: u8,
    generation: u64,
}

// A mask names the live jobs the fence still depends on. Some(0) resolves to
// a signaled fence. No head, or a point beyond the submitted head, resolves to
// None. Transfer copies the mask so later source reset/destroy cannot change it.
type Jobs = u32;

#[derive(Clone, Copy)]
enum Head {
    Empty,
    Binary(Jobs),
    Timeline { submitted: u64, signaled: u64 },
}

impl Head {
    fn submitted(self) -> u64 {
        match self {
            Self::Timeline { submitted, .. } => submitted,
            _ => 0,
        }
    }

    fn signaled(self) -> u64 {
        match self {
            Self::Timeline { signaled, .. } => signaled,
            _ => 0,
        }
    }
}

#[derive(Clone, Copy)]
struct Object {
    handle: u32,
    head: Head,
}

#[derive(Clone, Copy)]
struct TimelinePoint {
    handle: u32,
    value: u64,
    /// Includes jobs from preceding points on the same timeline.
    jobs: Jobs,
}

pub struct Table {
    // Monotonic handles keep this vector sorted. Unresolved points hold
    // handles, never indices that could move when an object is destroyed.
    objects: Vec<Object>,
    high_water: usize,
    points: [Option<TimelinePoint>; TIMELINE_POINTS],
    generations: [u64; LIVE_FENCES],
    next_handle: u32,
    next_generation: u64,
}

impl Default for Table {
    fn default() -> Self {
        Self::new()
    }
}

impl Table {
    pub const fn new() -> Self {
        Self {
            objects: Vec::new(),
            high_water: 0,
            points: [None; TIMELINE_POINTS],
            generations: [0; LIVE_FENCES],
            next_handle: 1,
            next_generation: 1,
        }
    }

    pub fn counts(&self) -> (usize, usize) {
        (self.objects.len(), self.high_water)
    }

    /// Existing dependencies must be submitted before the job can be queued.
    pub fn dependencies_ready(&self, waits: &[Point]) -> Result<bool, i32> {
        let mut ready = true;
        for &wait in waits {
            let (handle, value) = wait.parts();
            let index = self.find(handle)?;
            let jobs = self.fence_at(index, value).ok_or(EINVAL)?;
            ready &= jobs == 0;
        }
        Ok(ready)
    }

    /// Preflight the output points before starting the synchronous GPU job.
    /// Keep the table serialized through signal_completed().
    pub fn check_signals(&self, points: &[Point]) -> Result<(), i32> {
        self.check_batch(points, false)
    }

    /// The caller has observed successful GPU completion and published its
    /// memory effects. CPU-side SIGNAL ioctl uses the same state transition.
    pub fn signal_completed(&mut self, points: &[Point]) -> Result<(), i32> {
        self.check_signals(points)?;
        self.apply_batch(points, 0);
        Ok(())
    }

    /// Publish a fence after submission has succeeded, before its completion
    /// is observable. A synchronous caller can use signal_completed() alone.
    pub fn publish_pending(&mut self, points: &[Point]) -> Result<Fence, i32> {
        if points.is_empty() {
            return Err(EINVAL);
        }
        self.check_batch(points, true)?;
        let slot = self
            .generations
            .iter()
            .position(|&id| id == 0)
            .ok_or(ENOSPC)?;
        let generation = self.next_generation;
        self.next_generation = generation.checked_add(1).ok_or(EOVERFLOW)?;
        self.generations[slot] = generation;
        self.apply_batch(points, 1 << slot);
        Ok(Fence {
            slot: slot as u8,
            generation,
        })
    }

    /// Retire a fence only after its actual GPU job completes.
    pub fn complete(&mut self, fence: Fence) -> Result<(), i32> {
        let index = usize::from(fence.slot);
        if self.generations[index] != fence.generation {
            return Err(ENOENT);
        }
        let mask = !(1 << index);
        for object in &mut self.objects {
            if let Head::Binary(jobs) = &mut object.head {
                *jobs &= mask;
            }
        }
        for point in &mut self.points {
            if let Some(entry) = point {
                entry.jobs &= mask;
                if entry.jobs == 0 {
                    if let Ok(index) = find_handle(&self.objects, entry.handle)
                        && let Head::Timeline { signaled, .. } = &mut self.objects[index].head
                    {
                        *signaled = (*signaled).max(entry.value);
                    }
                    *point = None;
                }
            }
        }
        self.generations[index] = 0;
        Ok(())
    }

    pub fn ioctl(
        &mut self,
        request: u32,
        data: &mut [u8],
        user: &mut impl UserMemory,
        now_ns: u64,
    ) -> Result<Outcome, i32> {
        self.run_ioctl(request, data, user, now_ns, None)
    }

    /// Re-poll an unsatisfied ioctl. Use the original Pending deadline so
    /// WAIT_FOR_SUBMIT on TRANSFER observes one five-second timeout.
    pub fn retry_ioctl(
        &mut self,
        request: u32,
        data: &mut [u8],
        user: &mut impl UserMemory,
        now_ns: u64,
        deadline_ns: u64,
    ) -> Result<Outcome, i32> {
        self.run_ioctl(request, data, user, now_ns, Some(deadline_ns))
    }

    fn run_ioctl(
        &mut self,
        request: u32,
        data: &mut [u8],
        user: &mut impl UserMemory,
        now_ns: u64,
        retry_deadline: Option<u64>,
    ) -> Result<Outcome, i32> {
        if data.len() != sizes(request)?.0 {
            return Err(EINVAL);
        }
        match request {
            CREATE => self.create(data)?,
            DESTROY => self.destroy(data)?,
            WAIT | WAIT_LEGACY => return self.wait(data, user, now_ns, false),
            TIMELINE_WAIT | TIMELINE_WAIT_LEGACY => return self.wait(data, user, now_ns, true),
            RESET | SIGNAL | TIMELINE_SIGNAL => self.modify(request, data, user)?,
            QUERY => self.query(data, user)?,
            TRANSFER => return self.transfer(data, now_ns, retry_deadline),
            _ => return Err(ENOTTY),
        }
        Ok(Outcome::Complete)
    }

    fn find(&self, handle: u32) -> Result<usize, i32> {
        find_handle(&self.objects, handle)
    }

    fn head(&self, index: usize) -> Head {
        self.objects[index].head
    }

    fn fence_at(&self, index: usize, value: u64) -> Option<Jobs> {
        match self.head(index) {
            Head::Empty => None,
            Head::Binary(jobs) => (value == 0).then_some(jobs),
            Head::Timeline {
                submitted,
                signaled,
            } => {
                let value = if value == 0 { submitted } else { value };
                if value <= signaled {
                    return Some(0);
                }
                self.points
                    .iter()
                    .flatten()
                    .filter(|point| {
                        point.handle == self.objects[index].handle && point.value >= value
                    })
                    .min_by_key(|point| point.value)
                    .map(|point| point.jobs)
            }
        }
    }

    fn check_batch(&self, points: &[Point], new_pending: bool) -> Result<(), i32> {
        if points.len() > MAX_POINTS {
            return Err(EINVAL);
        }
        // Stage only this batch. A pending timeline can be replaced by a
        // binary signal and then restarted, so use the previous occurrence
        // of this handle, even when other handles are interleaved.
        let mut pending = [false; MAX_POINTS];
        let mut needed = 0;
        for (i, &point) in points.iter().enumerate() {
            let (handle, value) = point.parts();
            let index = self.find(handle)?;
            if value == 0 {
                pending[i] = new_pending;
                continue;
            }
            let (last, was_pending) = match points[..i].iter().rposition(|p| p.parts().0 == handle)
            {
                Some(j) => (points[j].parts().1, pending[j]),
                None => (
                    self.head(index).submitted(),
                    self.fence_at(index, 0).is_some_and(|jobs| jobs != 0),
                ),
            };
            pending[i] = was_pending || new_pending;
            validate_timeline(value, last, pending[i])?;
            needed += usize::from(pending[i]);
        }
        if needed > self.points.iter().filter(|entry| entry.is_none()).count() {
            return Err(ENOSPC);
        }
        Ok(())
    }

    fn apply_batch(&mut self, points: &[Point], jobs: Jobs) {
        for &point in points {
            let (handle, value) = point.parts();
            self.attach(self.find(handle).unwrap(), value, jobs);
        }
    }

    fn clear_timeline(&mut self, index: usize) {
        let handle = self.objects[index].handle;
        let mut i = 0;
        while i < self.points.len() {
            let entry = self.points[i];
            if matches!(entry, Some(point) if point.handle == handle) {
                self.points[i] = None;
            }
            i += 1;
        }
    }

    fn set_head(&mut self, index: usize, head: Head) {
        self.objects[index].head = head;
    }

    /// The caller has checked ordering and point capacity.
    fn attach(&mut self, index: usize, value: u64, jobs: Jobs) {
        if value == 0 {
            self.clear_timeline(index);
            self.set_head(index, Head::Binary(jobs));
            return;
        }

        let jobs = jobs | self.fence_at(index, 0).unwrap_or(0);
        let signaled = if jobs == 0 {
            value
        } else {
            let cell = self
                .points
                .iter_mut()
                .find(|point| point.is_none())
                .unwrap();
            *cell = Some(TimelinePoint {
                handle: self.objects[index].handle,
                value,
                jobs,
            });
            self.head(index).signaled()
        };
        self.set_head(
            index,
            Head::Timeline {
                submitted: value,
                signaled,
            },
        );
    }

    fn create(&mut self, data: &mut [u8]) -> Result<(), i32> {
        let flags = word(data, 4);
        if flags & !CREATE_SIGNALED != 0 {
            return Err(EINVAL);
        }
        let head = if flags == CREATE_SIGNALED {
            Head::Binary(0)
        } else {
            Head::Empty
        };
        let handle = self.insert_object(head)?;
        put_word(data, 0, handle);
        Ok(())
    }

    fn insert_object(&mut self, head: Head) -> Result<u32, i32> {
        let handle = self.next_handle;
        let next = handle.checked_add(1).ok_or(EOVERFLOW)?;
        if self.objects.try_reserve(1).is_err() {
            return Err(ENOMEM);
        }
        self.objects.push(Object { handle, head });
        self.high_water = self.high_water.max(self.objects.len());
        self.next_handle = next;
        Ok(handle)
    }

    fn destroy(&mut self, data: &[u8]) -> Result<(), i32> {
        if word(data, 4) != 0 {
            return Err(EINVAL);
        }
        self.destroy_handle(word(data, 0))
    }

    fn destroy_handle(&mut self, handle: u32) -> Result<(), i32> {
        let index = self.find(handle)?;
        self.clear_timeline(index);
        self.objects.remove(index);
        Ok(())
    }

    fn wait(
        &self,
        data: &mut [u8],
        user: &mut impl UserMemory,
        now_ns: u64,
        timeline: bool,
    ) -> Result<Outcome, i32> {
        let address = wide(data, 0);
        let (point_address, base) = if timeline {
            (wide(data, 8), 16)
        } else {
            (0, 8)
        };
        let deadline_ns = (wide(data, base) as i64).max(0) as u64;
        let count = count(word(data, base + 8))?;
        let flags = word(data, base + 12);
        let valid =
            WAIT_ALL | WAIT_FOR_SUBMIT | WAIT_DEADLINE | if timeline { WAIT_AVAILABLE } else { 0 };
        if flags & !valid != 0 {
            return Err(EINVAL);
        }
        if count == 0 {
            return Ok(Outcome::Complete);
        }

        let mut entries = [Point::Binary(0); MAX_POINTS];
        let entries = &mut entries[..count];
        read_points(user, address, point_address, entries)?;
        for &point in entries.iter() {
            self.find(point.parts().0)?;
        }
        let may_wait_for_submit = flags & (WAIT_FOR_SUBMIT | WAIT_AVAILABLE) != 0;
        let mut first = None;
        let mut ready = 0;
        for (position, entry) in entries.iter().enumerate() {
            let (handle, value) = entry.parts();
            let index = self.find(handle)?;
            match self.fence_at(index, value) {
                Some(jobs) if jobs == 0 || flags & WAIT_AVAILABLE != 0 => {
                    first.get_or_insert(position as u32);
                    ready += 1;
                }
                None if !may_wait_for_submit => return Err(EINVAL),
                _ => {}
            }
        }

        if ready == count || ready != 0 && flags & WAIT_ALL == 0 {
            put_word(data, base + 16, first.unwrap_or(u32::MAX));
            return Ok(Outcome::Complete);
        }
        pending(now_ns, deadline_ns)
    }

    fn modify(&mut self, request: u32, data: &[u8], user: &mut impl UserMemory) -> Result<(), i32> {
        let (point_address, base) = if request == TIMELINE_SIGNAL {
            (wide(data, 8), 16)
        } else {
            (0, 8)
        };
        let count = count(word(data, base))?;
        if count == 0 || word(data, base + 4) != 0 {
            return Err(EINVAL);
        }
        let mut entries = [Point::Binary(0); MAX_POINTS];
        let entries = &mut entries[..count];
        read_points(user, wide(data, 0), point_address, entries)?;

        if request == RESET {
            for &entry in &*entries {
                self.find(entry.parts().0)?;
            }
            for &entry in &*entries {
                let index = self.find(entry.parts().0).unwrap();
                self.clear_timeline(index);
                self.set_head(index, Head::Empty);
            }
            Ok(())
        } else {
            self.signal_completed(entries)
        }
    }

    fn query(&self, data: &[u8], user: &mut impl UserMemory) -> Result<(), i32> {
        let count = count(word(data, 16))?;
        let flags = word(data, 20);
        if count == 0 || flags & !LAST_SUBMITTED != 0 {
            return Err(EINVAL);
        }
        let mut entries = [Point::Binary(0); MAX_POINTS];
        let entries = &mut entries[..count];
        read_points(user, wide(data, 0), 0, entries)?;
        let mut values = [0; MAX_POINTS * 8];
        let values = &mut values[..count * 8];
        for (&entry, output) in entries.iter().zip(values.chunks_exact_mut(8)) {
            let head = self.head(self.find(entry.parts().0)?);
            let value = if flags == LAST_SUBMITTED {
                head.submitted()
            } else {
                head.signaled()
            };
            output.copy_from_slice(&value.to_le_bytes());
        }
        let output = wide(data, 8);
        check_range(output, values.len())?;
        user.write(output, values)
    }

    fn transfer(
        &mut self,
        data: &[u8],
        now_ns: u64,
        retry_deadline: Option<u64>,
    ) -> Result<Outcome, i32> {
        let flags = word(data, 24);
        if flags & !WAIT_FOR_SUBMIT != 0 || word(data, 28) != 0 {
            return Err(EINVAL);
        }
        let dst = self.find(word(data, 4))?;
        let src = self.find(word(data, 0))?;
        let value = wide(data, 16);
        let Some(jobs) = self.fence_at(src, wide(data, 8)) else {
            if flags == 0 {
                return Err(EINVAL);
            }
            let deadline =
                retry_deadline.unwrap_or_else(|| now_ns.saturating_add(TRANSFER_TIMEOUT_NS));
            return pending(now_ns, deadline);
        };

        if value != 0 {
            let has_jobs = jobs != 0 || self.fence_at(dst, 0).is_some_and(|jobs| jobs != 0);
            validate_timeline(value, self.head(dst).submitted(), has_jobs)?;
            if has_jobs && self.points.iter().all(Option::is_some) {
                return Err(ENOSPC);
            }
        }
        self.attach(dst, value, jobs);
        Ok(Outcome::Complete)
    }
}

/// Search the sorted live handles. The upper bound is exclusive.
fn find_handle(objects: &[Object], handle: u32) -> Result<usize, i32> {
    let mut low = 0usize;
    let mut high = objects.len();
    while low < high {
        let mid = low + (high - low) / 2;
        let key = objects[mid].handle;
        if key < handle {
            low = mid + 1;
        } else if key > handle {
            high = mid;
        } else {
            return Ok(mid);
        }
    }
    Err(ENOENT)
}

fn validate_timeline(value: u64, last: u64, pending: bool) -> Result<(), i32> {
    if value < last || value == last && pending {
        return Err(EINVAL);
    }
    Ok(())
}

fn pending(now_ns: u64, deadline_ns: u64) -> Result<Outcome, i32> {
    if now_ns >= deadline_ns {
        return Err(ETIME);
    }
    Ok(Outcome::Pending { deadline_ns })
}

fn count(n: u32) -> Result<usize, i32> {
    let n = n as usize;
    if n > MAX_POINTS {
        return Err(EINVAL);
    }
    Ok(n)
}

fn check_range(address: u64, bytes: usize) -> Result<(), i32> {
    if bytes != 0 && (address == 0 || address.checked_add(bytes as u64 - 1).is_none()) {
        return Err(EFAULT);
    }
    Ok(())
}

fn read_points(
    user: &mut impl UserMemory,
    address: u64,
    points: u64,
    entries: &mut [Point],
) -> Result<(), i32> {
    check_range(address, entries.len() * 4)?;
    if points != 0 {
        check_range(points, entries.len() * 8)?;
    }
    for (index, entry) in entries.iter_mut().enumerate() {
        let mut handle = [0; 4];
        user.read(address + index as u64 * 4, &mut handle)?;
        let mut value = [0; 8];
        if points != 0 {
            user.read(points + index as u64 * 8, &mut value)?;
        }
        *entry = Point::of(u32::from_le_bytes(handle), u64::from_le_bytes(value));
    }
    Ok(())
}

fn word(data: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(data[offset..offset + 4].try_into().unwrap())
}

fn wide(data: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes(data[offset..offset + 8].try_into().unwrap())
}

fn put_word(data: &mut [u8], offset: usize, value: u32) {
    data[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;

    const HANDLES: u64 = 32;
    const VALUES: u64 = 64;
    const REPLY: u64 = 128;

    struct Memory {
        bytes: [u8; 256],
        writable: bool,
    }

    impl Memory {
        fn new(handles: &[u32], points: &[u64]) -> Self {
            let mut mem = Self {
                bytes: [0; 256],
                writable: true,
            };
            for (n, handle) in handles.iter().enumerate() {
                put_word(&mut mem.bytes, HANDLES as usize + n * 4, *handle);
            }
            for (n, point) in points.iter().enumerate() {
                put_wide(&mut mem.bytes, VALUES as usize + n * 8, *point);
            }
            mem
        }

        fn range(&self, address: u64, len: usize) -> Result<core::ops::Range<usize>, i32> {
            let start = usize::try_from(address).map_err(|_| EFAULT)?;
            let end = start.checked_add(len).ok_or(EFAULT)?;
            if end > self.bytes.len() {
                return Err(EFAULT);
            }
            Ok(start..end)
        }
    }

    impl UserMemory for Memory {
        fn read(&mut self, address: u64, dst: &mut [u8]) -> Result<(), i32> {
            dst.copy_from_slice(&self.bytes[self.range(address, dst.len())?]);
            Ok(())
        }

        fn write(&mut self, address: u64, src: &[u8]) -> Result<(), i32> {
            if !self.writable {
                return Err(EFAULT);
            }
            let range = self.range(address, src.len())?;
            self.bytes[range].copy_from_slice(src);
            Ok(())
        }
    }

    fn put_wide(data: &mut [u8], offset: usize, value: u64) {
        data[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
    }

    fn create(table: &mut Table, signaled: bool) -> u32 {
        let mut data = [0; 8];
        put_word(&mut data, 4, signaled.into());
        let mut mem = Memory::new(&[], &[]);
        assert_eq!(
            table.ioctl(CREATE, &mut data, &mut mem, 0),
            Ok(Outcome::Complete)
        );
        word(&data, 0)
    }

    fn binary(count: u32, flags: u32, deadline: i64) -> [u8; 40] {
        let mut data = [0; 40];
        put_wide(&mut data, 0, HANDLES);
        put_wide(&mut data, 8, deadline as u64);
        put_word(&mut data, 16, count);
        put_word(&mut data, 20, flags);
        data
    }

    fn timeline(count: u32, flags: u32, deadline: i64) -> [u8; 48] {
        let mut data = [0; 48];
        put_wide(&mut data, 0, HANDLES);
        put_wide(&mut data, 8, VALUES);
        put_wide(&mut data, 16, deadline as u64);
        put_word(&mut data, 24, count);
        put_word(&mut data, 28, flags);
        data
    }

    fn query_value(table: &mut Table, handle: u32, flags: u32) -> u64 {
        let mut data = [0; 24];
        put_wide(&mut data, 0, HANDLES);
        put_wide(&mut data, 8, REPLY);
        put_word(&mut data, 16, 1);
        put_word(&mut data, 20, flags);
        let mut mem = Memory::new(&[handle], &[]);
        assert_eq!(
            table.ioctl(QUERY, &mut data, &mut mem, 0),
            Ok(Outcome::Complete)
        );
        wide(&mem.bytes, REPLY as usize)
    }

    fn transfer(source: Point, destination: Point, flags: u32) -> [u8; 32] {
        let (src, src_point) = source.parts();
        let (dst, dst_point) = destination.parts();
        let mut data = [0; 32];
        put_word(&mut data, 0, src);
        put_word(&mut data, 4, dst);
        put_wide(&mut data, 8, src_point);
        put_wide(&mut data, 16, dst_point);
        put_word(&mut data, 24, flags);
        data
    }

    #[test]
    fn request_words_cover_both_wait_abi_sizes() {
        assert_eq!(CREATE, 0xc008_64bf);
        assert_eq!(DESTROY, 0xc008_64c0);
        assert_eq!(WAIT_LEGACY, 0xc020_64c3);
        assert_eq!(WAIT, 0xc028_64c3);
        assert_eq!(TIMELINE_WAIT_LEGACY, 0xc028_64ca);
        assert_eq!(TIMELINE_WAIT, 0xc030_64ca);
        assert_eq!(RESET, 0xc010_64c4);
        assert_eq!(SIGNAL, 0xc010_64c5);
        assert_eq!(QUERY, 0xc018_64cb);
        assert_eq!(TRANSFER, 0xc020_64cc);
        assert_eq!(TIMELINE_SIGNAL, 0xc018_64cd);
        assert_eq!(sizes(WAIT), Ok((40, 40)));
        assert_eq!(sizes(WAIT ^ (1 << 16)), Err(ENOTTY));
    }

    #[test]
    fn binary_wait_distinguishes_empty_poll_pending_and_signal() {
        let mut table = Table::new();
        let unsubmitted = create(&mut table, false);
        let signaled = create(&mut table, true);
        let mut mem = Memory::new(&[unsubmitted, signaled], &[]);

        let mut wait = binary(2, 0, 100);
        assert_eq!(table.ioctl(WAIT, &mut wait, &mut mem, 0), Err(EINVAL));
        put_word(&mut wait, 20, WAIT_FOR_SUBMIT);
        assert_eq!(
            table.ioctl(WAIT, &mut wait, &mut mem, 0),
            Ok(Outcome::Complete)
        );
        assert_eq!(word(&wait, 24), 1);

        let mut wait = binary(2, WAIT_ALL | WAIT_FOR_SUBMIT, 100);
        assert_eq!(
            table.ioctl(WAIT_LEGACY, &mut wait[..32], &mut mem, 1),
            Ok(Outcome::Pending { deadline_ns: 100 })
        );
        assert_eq!(table.ioctl(WAIT, &mut wait, &mut mem, 100), Err(ETIME));

        let mut signal = [0; 16];
        put_wide(&mut signal, 0, HANDLES);
        put_word(&mut signal, 8, 1);
        assert_eq!(
            table.ioctl(SIGNAL, &mut signal, &mut mem, 101),
            Ok(Outcome::Complete)
        );
        assert_eq!(
            table.ioctl(WAIT, &mut wait, &mut mem, 101),
            Ok(Outcome::Complete)
        );
        assert_eq!(
            table.ioctl(RESET, &mut signal, &mut mem, 101),
            Ok(Outcome::Complete)
        );
        assert_eq!(table.ioctl(WAIT, &mut wait, &mut mem, 101), Err(ETIME));

        let mut destroy = [0; 8];
        put_word(&mut destroy, 0, unsubmitted);
        assert_eq!(
            table.ioctl(DESTROY, &mut destroy, &mut mem, 0),
            Ok(Outcome::Complete)
        );
        assert_eq!(table.ioctl(WAIT, &mut wait, &mut mem, 0), Err(ENOENT));
        assert_ne!(create(&mut table, false), unsubmitted);
    }

    #[test]
    fn timeline_wait_available_does_not_assert_completion() {
        let mut table = Table::new();
        let handle = create(&mut table, false);
        let early = Point::of(handle, 5);
        let late = Point::of(handle, 10);
        let first = table.publish_pending(&[early]).unwrap();
        let second = table.publish_pending(&[late]).unwrap();
        let mut mem = Memory::new(&[handle], &[8]);
        assert_eq!(query_value(&mut table, handle, LAST_SUBMITTED), 10);
        assert_eq!(query_value(&mut table, handle, 0), 0);

        let mut wait = timeline(1, WAIT_AVAILABLE, 0);
        assert_eq!(
            table.ioctl(TIMELINE_WAIT_LEGACY, &mut wait[..40], &mut mem, 0),
            Ok(Outcome::Complete)
        );
        let mut completion = timeline(1, 0, 50);
        assert_eq!(
            table.ioctl(TIMELINE_WAIT, &mut completion, &mut mem, 10),
            Ok(Outcome::Pending { deadline_ns: 50 })
        );
        assert_eq!(table.dependencies_ready(&[late]), Ok(false));

        table.complete(second).unwrap();
        assert_eq!(table.dependencies_ready(&[late]), Ok(false));
        table.complete(first).unwrap();
        assert_eq!(table.dependencies_ready(&[late]), Ok(true));
        assert_eq!(query_value(&mut table, handle, 0), 10);
        assert_eq!(
            table.ioctl(TIMELINE_WAIT, &mut completion, &mut mem, 50),
            Ok(Outcome::Complete)
        );
    }

    #[test]
    fn transferred_fences_survive_source_destruction_and_protect_generation() {
        let mut table = Table::new();
        let source = create(&mut table, false);
        let destination = create(&mut table, false);
        let src = Point::Binary(source);
        let dst = Point::of(destination, 17);
        let fence = table.publish_pending(&[src]).unwrap();
        let mut mem = Memory::new(&[], &[]);
        let mut transfer = transfer(src, dst, 0);
        assert_eq!(
            table.ioctl(TRANSFER, &mut transfer, &mut mem, 0),
            Ok(Outcome::Complete)
        );
        let mut destroy = [0; 8];
        put_word(&mut destroy, 0, source);
        assert_eq!(
            table.ioctl(DESTROY, &mut destroy, &mut mem, 0),
            Ok(Outcome::Complete)
        );
        assert_eq!(table.dependencies_ready(&[dst]), Ok(false));
        table.complete(fence).unwrap();
        assert_eq!(table.dependencies_ready(&[dst]), Ok(true));

        let newer = Point::of(destination, 19);
        let next = table.publish_pending(&[newer]).unwrap();
        assert_eq!(table.complete(fence), Err(ENOENT));
        assert_eq!(table.dependencies_ready(&[newer]), Ok(false));
        table.complete(next).unwrap();
        assert_eq!(query_value(&mut table, destination, 0), 19);
    }

    #[test]
    fn transfer_wait_for_submit_uses_the_original_deadline() {
        let mut table = Table::new();
        let source = Point::Binary(create(&mut table, false));
        let target = Point::Binary(create(&mut table, false));
        let mut mem = Memory::new(&[], &[]);
        let mut data = transfer(source, target, WAIT_FOR_SUBMIT);
        let deadline_ns = 40 + TRANSFER_TIMEOUT_NS;
        assert_eq!(
            table.ioctl(TRANSFER, &mut data, &mut mem, 40),
            Ok(Outcome::Pending { deadline_ns })
        );
        assert_eq!(
            table.retry_ioctl(TRANSFER, &mut data, &mut mem, deadline_ns - 1, deadline_ns),
            Ok(Outcome::Pending { deadline_ns })
        );
        assert_eq!(
            table.retry_ioctl(TRANSFER, &mut data, &mut mem, deadline_ns, deadline_ns),
            Err(ETIME)
        );
        assert_eq!(table.dependencies_ready(&[target]), Err(EINVAL));
        table.signal_completed(&[source]).unwrap();
        assert_eq!(
            table.ioctl(TRANSFER, &mut data, &mut mem, 100),
            Ok(Outcome::Complete)
        );
        assert_eq!(table.dependencies_ready(&[target]), Ok(true));
    }

    #[test]
    fn array_errors_do_not_partially_signal_and_queries_require_writable_output() {
        let mut table = Table::new();
        let handle = create(&mut table, false);
        let mut mem = Memory::new(&[handle, 0], &[5, 7]);
        let mut data = [0; 24];
        put_wide(&mut data, 0, HANDLES);
        put_wide(&mut data, 8, VALUES);
        put_word(&mut data, 16, 2);
        assert_eq!(
            table.ioctl(TIMELINE_SIGNAL, &mut data, &mut mem, 0),
            Err(ENOENT)
        );
        assert_eq!(query_value(&mut table, handle, 0), 0);
        put_word(&mut data, 16, 1);
        assert_eq!(
            table.ioctl(TIMELINE_SIGNAL, &mut data, &mut mem, 0),
            Ok(Outcome::Complete)
        );
        assert_eq!(query_value(&mut table, handle, 0), 5);
        assert_eq!(table.signal_completed(&[Point::of(handle, 4)]), Err(EINVAL));

        put_wide(&mut data, 8, REPLY);
        mem.writable = false;
        assert_eq!(table.ioctl(QUERY, &mut data, &mut mem, 0), Err(EFAULT));
        put_wide(&mut data, 0, u64::MAX - 1);
        assert_eq!(table.ioctl(QUERY, &mut data, &mut mem, 0), Err(EFAULT));
        let mut bad_wait = binary(1, WAIT_AVAILABLE, 0);
        assert_eq!(table.ioctl(WAIT, &mut bad_wait, &mut mem, 0), Err(EINVAL));
        let mut signaled = binary(1, 0, -1);
        put_wide(&mut signaled, 0, HANDLES);
        assert_eq!(
            table.ioctl(WAIT, &mut signaled, &mut mem, 1),
            Ok(Outcome::Complete)
        );
    }

    #[test]
    fn handles_outlive_growth_and_unrelated_removals() {
        let mut table = Table::new();
        let old = create(&mut table, true);
        let live = create(&mut table, false);
        let stale = create(&mut table, false);
        let p = Point::of(live, 41);
        let seed = table.publish_pending(&[p, Point::of(stale, 51)]).unwrap();
        let extra: Vec<_> = (0..1024).map(|_| create(&mut table, true)).collect();
        assert_eq!(table.counts(), (1027, 1027));
        for handle in [old, stale]
            .into_iter()
            .chain(extra.iter().step_by(2).copied())
        {
            let mut destroy = [0; 8];
            put_word(&mut destroy, 0, handle);
            table.destroy(&destroy).unwrap();
            assert_eq!(table.destroy(&destroy), Err(ENOENT));
        }
        let fresh = create(&mut table, false);
        assert!(fresh > extra[1023]);
        assert_eq!(table.counts(), (514, 1027));
        assert_eq!(table.dependencies_ready(&[p]), Ok(false));
        assert_eq!(query_value(&mut table, live, LAST_SUBMITTED), 41);
        assert_eq!(query_value(&mut table, live, 0), 0);
        table.complete(seed).unwrap();
        assert_eq!(
            table.dependencies_ready(&[p, Point::Binary(extra[1023])]),
            Ok(true)
        );
        assert_eq!(
            table.dependencies_ready(&[Point::Binary(stale)]),
            Err(ENOENT)
        );
        assert_eq!(
            table.dependencies_ready(&[Point::Binary(fresh)]),
            Err(EINVAL)
        );
        assert_eq!(query_value(&mut table, live, 0), 41);
        assert!(table.points.iter().all(Option::is_none));
    }

    #[test]
    fn preflight_uses_last_signal_for_each_handle_without_publishing_on_error() {
        let mut table = Table::new();
        let a = create(&mut table, true);
        let b = create(&mut table, false);
        let pending = table.publish_pending(&[Point::of(a, 31)]).unwrap();
        let mut batch = [
            Point::of(b, 12),
            Point::of(a, 32),
            Point::of(b, 14),
            Point::of(a, 32),
        ];
        assert_eq!(table.signal_completed(&batch), Err(EINVAL));
        assert_eq!(query_value(&mut table, a, LAST_SUBMITTED), 31);
        assert_eq!(query_value(&mut table, b, LAST_SUBMITTED), 0);
        batch[1] = Point::Binary(a);
        batch[3] = Point::of(a, 1);
        table.signal_completed(&batch).unwrap();
        assert_eq!(query_value(&mut table, a, 0), 1);
        assert_eq!(query_value(&mut table, b, 0), 14);
        table.complete(pending).unwrap();
        assert_eq!(query_value(&mut table, a, 0), 1);
    }

    #[test]
    fn exhausted_handle_space_does_not_mutate_the_table_or_output() {
        let mut table = Table::new();
        table.next_handle = u32::MAX - 1;
        let final_handle = create(&mut table, true);
        assert_eq!(final_handle, u32::MAX - 1);
        let mut data = [0; 8];
        put_word(&mut data, 0, 99);
        assert_eq!(table.create(&mut data), Err(EOVERFLOW));
        assert_eq!(word(&data, 0), 99);
        assert_eq!(table.counts(), (1, 1));
        assert_eq!(
            table.dependencies_ready(&[Point::Binary(final_handle)]),
            Ok(true)
        );
    }

    #[test]
    fn fixed_capacity_failure_keeps_prior_timeline_head() {
        let mut table = Table::new();
        let handle = create(&mut table, false);
        let seed = table.publish_pending(&[Point::of(handle, 1)]).unwrap();
        let mut entries = [Point::Binary(0); TIMELINE_POINTS];
        for (index, entry) in entries.iter_mut().enumerate() {
            *entry = Point::of(handle, index as u64 + 2);
        }
        assert_eq!(table.signal_completed(&entries), Err(ENOSPC));
        assert_eq!(query_value(&mut table, handle, LAST_SUBMITTED), 1);
        table.complete(seed).unwrap();
        assert_eq!(table.signal_completed(&entries), Ok(()));
        assert_eq!(
            query_value(&mut table, handle, 0),
            TIMELINE_POINTS as u64 + 1
        );
    }
}
