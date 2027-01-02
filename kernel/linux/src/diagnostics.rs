//! Optional CPU 0 measurements. There is no guest read interface and no
//! serial output. The host reads just this object from the private memory
//! backing of its stopped test VM. See scripts/linux_diagnostics.py.
//!
//! Each word is atomic so the panic hook on any CPU can set the fatal
//! indicator independently. All other writes are on CPU 0. We publish row
//! sequence numbers last. A VM stopped midway through a write may contain
//! one incomplete row, which the decoder must never treat as committed.
use crate::{Call, Kernel, RESUME, RETRY, State, TASKS, blocking::Operation, memory};
use core::sync::atomic::{AtomicU64, Ordering};
use keruba_linux::fd::Target;

const MAGIC: u64 = u64::from_le_bytes(*b"KRBDIAG1");
// The original layout left these six words unused. Keep the same offsets
// for the tickets and ring, and let readers recognize older records by zero.
const POOL_STAGE: usize = 39;
const INITIAL_PAIRS: [usize; 5] = [60, 61, 62, 94, 95];
const POOLS: usize = 64;
const _: () = assert!(POOLS + INITIAL_PAIRS.len() * 2 * 3 == INITIAL_PAIRS[3]);
const TICKETS: usize = 96;
const TICKET_WIDTH: usize = 8;
const LEGACY_CPUS: usize = 4;
const ACTIVE: usize = TICKETS + LEGACY_CPUS * TICKET_WIDTH;
const WIDTH: usize = 16;
const LEGACY_SLOTS: usize = 32;
const RING: usize = ACTIVE + LEGACY_SLOTS * WIDTH;
const CAPACITY: usize = 1024;
const LEGACY_WORDS: usize = RING + CAPACITY * WIDTH;
// Append Xavier's extra worker tickets after the ring to preserve every
// existing offset and the original size of non-Xavier records.
const EXTRA_ACTIVE: usize =
    LEGACY_WORDS + memory::MAX_CPUS.saturating_sub(LEGACY_CPUS) * TICKET_WIDTH;
const WORDS: usize = EXTRA_ACTIVE + TASKS.saturating_sub(LEGACY_SLOTS) * WIDTH;
const _: () = assert!(TASKS <= 64);

// Extend the record after the extra CPU tickets. Older captures use the
// same ring and ticket offsets, including eight-core 32-task captures.
fn active(slot: usize) -> usize {
    assert!(slot < TASKS);
    if slot < LEGACY_SLOTS {
        ACTIVE + WIDTH * slot
    } else {
        EXTRA_ACTIVE + WIDTH * (slot - LEGACY_SLOTS)
    }
}

const BEGIN: u64 = 1;
const WAIT: u64 = 2;
const RETURN: u64 = 3;
const RESUMED: u64 = 4;
const INTERRUPTED: u64 = 5;
const RESTART: u64 = 6;
const CANCELED: u64 = 7;
const RETRYING: u64 = 8;

type Event = [u64; WIDTH];
#[repr(transparent)]
struct Record([AtomicU64; WORDS]);

// SAFETY: The name is unique in both kernel link targets. It exposes one
// fixed-size BSS symbol to the build's layout reader, never a user mapping.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
static KERUBA_DIAGNOSTICS: Record = Record::new();
use KERUBA_DIAGNOSTICS as RECORD;

impl Record {
    const fn new() -> Self {
        Self([const { AtomicU64::new(0) }; WORDS])
    }
    fn get(&self, field: usize) -> u64 {
        self.0[field].load(Ordering::Relaxed)
    }
    fn set(&self, field: usize, value: u64) {
        self.0[field].store(value, Ordering::Relaxed);
    }
    fn add(&self, field: usize, value: u64) -> u64 {
        let n = self.get(field).saturating_add(value);
        self.set(field, n);
        n
    }
    fn peak(&self, field: usize, value: u64) -> bool {
        if self.get(field) < value {
            self.set(field, value);
            return true;
        }
        false
    }
    fn publish(&self, at: usize, words: &[u64]) {
        self.set(at, 0);
        for (offset, &value) in words.iter().enumerate().skip(1) {
            self.set(at + offset, value);
        }
        self.0[at].store(words[0], Ordering::Release);
    }
    fn event(&self, event: &mut Event) {
        let last = self.get(4);
        event[0] = last + 1;
        self.publish(RING + (last as usize % CAPACITY) * WIDTH, event);
        self.set(17, event[12]);
        self.set(5, event[0].saturating_sub(CAPACITY as u64));
        self.0[4].store(event[0], Ordering::Release);
    }
    fn slot(&self, slot: usize) -> Event {
        core::array::from_fn(|n| self.get(active(slot) + n))
    }
    fn pool(&self, pool: usize, used: usize, capacity: usize) {
        let at = POOLS + pool * 3;
        self.set(at, used as u64);
        self.peak(at + 1, used as u64);
        self.set(at + 2, capacity as u64);
    }
    fn save_initial(&self) {
        // Two 32-bit occupancy counts per word. Publish only after all ten.
        for (index, word) in INITIAL_PAIRS.into_iter().enumerate() {
            let at = POOLS + index * 6;
            let low = u32::try_from(self.get(at)).unwrap();
            let high = u32::try_from(self.get(at + 3)).unwrap();
            self.set(word, u64::from(low) | (u64::from(high) << 32));
        }
        self.0[POOL_STAGE].store(1, Ordering::Release);
    }
    fn latch(&self, at: usize, errno: i32, call: u64) {
        if self.get(at) == 0 {
            self.set(at + 1, call);
            self.set(at, errno as u64);
        }
    }
}

