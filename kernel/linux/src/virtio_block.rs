//! One in-flight request on the trusted QEMU block device. Offsets and
//! lengths are in 512-byte sectors. Bounded requests use private bounce
//! buffers, and callers receive read data only after a successful completion.
//! An error in a multi-request operation may follow earlier completed chunks.
//! A successful flush commits preceding writes under the negotiated device
//! contract. Clearing the live state or losing a completion stops submission
//! for the rest of the boot. Reset is bounded and never releases DMA storage.

use super::{Descriptor, EIO, EOPNOTSUPP, Page, Rings, SplitQueue};
#[cfg(not(test))]
use super::{Device, ENODEV, IRQ_CONFIG, Reg, barrier, deadline, transport, wait_step};
use core::ptr::{addr_of_mut, read_volatile, write_volatile};

#[path = "virtio_block_range.rs"]
mod range;
use range::{
    EINVAL, SECTOR_SIZE, check_range, checked_capacity, take_chunk, transfer_limit, valid_data_len,
};

const QUEUE: u32 = 0;
const HEADER_SIZE: usize = 16;
const STATUS_UNSET: u8 = 0xff;
const SERVER_ROOT: bool = cfg!(feature = "server-root");
const BOUNCE_BYTES: usize = transfer_limit(SERVER_ROOT);
#[cfg(not(test))]
const EBUSY: i32 = 16;
#[cfg(not(test))]
const EROFS: i32 = 30;

#[cfg(not(test))]
const F_RO: u32 = 1 << 5;
#[cfg(not(test))]
const F_BLK_SIZE: u32 = 1 << 6;
#[cfg(not(test))]
const F_FLUSH: u32 = 1 << 9;

#[derive(Clone, Copy)]
#[repr(u32)]
enum Operation {
    Read = 0,
    Write = 1,
    Flush = 4,
}

/// The first unanswered request. No payload, address or queue reference
/// survives in the report. Reset cannot clear it or re-enable the device.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct BlockTimeout {
    pub(crate) operation: &'static str,
    pub(crate) sector: u64,
    pub(crate) bytes: usize,
    pub(crate) elapsed_ns: u64,
    pub(crate) allowance_ns: u64,
}

impl core::fmt::Display for BlockTimeout {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(
            f,
            "Keruba block timeout op={} sector={} bytes={} elapsed_ns={} allowance_ns={}",
            self.operation, self.sector, self.bytes, self.elapsed_ns, self.allowance_ns
        )
    }
}

impl Operation {
    fn allowance(self) -> u64 {
        // Flush may have to make an entire newly populated disk durable.
        // The first barrier on a 2 GiB raw HDD image can take several
        // seconds. Keep transfers, configuration and reset on short waits.
        match self {
            Self::Flush => 30_000_000_000,
            Self::Read | Self::Write => super::WAIT_NS,
        }
    }

    fn deadline(self, now: u64) -> u64 {
        now.saturating_add(self.allowance())
    }

    fn timeout(self, sector: u64, bytes: usize, start: u64, end: u64) -> BlockTimeout {
        BlockTimeout {
            operation: match self {
                Self::Read => "read",
                Self::Write => "write",
                Self::Flush => "flush",
            },
            sector,
            bytes,
            elapsed_ns: end.saturating_sub(start),
            allowance_ns: self.allowance(),
        }
    }
}

#[repr(C)]
struct Header {
    kind: u32,
    reserved: u32,
    sector: u64,
}

#[repr(C)]
struct Request {
    header: Header,
    status: u8,
}

#[repr(C)]
struct Pinned {
    rings: Rings,
    request: Page<Request>,
    data: Page<[u8; BOUNCE_BYTES]>,
}

impl Pinned {
    const ZERO: Self = Self {
        rings: Rings::ZERO,
        request: Page {
            value: Request {
                header: Header {
                    kind: 0,
                    reserved: 0,
                    sector: 0,
                },
                status: 0,
            },
        },
        data: Page {
            value: [0; BOUNCE_BYTES],
        },
    };
}