pub(super) fn start(cpus: usize) {
    RECORD.set(2, cpus as u64);
    RECORD.set(3, TASKS as u64);
    RECORD.set(1, 1);
    RECORD.0[0].store(MAGIC, Ordering::Release);
}

pub(super) fn panic() {
    // Independent of CPU 0, its clock, and the normal event path.
    RECORD.0[63].store(1, Ordering::Release);
}

pub(super) fn before_init(k: &Kernel<'_>) {
    sample(k, u64::MAX);
    RECORD.save_initial();
}

// All workers have returned. Preserve this live measurement through
// teardown so cleanup by shutdown cannot conceal a leaked guest resource.
pub(super) fn before_drain(k: &Kernel<'_>) {
    sample(k, u64::MAX);
    RECORD.0[POOL_STAGE].store(2, Ordering::Release);
}

pub(super) fn drained() {
    RECORD.0[POOL_STAGE].store(3, Ordering::Release);
}

pub(super) fn stopping() {
    RECORD.set(1, 2);
    RECORD.set(17, memory::nanos());
}
pub(super) fn shutdown(clean: bool) {
    RECORD.set(17, memory::nanos());
    RECORD.set(1, if clean && RECORD.get(1) != 4 { 3 } else { 4 });
}

fn decoded(call: Call) -> u64 {
    match call.operation() {
        Operation::Linux(n) => n as u64,
        #[cfg(keruba_x86)]
        Operation::Poll => u64::MAX - 1,
        #[cfg(keruba_x86)]
        Operation::Select => u64::MAX - 2,
        #[cfg(keruba_x86)]
        Operation::Pause => u64::MAX - 3,
        #[cfg(keruba_x86)]
        Operation::Other => u64::MAX,
    }
}

fn category(k: &Kernel<'_>, call: Call) -> u64 {
    match call.operation() {
        Operation::Linux(63..=71 | 286 | 287) => match k.fd_target(call.args[0] as i32) {
            Ok(Target::PipeRead(_)) => 1,
            Ok(Target::PipeWrite(_)) => 2,
            Ok(Target::Socket(_)) => 3,
            Ok(Target::Console | Target::Pty { .. }) => 4,
            Ok(Target::Event(_)) => 5,
            _ => 6,
        },
        Operation::Linux(98 | 455) => 7,
        Operation::Linux(95 | 260) => 8,
        Operation::Linux(72 | 73 | 22 | 441) => 9,
        Operation::Linux(101 | 115) => 10,
        Operation::Linux(133 | 137) => 11,
        Operation::Linux(198..=212 | 242 | 269) => 3,
        Operation::Linux(25 | 32) => 12,
        #[cfg(keruba_x86)]
        Operation::Poll | Operation::Select => 9,
        #[cfg(keruba_x86)]
        Operation::Pause => 11,
        _ => 0,
    }
}

// Kernel-owned scalars only. In particular never include user arguments,
// successful return values (which can be pointers), paths or buffer bytes.
pub(super) fn begin(k: &Kernel<'_>, call: Call, fresh: bool) -> u64 {
    let slot = k.current;
    let task = k.task();
    let now = memory::nanos();
    let mut row = RECORD.slot(slot);
    if fresh || row[0] == 0 || row[4] != task.tid as u64 {
        let id = RECORD.add(6, 1);
        row = [
            0,
            id,
            BEGIN,
            slot as u64,
            task.tid as u64,
            task.ctx().diagnostic_principal(),
            task.last_cpu as u64,
            call.num as u64,
            decoded(call),
            category(k, call),
            0,
            0,
            now,
            now,
            0,
            now,
        ];
        RECORD.event(&mut row);
    } else {
        RECORD.add(9, 1);
        row[11] += 1;
        row[2] = RETRYING;
        row[12] = now;
        row[15] = now;
    }
    RECORD.set(16, row[1]);
    RECORD.publish(active(slot), &row);
    now
}