const _: () = {
    assert!(core::mem::size_of::<Header>() == HEADER_SIZE);
    assert!(core::mem::offset_of!(Header, sector) == 8);
    assert!(core::mem::offset_of!(Request, status) == HEADER_SIZE);
    assert!(core::mem::size_of::<Pinned>() == 4 * 4096 + BOUNCE_BYTES);
};

#[cfg(not(test))]
static mut BLOCK_QUEUE: Pinned = Pinned::ZERO;
#[cfg(not(test))]
static mut CLAIMED: bool = false;

struct BlockQueue {
    pins: *mut Pinned,
    ring: SplitQueue,
}

#[derive(Debug, PartialEq, Eq)]
enum Completion {
    Success,
    IoError,
    Unsupported,
}

impl Completion {
    fn result(self) -> Result<(), i32> {
        match self {
            Self::Success => Ok(()),
            Self::IoError => Err(EIO),
            Self::Unsupported => Err(EOPNOTSUPP),
        }
    }
}

impl BlockQueue {
    /// The caller supplies exclusive pins for the lifetime of the queue.
    unsafe fn new(pins: *mut Pinned) -> Self {
        // SAFETY: the ring pages are within the exclusive allocation.
        let ring = unsafe { SplitQueue::new(addr_of_mut!((*pins).rings), QUEUE) };
        Self { pins, ring }
    }

    fn data(&self) -> *mut u8 {
        // SAFETY: new received a live pin and returns only a bounded raw pointer.
        unsafe { addr_of_mut!((*self.pins).data.value).cast() }
    }

    fn post(&mut self, operation: Operation, sector: u64, len: usize) -> Result<(), i32> {
        match operation {
            Operation::Flush if sector == 0 && len == 0 => (),
            Operation::Read | Operation::Write if valid_data_len(len, SERVER_ROOT) => (),
            _ => return Err(EINVAL),
        }
        let (head, index) = self.ring.reserve(1)?;
        // SAFETY: the reservation excludes any outstanding device access to
        // these pins. The header and status have distinct byte extents.
        let (header, status) = unsafe {
            let request = addr_of_mut!((*self.pins).request.value);
            let header = addr_of_mut!((*request).header);
            let status = addr_of_mut!((*request).status);
            write_volatile(
                header,
                Header {
                    kind: (operation as u32).to_le(),
                    reserved: 0,
                    sector: sector.to_le(),
                },
            );
            write_volatile(status, STATUS_UNSET);
            (
                Descriptor::new(header, HEADER_SIZE, false),
                Descriptor::new(status, 1, true),
            )
        };
        match operation {
            Operation::Flush => self.ring.publish(head, index, &[header, status]),
            Operation::Read | Operation::Write => {
                let data = Descriptor::new(self.data(), len, matches!(operation, Operation::Read));
                self.ring.publish(head, index, &[header, data, status]);
            }
        }
        Ok(())
    }

    fn complete(&mut self, operation: Operation, len: usize) -> Result<Option<Completion>, i32> {
        let Some((_, written)) = self.ring.complete()? else {
            return Ok(None);
        };
        // The pinned QEMU profile reports the entire writable extent even
        // when the request ends with a device error status.
        let expected = if matches!(operation, Operation::Read) {
            len + 1
        } else {
            1
        };
        if written != expected {
            return Err(EIO);
        }
        // SAFETY: the matching used entry and DMA barrier precede this
        // volatile read, and the used length includes the status byte.
        let status = unsafe { read_volatile(addr_of_mut!((*self.pins).request.value.status)) };
        match status {
            0 => Ok(Some(Completion::Success)),
            1 => Ok(Some(Completion::IoError)),
            2 => Ok(Some(Completion::Unsupported)),
            _ => Err(EIO),
        }
    }
}

#[cfg(not(test))]
enum Transfer<'a> {
    Read(&'a mut [u8]),
    Write(&'a [u8]),
    Flush,
}

#[cfg(not(test))]
pub(crate) struct Block {
    device: Device,
    queue: BlockQueue,
    capacity: u64,
    generation: u32,
    features: u32,
    timeout: Option<BlockTimeout>,
}

#[cfg(not(test))]
impl Block {
    pub(crate) fn sectors(&self) -> u64 {
        self.capacity
    }

    pub(crate) fn is_read_only(&self) -> bool {
        self.features & F_RO != 0
    }

    pub(crate) fn read(&mut self, sector: u64, dst: &mut [u8]) -> Result<(), i32> {
        let mut range = check_range(self.capacity, sector, dst.len())?;
        self.check_ready()?;
        for chunk in dst.chunks_mut(BOUNCE_BYTES) {
            let (sector, rest) = take_chunk(range, chunk.len(), SERVER_ROOT)?;
            self.request(sector, Transfer::Read(chunk))?;
            range = rest;
        }
        Ok(())
    }

    pub(crate) fn write(&mut self, sector: u64, src: &[u8]) -> Result<(), i32> {
        if self.is_read_only() {
            return Err(EROFS);
        }
        let mut range = check_range(self.capacity, sector, src.len())?;
        self.check_ready()?;
        for chunk in src.chunks(BOUNCE_BYTES) {
            let (sector, rest) = take_chunk(range, chunk.len(), SERVER_ROOT)?;
            self.request(sector, Transfer::Write(chunk))?;
            range = rest;
        }
        Ok(())
    }

    pub(crate) fn flush(&mut self) -> Result<(), i32> {
        if self.features & F_FLUSH == 0 {
            // Initialization only admits a missing flush feature with F_RO.
            return self.check_ready();
        }
        self.request(0, Transfer::Flush)
    }

    pub(crate) fn timeout(&self) -> Option<BlockTimeout> {
        self.timeout
    }

    pub(crate) fn stop(&mut self) {
        if self.device.enabled {
            // A reset failure leaves the still-reserved pins alone and an
            // unusable device handle. DMA storage can never be handed back.
            let _ = self.device.reset(&[QUEUE]);
        }
    }

    pub(crate) fn check_ready(&mut self) -> Result<(), i32> {
        self.check_live().inspect_err(|_| self.stop())
    }

    fn check_live(&self) -> Result<(), i32> {
        self.device.check_live()?;
        // The supported disk geometry is fixed for the boot.
        if self.device.read(Reg::InterruptStatus) & IRQ_CONFIG != 0
            || self.device.read(Reg::ConfigGeneration) != self.generation
        {
            return Err(EIO);
        }
        Ok(())
    }

    fn request(&mut self, sector: u64, transfer: Transfer<'_>) -> Result<(), i32> {
        #[cfg(feature = "diagnostics")]
        let (op, bytes) = match &transfer {
            Transfer::Read(data) => (0, data.len()),
            Transfer::Write(data) => (1, data.len()),
            Transfer::Flush => (2, 0),
        };
        #[cfg(feature = "diagnostics")]
        let start = crate::diagnostics::device_begin(op);
        let result = match self.perform(sector, transfer) {
            Ok(completion) => completion.result(),
            Err(error) => {
                self.stop();
                Err(error)
            }
        };
        #[cfg(feature = "diagnostics")]
        crate::diagnostics::device_end(op, bytes, start, result);
        result
    }

    fn perform(&mut self, sector: u64, transfer: Transfer<'_>) -> Result<Completion, i32> {
        self.check_live()?;
        let (operation, len) = match &transfer {
            Transfer::Read(dst) => (Operation::Read, dst.len()),
            Transfer::Write(src) => {
                // SAFETY: the previous request completed, and Block::write
                // bounds each chunk to the bounce buffer.
                unsafe { super::write_bytes(self.queue.data(), src) };
                (Operation::Write, src.len())
            }
            Transfer::Flush => (Operation::Flush, 0),
        };
        self.queue.post(operation, sector, len)?;
        self.device.notify(QUEUE);
        let started = crate::memory::nanos();
        let limit = operation.deadline(started);
        loop {
            self.check_live()?;
            if let Some(completion) = self.queue.complete(operation, len)? {
                self.check_live()?;
                self.device.ack_used();
                if completion == Completion::Success
                    && let Transfer::Read(dst) = transfer
                {
                    // SAFETY: the matching completion returned the entire
                    // posted extent, and the next request has yet to start.
                    unsafe { super::read_bytes(self.queue.data(), dst) };
                }
                return Ok(completion);
            }
            if let Err(error) = wait_step(limit) {
                if error == super::ETIMEDOUT {
                    self.timeout.get_or_insert(operation.timeout(
                        sector,
                        len,
                        started,
                        crate::memory::nanos(),
                    ));
                }
                return Err(error);
            }
        }
    }
}

#[cfg(not(test))]
impl Drop for Block {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(not(test))]
fn geometry(device: &Device, features: u32) -> Result<(u64, u32), i32> {
    let limit = deadline();
    loop {
        device.check_live()?;
        let generation = device.read(Reg::ConfigGeneration);
        let lo = device.transport.config_word(0)?;
        let hi = device.transport.config_word(4)?;
        let sector_size = if features & F_BLK_SIZE != 0 {
            device.transport.config_word(20)? as usize
        } else {
            SECTOR_SIZE
        };
        barrier();
        if device.read(Reg::ConfigGeneration) == generation {
            let capacity = checked_capacity(lo, hi, sector_size).ok_or(EOPNOTSUPP)?;
            if device.read(Reg::InterruptStatus) & IRQ_CONFIG != 0 {
                return Err(EIO);
            }
            return Ok((capacity, generation));
        }
        wait_step(limit)?;
    }
}

/// Claim the admitted block device once. A writable device must offer flush.
///
/// # Safety
///
/// Call from CPU 0 after installing the privileged transport mapping and
/// before starting any AP or EL0 context. The launcher must provide the
/// fixed QEMU topology, coherent guest-physical DMA, and a fixed backing disk.
/// Only CPU 0 may service the returned handle, including during shutdown.
#[cfg(not(test))]
pub(crate) unsafe fn claim_block() -> Result<Block, i32> {
    let claimed = addr_of_mut!(CLAIMED);
    // SAFETY: only the boot entry uses the claim flag and the queue can
    // never acquire a second owner, even if initialization fails.
    unsafe {
        if read_volatile(claimed) {
            return Err(EBUSY);
        }
        write_volatile(claimed, true);
    }
    let mut device = Device::open(transport::discover()?.block.ok_or(ENODEV)?)?;
    // SAFETY: the successful claim owns the private static DMA pin.
    let queue = unsafe { BlockQueue::new(addr_of_mut!(BLOCK_QUEUE)) };
    let initialized = (|| {
        let features = device.configure(0, F_RO | F_BLK_SIZE | F_FLUSH, &[QUEUE])?;
        if features & (F_RO | F_FLUSH) == 0 {
            return Err(EOPNOTSUPP);
        }
        device.setup_queue(&queue.ring)?;
        device.enable()?;
        let (capacity, generation) = geometry(&device, features)?;
        Ok((capacity, generation, features))
    })();
    match initialized {
        Ok((capacity, generation, features)) => Ok(Block {
            device,
            queue,
            capacity,
            generation,
            features,
            timeout: None,
        }),
        Err(error) => {
            let _ = device.reset(&[QUEUE]);
            Err(error)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{QUEUE_SIZE, UsedElem, read_bytes, write_bytes};
    use super::range::{BASE_TRANSFER, SERVER_TRANSFER};
    use super::*;

    /// The test owns inert DMA memory and models a device setting the status,
    /// used element, then used index.
    unsafe fn used(pins: *mut Pinned, slot: usize, id: u32, len: u32, status: u8) {
        // SAFETY: the caller owns the single inert test allocation and slot.
        unsafe {
            write_volatile(addr_of_mut!((*pins).request.value.status), status);
            write_volatile(
                addr_of_mut!((*pins).rings.used.value.ring[slot]),
                UsedElem {
                    id: id.to_le(),
                    len: len.to_le(),
                },
            );
        }
    }

    #[test]
    fn durability_barrier_has_a_separate_bounded_wait() {
        for op in [Operation::Read, Operation::Write] {
            assert_eq!(op.deadline(10), 10 + super::super::WAIT_NS);
        }
        assert_eq!(Operation::Flush.deadline(10), 30_000_000_010);
        for op in [Operation::Read, Operation::Write, Operation::Flush] {
            assert_eq!(op.deadline(u64::MAX - 1), u64::MAX);
        }
    }

    #[test]
    fn report_records_the_unanswered_chunk_and_its_own_deadline() {
        for (op, name, sector, len, limit) in [
            (Operation::Read, "read", 8, 4096, 2_000_000_000),
            (Operation::Write, "write", 257, 512, 2_000_000_000),
            (Operation::Flush, "flush", 0, 0, 30_000_000_000),
        ] {
            let timeout = op.timeout(sector, len, 700, op.deadline(700) + 9);
            assert_eq!(timeout.allowance_ns, limit);
            assert_eq!(timeout.elapsed_ns, limit + 9);
            assert_eq!(
                format!("{timeout}"),
                format!(
                    "Keruba block timeout op={name} sector={sector} bytes={len} elapsed_ns={} allowance_ns={limit}",
                    limit + 9
                )
            );
        }
    }

    #[test]
    fn read_write_and_flush_publish_exact_dma_extents() {
        let mut pins = Pinned::ZERO;
        let ptr = &raw mut pins;
        // SAFETY: there is no hardware, and the test uses raw pointers to
        // set the bytes a device would write before posting its completion.
        unsafe {
            let mut queue = BlockQueue::new(ptr);
            let request = addr_of_mut!((*ptr).request.value);
            let header = addr_of_mut!((*request).header);
            let status_addr = addr_of_mut!((*request).status).addr() as u64;
            let descriptors = addr_of_mut!((*ptr).rings.desc.value).cast::<Descriptor>();
            let desc = |slot| read_volatile(descriptors.add(slot));
            let sector = 0x1_2345_6789;
            queue.post(Operation::Read, sector, BASE_TRANSFER).unwrap();
            assert_eq!(u32::from_le(read_volatile(addr_of_mut!((*header).kind))), 0);
            assert_eq!(
                u64::from_le(read_volatile(addr_of_mut!((*header).sector))),
                sector
            );
            assert_eq!(read_volatile(addr_of_mut!((*header).reserved)), 0);
            assert_eq!(read_volatile(addr_of_mut!((*request).status)), STATUS_UNSET);
            assert_eq!(u64::from_le(desc(0).address), header.addr() as u64);
            assert_eq!(u32::from_le(desc(0).len), 16);
            assert_eq!(u16::from_le(desc(0).flags), 1);
            assert_eq!(u16::from_le(desc(0).next), 1);
            assert_eq!(u64::from_le(desc(1).address), queue.data().addr() as u64);
            assert_eq!(u32::from_le(desc(1).len), 4096);
            assert_eq!(u16::from_le(desc(1).flags), 3);
            assert_eq!(u16::from_le(desc(1).next), 2);
            assert_eq!(u64::from_le(desc(2).address), status_addr);
            assert_eq!(u32::from_le(desc(2).len), 1);
            assert_eq!(u16::from_le(desc(2).flags), 2);
            assert_eq!(u16::from_le(desc(2).next), 0);
            assert_eq!(queue.post(Operation::Flush, 0, 0), Err(EIO));
            write_bytes(queue.data(), &[0x4b; BASE_TRANSFER]);
            used(ptr, 0, 0, 4097, 0);
            assert_eq!(queue.complete(Operation::Read, BASE_TRANSFER), Ok(None));
            let used_index = addr_of_mut!((*ptr).rings.used.value.index);
            write_volatile(used_index, 1u16.to_le());
            assert_eq!(
                queue.complete(Operation::Read, BASE_TRANSFER),
                Ok(Some(Completion::Success))
            );
            let mut read = [0; BASE_TRANSFER];
            read_bytes(queue.data(), &mut read);
            assert_eq!(read, [0x4b; BASE_TRANSFER]);

            write_bytes(queue.data(), &[0x72; SECTOR_SIZE]);
            queue.post(Operation::Write, sector, SECTOR_SIZE).unwrap();
            assert_eq!(u32::from_le(read_volatile(addr_of_mut!((*header).kind))), 1);
            assert_eq!(
                u64::from_le(read_volatile(addr_of_mut!((*header).sector))),
                sector
            );
            assert_eq!(u32::from_le(desc(2).len), 512);
            assert_eq!(u16::from_le(desc(2).flags), 1);
            assert_eq!(u16::from_le(desc(2).next), 3);
            assert_eq!(u64::from_le(desc(3).address), status_addr);
            read_bytes(queue.data(), &mut read[..SECTOR_SIZE]);
            assert_eq!(&read[..SECTOR_SIZE], &[0x72; SECTOR_SIZE]);
            used(ptr, 1, 1, 1, 0);
            write_volatile(used_index, 2u16.to_le());
            assert_eq!(
                queue.complete(Operation::Write, SECTOR_SIZE),
                Ok(Some(Completion::Success))
            );

            queue.post(Operation::Flush, 0, 0).unwrap();
            assert_eq!(u32::from_le(read_volatile(addr_of_mut!((*header).kind))), 4);
            assert_eq!(read_volatile(addr_of_mut!((*header).sector)), 0);
            assert_eq!(u16::from_le(desc(2).next), 3);
            assert_eq!(u64::from_le(desc(3).address), status_addr);
            assert_eq!(u16::from_le(desc(3).flags), 2);
            assert_eq!(u16::from_le(desc(3).next), 0);
            assert_eq!(
                u16::from_le(read_volatile(addr_of_mut!((*ptr).rings.avail.value.index))),
                3
            );
            used(ptr, 2, 2, 1, 0);
            write_volatile(used_index, 3u16.to_le());
            assert_eq!(
                queue.complete(Operation::Flush, 0),
                Ok(Some(Completion::Success))
            );
            assert_eq!(queue.complete(Operation::Flush, 0), Ok(None));
        }
    }

    #[test]
    fn a_chain_and_its_completion_can_cross_the_ring_and_index_boundaries() {
        let mut pins = Pinned::ZERO;
        let ptr = &raw mut pins;
        // SAFETY: the only ring mutations outside the queue are synthetic
        // device writes in this thread, between driver calls.
        unsafe {
            let mut queue = BlockQueue::new(ptr);
            queue.ring.cursor = super::super::Cursor::empty_at(u64::from(u16::MAX));
            let used_index = addr_of_mut!((*ptr).rings.used.value.index);
            write_volatile(used_index, u16::MAX.to_le());
            queue.post(Operation::Read, 0, SECTOR_SIZE).unwrap();
            let head = QUEUE_SIZE - 1;
            let rings = addr_of_mut!((*ptr).rings);
            assert_eq!(read_volatile(addr_of_mut!((*rings).avail.value.index)), 0);
            assert_eq!(
                u16::from_le(read_volatile(addr_of_mut!((*rings).avail.value.ring[head]))),
                head as u16
            );
            assert_eq!(
                read_volatile(addr_of_mut!((*rings).desc.value[head].next)),
                0
            );
            assert_eq!(
                u16::from_le(read_volatile(addr_of_mut!((*rings).desc.value[0].next))),
                1
            );
            assert_eq!(queue.complete(Operation::Read, SECTOR_SIZE), Ok(None));
            used(ptr, head, head as u32, 513, 0);
            write_volatile(used_index, 0);
            assert_eq!(
                queue.complete(Operation::Read, SECTOR_SIZE),
                Ok(Some(Completion::Success))
            );
        }
    }

    #[test]
    fn completions_require_exact_index_identity_extent_and_status() {
        for (operation, requested, written) in [
            (Operation::Read, SECTOR_SIZE, 513),
            (Operation::Write, BOUNCE_BYTES, 1),
        ] {
            for (index, head, len, status, expected) in [
                (2, 0, written, 0, Err(EIO)),
                (1, 1, written, 0, Err(EIO)),
                (1, 0, written - 1, 0, Err(EIO)),
                (1, 0, written + 1, 0, Err(EIO)),
                (1, 0, written, STATUS_UNSET, Err(EIO)),
                (1, 0, written, 1, Ok(Some(Completion::IoError))),
                (1, 0, written, 2, Ok(Some(Completion::Unsupported))),
            ] {
                let mut pins = Pinned::ZERO;
                let ptr = &raw mut pins;
                // SAFETY: each case starts with its own inert ring and supplies
                // a model device's used element and index.
                unsafe {
                    let mut queue = BlockQueue::new(ptr);
                    queue.post(operation, 0, requested).unwrap();
                    used(ptr, 0, head, len, status);
                    write_volatile(
                        addr_of_mut!((*ptr).rings.used.value.index),
                        u16::to_le(index),
                    );
                    assert_eq!(queue.complete(operation, requested), expected);
                }
            }
        }
        assert_eq!(Completion::Success.result(), Ok(()));
        assert_eq!(Completion::IoError.result(), Err(EIO));
        assert_eq!(Completion::Unsupported.result(), Err(EOPNOTSUPP));
    }

    #[test]
    fn capacity_validation_covers_the_entire_transfer() {
        let check = |capacity, sector, len| check_range(capacity, sector, len).map(|_| ());
        assert_eq!(check(32, 16, 8192), Ok(()));
        assert_eq!(check(32, 17, 8192), Err(EINVAL));
        assert_eq!(check(32, 32, 0), Ok(()));
        assert_eq!(check(32, 33, 0), Err(EINVAL));
        assert_eq!(check(32, 0, 513), Err(EINVAL));
        assert_eq!(check(u64::MAX, u64::MAX, 512), Err(EINVAL));
    }

    #[test]
    fn validated_chunks_advance_to_the_exact_capacity_without_wrapping() {
        for (server_root, limit) in [(false, BASE_TRANSFER), (true, SERVER_TRANSFER)] {
            let capacity = u64::MAX;
            let first = capacity - (limit / SECTOR_SIZE) as u64 - 2;
            let range = check_range(capacity, first, limit + 2 * SECTOR_SIZE).unwrap();
            let take = |range, len| take_chunk(range, len, server_root);
            assert_eq!(take(range, 0).map(|_| ()), Err(EINVAL));
            assert_eq!(take(range, limit + SECTOR_SIZE).map(|_| ()), Err(EINVAL));
            let (sector, range) = take(range, limit).unwrap();
            assert_eq!(sector, first);
            assert_eq!(take(range, 3 * SECTOR_SIZE).map(|_| ()), Err(EINVAL));
            let (sector, range) = take(range, 2 * SECTOR_SIZE).unwrap();
            assert_eq!(sector, capacity - 2);
            assert_eq!(take(range, SECTOR_SIZE).map(|_| ()), Err(EINVAL));
        }
    }

    #[test]
    fn both_directions_accept_the_exact_profile_bound_and_reject_oversized_requests() {
        let limit = if cfg!(feature = "server-root") {
            65_536
        } else {
            4096
        };
        assert_eq!(BOUNCE_BYTES, limit);
        for (operation, flags, written) in [
            (Operation::Read, 3, limit as u32 + 1),
            (Operation::Write, 1, 1),
        ] {
            let mut pins = Pinned::ZERO;
            let ptr = &raw mut pins;
            // SAFETY: the test owns the inert pins and supplies the completion.
            unsafe {
                let mut queue = BlockQueue::new(ptr);
                for invalid in [0, limit - 1, limit + SECTOR_SIZE] {
                    assert_eq!(queue.post(operation, 0, invalid), Err(EINVAL));
                }
                queue.post(operation, 0, limit).unwrap();
                let descriptors = addr_of_mut!((*ptr).rings.desc.value).cast::<Descriptor>();
                let data = read_volatile(descriptors.add(1));
                assert_eq!(u64::from_le(data.address), queue.data().addr() as u64);
                assert_eq!(u32::from_le(data.len) as usize, limit);
                assert_eq!(u16::from_le(data.flags), flags);
                used(ptr, 0, 0, written, 0);
                write_volatile(addr_of_mut!((*ptr).rings.used.value.index), 1u16.to_le());
                assert_eq!(
                    queue.complete(operation, limit),
                    Ok(Some(Completion::Success))
                );
            }
        }
    }

    #[test]
    fn configuration_reconstructs_both_capacity_words_and_requires_512_byte_sectors() {
        assert_eq!(
            checked_capacity(0x89ab_cdef, 0x0123_4567, 512),
            Some(0x0123_4567_89ab_cdef)
        );
        assert_eq!(checked_capacity(u32::MAX, u32::MAX, 512), Some(u64::MAX));
        assert_eq!(checked_capacity(0, 1, 512), Some(1 << 32));
        assert_eq!(checked_capacity(0, 0, 512), None);
        assert_eq!(checked_capacity(1, 0, 4096), None);
    }
}