fn sample(k: &Kernel<'_>, operation: u64) {
    if matches!(operation, 93..=95 | 220 | 221 | 260 | 281 | 435 | u64::MAX) {
        k.assert_task_ownership();
    }
    let used = k.tasks.iter().filter(|t| t.state != State::Free).count();
    let waiting = k.tasks.iter().filter(|t| t.pending.is_some()).count();
    RECORD.pool(0, used, TASKS);
    RECORD.pool(1, k.spaces.occupied(), TASKS);
    RECORD.pool(2, k.tables.occupied(), TASKS);
    if k.task().active() {
        let (used, cap) = k.fds().diagnostic_usage();
        RECORD.pool(3, used, cap);
    }
    // The description and pipe arrays are large. Sample only at calls
    // that may change descriptor or process ownership.
    if matches!(operation, 5 | 19 | 20 | 23..=26 | 55..=59 | 74 | 85 | 93 | 94
        | 198 | 199 | 202 | 212 | 220 | 221 | 242 | 279 | 281 | 424..=442 | u64::MAX)
        || RECORD.get(POOLS + 14) == 0
    {
        for (pool, (used, cap)) in k.files.diagnostic_usage().into_iter().enumerate() {
            RECORD.pool(4 + pool, used, cap);
        }
    }
    let (total, free) = k.memory.user_pool_bytes();
    RECORD.pool(6, ((total - free) / 4096) as usize, (total / 4096) as usize);
    RECORD.pool(7, waiting, TASKS);
    RECORD.pool(8, k.processes.occupied(), TASKS);
    let (used, capacity) = k.memory.diagnostic_shared_pages();
    RECORD.pool(9, used, capacity);
}

pub(super) fn finish(k: &Kernel<'_>, slot: usize, result: Result<usize, i32>, start: u64) {
    let now = memory::nanos();
    let spent = now.saturating_sub(start);
    let mut row = RECORD.slot(slot);
    row[12] = now;
    row[14] = row[14].saturating_add(spent);
    row[15] = spent;
    RECORD.add(12, spent);
    if RECORD.peak(13, spent) {
        RECORD.set(14, row[1]);
        RECORD.set(15, row[8]);
    }
    RECORD.set(16, 0);
    if result == Err(RETRY) {
        row[2] = WAIT;
        if row[11] == 0 {
            RECORD.add(8, 1);
            RECORD.event(&mut row);
        }
        RECORD.publish(active(slot), &row);
    } else {
        RECORD.add(7, 1);
        row[2] = if result == Err(RESUME) {
            RESUMED
        } else {
            RETURN
        };
        if let Err(e) = result
            && e > 0
        {
            row[10] = e as u64;
            if matches!(e, 12 | 23 | 24 | 28) {
                RECORD.add(29, 1);
                RECORD.latch(30, e, row[1]);
                if matches!(e, 23 | 24) {
                    RECORD.add(28, 1);
                }
            }
        }
        RECORD.event(&mut row);
        RECORD.set(active(slot), 0);
    }
    sample(k, row[8]);
}

// A pending call may end outside dispatch, during signal delivery or
// group teardown. Close the same call ID before the slot can be reused.
fn end_wait(slot: usize, kind: u64, errno: i32) {
    let mut row = RECORD.slot(slot);
    if row[0] == 0 || row[2] != WAIT {
        return;
    }
    row[2] = kind;
    row[10] = errno as u64;
    row[12] = memory::nanos();
    row[15] = 0;
    RECORD.event(&mut row);
    RECORD.set(active(slot), 0);
    RECORD.add(if kind == CANCELED { 11 } else { 10 }, 1);
}
pub(super) fn canceled(slot: usize) {
    end_wait(slot, CANCELED, 0);
}
pub(super) fn signal(slot: usize, errno: Option<i32>) {
    end_wait(
        slot,
        if errno.is_some() {
            INTERRUPTED
        } else {
            RESTART
        },
        errno.unwrap_or(0),
    );
}

fn ticket(cpu: usize) -> usize {
    assert!(cpu < memory::MAX_CPUS);
    if cpu < LEGACY_CPUS {
        TICKETS + cpu * TICKET_WIDTH
    } else {
        LEGACY_WORDS + (cpu - LEGACY_CPUS) * TICKET_WIDTH
    }
}

pub(super) fn issued(
    cpu: usize,
    slot: usize,
    epoch: u64,
    principal: u64,
    generation: u64,
    sent: u64,
) {
    RECORD.publish(
        ticket(cpu),
        &[epoch, slot as u64, principal, generation, sent, 0, 0, 1],
    );
    let active = RECORD.add(18, 1);
    RECORD.peak(19, active);
    RECORD.add(20, 1);
}

pub(super) fn collected(cpu: usize, sent: u64, released: u64) {
    let now = memory::nanos();
    let at = ticket(cpu);
    RECORD.set(at + 5, released);
    RECORD.set(at + 6, now);
    RECORD.set(at + 7, 0);
    RECORD.set(18, RECORD.get(18).saturating_sub(1));
    RECORD.add(21, 1);
    let elapsed = now.saturating_sub(sent);
    RECORD.add(22, elapsed);
    RECORD.peak(23, elapsed);
    let lag = now.saturating_sub(released);
    RECORD.add(58, lag);
    RECORD.peak(59, lag);
}
pub(super) fn idle_wait(start: u64) {
    RECORD.add(27, memory::nanos().saturating_sub(start));
}
pub(super) fn waited(start: u64) {
    let delay = memory::nanos().saturating_sub(start);
    RECORD.add(24, 1);
    RECORD.add(25, delay);
    RECORD.peak(26, delay);
}

#[cfg(keruba_file_alias)]
pub(super) fn deferred(error: i32) {
    if RECORD.get(32) == 0 {
        RECORD.set(34, memory::nanos());
        RECORD.latch(32, error, RECORD.get(16));
    }
    RECORD.add(35, 1);
}
#[cfg(any(feature = "disk", keruba_network))]
pub(super) fn timeout() {
    RECORD.add(36, 1);
}
#[cfg(feature = "disk")]
pub(super) fn device_begin(op: usize) -> u64 {
    let now = memory::nanos();
    RECORD.set(37, op as u64 + 1);
    RECORD.set(38, now);
    now
}
#[cfg(feature = "disk")]
pub(super) fn device_end(op: usize, bytes: usize, start: u64, result: Result<(), i32>) {
    let elapsed = memory::nanos().saturating_sub(start);
    RECORD.set(37, 0);
    let at = 40 + 6 * op;
    RECORD.add(at, 1);
    RECORD.add(at + 1, elapsed);
    RECORD.peak(at + 2, elapsed);
    RECORD.add(at + 3, bytes as u64);
    if let Err(errno) = result {
        RECORD.add(at + 4, 1);
        RECORD.set(at + 5, errno as u64);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn active_rows_cannot_overlap_tickets_or_history() {
        let r = Record::new();
        for slot in 0..TASKS {
            r.publish(active(slot), &[1 + slot as u64; WIDTH]);
        }
        for cpu in 0..memory::MAX_CPUS {
            r.publish(ticket(cpu), &[100; TICKET_WIDTH]);
        }
        for word in RING..LEGACY_WORDS {
            r.set(word, 101);
        }
        for slot in 0..TASKS {
            assert_eq!(r.slot(slot), [1 + slot as u64; WIDTH]);
        }
    }

    #[test]
    fn initial_occupancy_survives_later_samples_and_leaves_tickets_intact() {
        let r = Record::new();
        r.set(63, 7);
        r.set(TICKETS, 9);
        for i in 0..10 {
            r.pool(i, 65536 + i, 100000);
        }
        r.save_initial();
        for i in 0..10 {
            r.pool(i, 0, 100000);
            let packed = r.get(INITIAL_PAIRS[i / 2]);
            assert_eq!((packed >> (32 * (i % 2))) as u32, 65536 + i as u32);
        }
        assert_eq!((r.get(63), r.get(TICKETS), r.get(POOL_STAGE)), (7, 9, 1));
    }

    #[test]
    fn wrap_preserves_committed_order_and_latches_first_failure() {
        let record = Record::new();
        record.latch(30, 24, 123);
        record.latch(30, 12, 124);
        assert_eq!((record.get(30), record.get(31)), (24, 123));
        for i in 0..CAPACITY + 5 {
            let mut row = [0; WIDTH];
            row[1] = 10 + i as u64;
            record.event(&mut row);
        }
        assert_eq!(record.get(5), 5);
        for i in 0..CAPACITY {
            let n = RING + (i + 5) % CAPACITY * WIDTH;
            assert_eq!(
                (record.get(n), record.get(n + 1)),
                (i as u64 + 6, i as u64 + 15)
            );
        }
        record.pool(0, 4, 16);
        record.pool(0, 1, 16);
        assert_eq!((record.get(64), record.get(65), record.get(66)), (1, 4, 16));
    }
}
