//! Jetson Linux R32.6.1 LP64 GPU channel and TSG ioctl codec.
//!
//! The runtime owns GPU objects, memory, queue limits, scheduling, fences
//! and event delivery. It must check that every push span is backed by the
//! submitting channel's address space before issuing it.
//!
//! NVIDIA's public UAPI, Linux dispatch and Volta GPFIFO layout
//! https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/include/uapi/linux/nvgpu.h
//! https://github.com/OE4T/linux-nvgpu/tree/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/os/linux
//! https://github.com/NVIDIA/open-gpu-doc/blob/master/classes/host/clc36f.h

use super::address_space::VA_END;
use crate::nouveau::syncobj::UserMemory;

const EFAULT: i32 = 14;
const EINVAL: i32 = 22;
const ENOTTY: i32 = 25;
const EOPNOTSUPP: i32 = 95;

pub const MAX: usize = 80;
pub const NOTIFICATION_BYTES: u64 = 16;

/// The GV11B RAM USERD channel record is 512 bytes with 512-byte base alignment.
/// https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/include/nvgpu/hw/gv11b/hw_ram_gv11b.h
pub const USERD_BYTES: usize = 512;
pub const USERD_GP_GET: usize = 0x88;
pub const USERD_GP_PUT: usize = 0x8c;
/// Volta GPFIFO records and their documented base alignment are eight bytes.
/// https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/include/nvgpu/hw/gv11b/hw_pbdma_gv11b.h
pub const GPFIFO_ENTRY_BYTES: usize = 8;

const QUEUE_DETERMINISTIC: u32 = 1 << 1;
const QUEUE_USERMODE: u32 = 1 << 3;

const fn code(direction: u32, class: u8, number: u32, bytes: u32) -> u32 {
    direction << 30 | bytes << 16 | (class as u32) << 8 | number
}

pub const OPEN_TSG: u32 = code(3, b'G', 0x09, 8);
pub const OPEN_CHANNEL: u32 = code(3, b'G', 0x0b, 4);
pub const SET_DETERMINISTIC_OPTS: u32 = code(3, b'G', 0x28, 16);
pub const TSG_BIND_CHANNEL: u32 = code(1, b'T', 0x01, 4);
pub const TSG_UNBIND_CHANNEL: u32 = code(1, b'T', 0x02, 4);
pub const TSG_EVENT_ID_CTRL: u32 = code(3, b'T', 0x07, 16);
pub const TSG_SET_TIMESLICE: u32 = code(1, b'T', 0x09, 8);
pub const TSG_GET_TIMESLICE: u32 = code(2, b'T', 0x0a, 8);
pub const TSG_BIND_CHANNEL_EX: u32 = code(3, b'T', 0x0b, 24);
pub const SUBMIT_GPFIFO: u32 = code(3, b'H', 0x6b, 24);
pub const ALLOC_OBJ_CTX: u32 = code(3, b'H', 0x6c, 16);
pub const SET_ERROR_NOTIFIER: u32 = code(3, b'H', 0x6f, 24);
pub const CHANNEL_WDT: u32 = code(1, b'H', 0x77, 8);
pub const SET_PREEMPTION_MODE: u32 = code(1, b'H', 0x7a, 8);
pub const ALLOC_GPFIFO_EX: u32 = code(1, b'H', 0x7b, 32);
pub const GET_USER_SYNCPOINT: u32 = code(2, b'H', 0x7e, 16);
pub const SETUP_BIND: u32 = code(3, b'H', 0x80, MAX as u32);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Endpoint {
    Control,
    Tsg,
    Channel,
}

/// Exact inline input and output lengths. Write-only calls have no copyout.
pub fn sizes(endpoint: Endpoint, request: u32) -> Result<(usize, usize), i32> {
    use Endpoint::*;
    match (endpoint, request) {
        (Control, OPEN_TSG) => Ok((8, 8)),
        (Control, OPEN_CHANNEL) => Ok((4, 4)),
        (Control, SET_DETERMINISTIC_OPTS) | (Tsg, TSG_EVENT_ID_CTRL) | (Channel, ALLOC_OBJ_CTX) => {
            Ok((16, 16))
        }
        (Tsg, TSG_BIND_CHANNEL | TSG_UNBIND_CHANNEL) => Ok((4, 0)),
        (Tsg, TSG_GET_TIMESLICE) => Ok((0, 8)),
        (Tsg, TSG_SET_TIMESLICE) | (Channel, CHANNEL_WDT | SET_PREEMPTION_MODE) => Ok((8, 0)),
        (Tsg, TSG_BIND_CHANNEL_EX) | (Channel, SUBMIT_GPFIFO | SET_ERROR_NOTIFIER) => Ok((24, 24)),
        (Channel, ALLOC_GPFIFO_EX) => Ok((32, 0)),
        (Channel, GET_USER_SYNCPOINT) => Ok((0, 16)),
        (Channel, SETUP_BIND) => Ok((MAX, MAX)),
        _ => Err(ENOTTY),
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Operation {
    OpenTsg,
    OpenChannel {
        /// None selects the primary graphics runlist.
        runlist: Option<u32>,
    },
    Deterministic(Deterministic),
    TsgBind {
        fd: u32,
        subcontext_id: u32,
        /// Number of active TPCs when dynamic TPC power gating is requested.
        active_tpcs: Option<u32>,
    },
    TsgUnbind {
        fd: u32,
    },
    TsgEvent {
        event_id: u32,
    },
    TsgGetTimeslice,
    TsgSetTimeslice {
        microseconds: u32,
    },
    Watchdog {
        enabled: bool,
        timeout_ms: Option<u32>,
        disable_dump: bool,
    },
    SetupBind(Queue),
    SetupBindUser(UserQueue),
    AllocGpfifo(Queue),
    GetUserSyncpoint,
    AllocObjectContext {
        class: u16,
        gfxp: bool,
        cilp: bool,
    },
    SetErrorNotifier(Notifier),
    SetPreemption {
        graphics: GraphicsPreemption,
        compute: ComputePreemption,
    },
    Submit(Submission),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Railgate {
    Unchanged,
    Allow,
    Disallow,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Deterministic {
    pub railgate: Railgate,
    channels: u64,
    count: u32,
}

impl Deterministic {
    pub fn count(self) -> u32 {
        self.count
    }

    /// Check count against the platform's actual number of hardware channels
    /// before walking descriptors. Each descriptor must be a live, caller
    /// authorized channel already created with deterministic submission.
    pub fn channel(self, index: u32, user: &mut impl UserMemory) -> Result<u32, i32> {
        let ptr = entry_ptr(self.channels, self.count, index, 4)?;
        let mut bytes = [0; 4];
        user.read(ptr, &mut bytes)?;
        checked_fd(u32::from_le_bytes(bytes))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Queue {
    pub entries: u32,
    pub inflight_jobs: u32,
    /// Requires actual deterministic submission support from the runtime.
    pub deterministic: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct QueueBuffer {
    pub fd: u32,
    pub offset: u64,
}

impl QueueBuffer {
    fn end(self, bytes: usize, alignment: usize, backing_bytes: u64) -> Result<u64, i32> {
        if self.fd == 0 || !self.offset.is_multiple_of(alignment as u64) {
            return Err(EINVAL);
        }
        checked_fd(self.fd)?;
        let end = self.offset.checked_add(bytes as u64).ok_or(EINVAL)?;
        if end > backing_bytes {
            return Err(EINVAL);
        }
        Ok(end)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct UserQueue {
    pub queue: Queue,
    pub userd: QueueBuffer,
    pub gpfifo: QueueBuffer,
}

impl UserQueue {
    /// Check actual dma-buf extents before retaining them. Supply the backing
    /// identity separately because distinct descriptors can name the same object.
    pub fn validate(
        self,
        userd_bytes: u64,
        gpfifo_bytes: u64,
        same_backing: bool,
    ) -> Result<(), i32> {
        if !self.queue.entries.is_power_of_two() {
            return Err(EINVAL);
        }
        let ring_bytes = usize::try_from(u64::from(self.queue.entries) * GPFIFO_ENTRY_BYTES as u64)
            .map_err(|_| EINVAL)?;
        let userd_end = self.userd.end(USERD_BYTES, USERD_BYTES, userd_bytes)?;
        let ring_end = self
            .gpfifo
            .end(ring_bytes, GPFIFO_ENTRY_BYTES, gpfifo_bytes)?;
        if (same_backing || self.userd.fd == self.gpfifo.fd)
            && self.userd.offset < ring_end
            && self.gpfifo.offset < userd_end
        {
            return Err(EINVAL);
        }
        Ok(())
    }

    /// dma-buf byte offset of an entry in the validated ring.
    pub fn gpfifo_entry_offset(self, index: u32) -> Result<u64, i32> {
        if index >= self.queue.entries {
            return Err(EINVAL);
        }
        self.gpfifo
            .offset
            .checked_add(u64::from(index) * GPFIFO_ENTRY_BYTES as u64)
            .ok_or(EINVAL)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Notifier {
    pub fd: u32,
    pub offset: u64,
}

impl Notifier {
    /// Linux installs exactly one notification record in this allocation.
    pub fn validate(self, backing_bytes: u64) -> Result<(), i32> {
        if self
            .offset
            .checked_add(NOTIFICATION_BYTES)
            .is_none_or(|end| end > backing_bytes)
        {
            return Err(EINVAL);
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GraphicsPreemption {
    Unchanged,
    Wfi,
    Pixel,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ComputePreemption {
    Unchanged,
    Wfi,
    Cta,
    Cilp,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FenceKind {
    Syncpoint,
    SyncFile,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Fence {
    Syncpoint { id: u32, value: u32 },
    SyncFile { fd: u32 },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Submission {
    pub wait: Option<Fence>,
    pub signal: Option<FenceKind>,
    pub suppress_wfi: bool,
    pub skip_buffer_refcounting: bool,
    entries: u64,
    count: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Push {
    pub va: u64,
    pub bytes: u32,
    /// Volta's GPFIFO fetch synchronization bit. Honor it if set.
    pub wait: bool,
}

impl Submission {
    pub fn count(self) -> u32 {
        self.count
    }

    /// Read an unconditional main- or subroutine-level user fetch. Check the count
    /// against available ring slots and stage the decoded pushes in the
    /// kernel before enqueueing them. Never use guest descriptor words as a
    /// kernel fetch or an unchecked alternative to this decoded form.
    pub fn push(self, index: u32, user: &mut impl UserMemory) -> Result<Push, i32> {
        let ptr = entry_ptr(self.entries, self.count, index, GPFIFO_ENTRY_BYTES as u64)?;
        let mut data = [0; GPFIFO_ENTRY_BYTES];
        user.read(ptr, &mut data)?;
        decode_push(&data)
    }
}

/// Decode a snapshot of one ordinary Volta GPFIFO entry from either queue.
/// The runtime still checks that the entire push is mapped in the channel AS.
pub fn decode_push(data: &[u8]) -> Result<Push, i32> {
    let data = data.get(..GPFIFO_ENTRY_BYTES).ok_or(EFAULT)?;
    let low = word(data, 0);
    let high = word(data, 4);
    // C36F GP_ENTRY1_LEVEL (bit 9) selects the GET cursor. The
    // physical renderer already rebuilds *every* client descriptor as
    // a subroutine and the private completion as main. Both input levels
    // are valid. Continue to reject PRIV_KERNEL, conditional and reserved
    // fetch flags. Never copy raw descriptor words to the hardware ring.
    if low & 3 != 0 || high & (1 << 8) != 0 {
        return Err(EOPNOTSUPP);
    }
    let va = (u64::from(high & 0xff) << 32) | u64::from(low);
    let bytes = ((high >> 10) & 0x1f_ffff) * 4;
    if bytes == 0 || !gpu_span(va, u64::from(bytes)) {
        return Err(EINVAL);
    }
    Ok(Push {
        va,
        bytes,
        wait: high >> 31 != 0,
    })
}

pub fn decode(endpoint: Endpoint, request: u32, data: &[u8]) -> Result<Operation, i32> {
    let (input, _) = sizes(endpoint, request)?;
    let data = data.get(..input).ok_or(EFAULT)?;
    match request {
        OPEN_TSG if word(data, 4) == 0 => Ok(Operation::OpenTsg),
        OPEN_CHANNEL => {
            let runlist = word(data, 0) as i32;
            if runlist < -1 {
                return Err(EINVAL);
            }
            Ok(Operation::OpenChannel {
                runlist: u32::try_from(runlist).ok(),
            })
        }
        SET_DETERMINISTIC_OPTS => decode_deterministic(data).map(Operation::Deterministic),
        TSG_BIND_CHANNEL => Ok(Operation::TsgBind {
            fd: checked_fd(word(data, 0))?,
            subcontext_id: 0,
            active_tpcs: None,
        }),
        TSG_BIND_CHANNEL_EX => {
            let enabled = data[12];
            let count = word(data, 8);
            if enabled > 1 || (enabled == 1 && count == 0) || !zero(&data[13..]) {
                return Err(EINVAL);
            }
            Ok(Operation::TsgBind {
                fd: checked_fd(word(data, 0))?,
                subcontext_id: word(data, 4),
                active_tpcs: (enabled == 1).then_some(count),
            })
        }
        TSG_UNBIND_CHANNEL => Ok(Operation::TsgUnbind {
            fd: checked_fd(word(data, 0))?,
        }),
        TSG_EVENT_ID_CTRL => {
            let event_id = word(data, 4);
            if word(data, 0) != 1 || word(data, 12) != 0 || event_id >= 6 {
                return Err(EINVAL);
            }
            // R32 permits registration for all six IDs even before
            // a channel exists. Registration does not enable a source.
            Ok(Operation::TsgEvent { event_id })
        }
        TSG_GET_TIMESLICE => Ok(Operation::TsgGetTimeslice),
        TSG_SET_TIMESLICE if word(data, 4) == 0 => Ok(Operation::TsgSetTimeslice {
            microseconds: word(data, 0),
        }),
        CHANNEL_WDT => decode_watchdog(data),
        SETUP_BIND => decode_setup_bind(data),
        ALLOC_GPFIFO_EX => {
            decode_queue(data, &data[12..32], QUEUE_DETERMINISTIC).map(Operation::AllocGpfifo)
        }
        GET_USER_SYNCPOINT => Ok(Operation::GetUserSyncpoint),
        ALLOC_OBJ_CTX => decode_object(data),
        SET_ERROR_NOTIFIER => {
            let fd = checked_fd(word(data, 16))?;
            if fd == 0 || word(data, 20) != 0 {
                return Err(EINVAL);
            }
            // The native ioctl uses a fixed-size record and ignores size.
            let notifier = Notifier {
                fd,
                offset: wide(data, 0),
            };
            notifier.validate(u64::MAX)?;
            Ok(Operation::SetErrorNotifier(notifier))
        }
        SET_PREEMPTION_MODE => decode_preemption(data),
        SUBMIT_GPFIFO => decode_submit(data).map(Operation::Submit),
        _ => Err(EINVAL),
    }
}

fn decode_deterministic(data: &[u8]) -> Result<Deterministic, i32> {
    let railgate = match word(data, 4) {
        0 => Railgate::Unchanged,
        1 => Railgate::Allow,
        2 => Railgate::Disallow,
        _ => return Err(EINVAL),
    };
    let count = word(data, 0);
    let channels = wide(data, 8);
    check_array(channels, count, 4)?;
    Ok(Deterministic {
        railgate,
        channels,
        count,
    })
}

fn decode_watchdog(data: &[u8]) -> Result<Operation, i32> {
    let flags = word(data, 0);
    if flags & !0xf != 0 || !matches!(flags & 3, 1 | 2) {
        return Err(EINVAL);
    }
    Ok(Operation::Watchdog {
        enabled: flags & 2 != 0,
        timeout_ms: (flags & 4 != 0).then(|| word(data, 4)),
        disable_dump: flags & 8 != 0,
    })
}

fn decode_setup_bind(data: &[u8]) -> Result<Operation, i32> {
    let queue = decode_queue(data, &data[40..76], QUEUE_DETERMINISTIC | QUEUE_USERMODE)?;
    if word(data, 8) & QUEUE_USERMODE == 0 {
        return Ok(Operation::SetupBind(queue));
    }
    let user = UserQueue {
        queue,
        userd: QueueBuffer {
            fd: word(data, 12),
            offset: wide(data, 24),
        },
        gpfifo: QueueBuffer {
            fd: word(data, 16),
            offset: wide(data, 32),
        },
    };
    user.validate(u64::MAX, u64::MAX, false)?;
    Ok(Operation::SetupBindUser(user))
}

fn decode_queue(data: &[u8], reserved: &[u8], allowed_flags: u32) -> Result<Queue, i32> {
    let entries = word(data, 0);
    let flags = word(data, 8);
    if !entries.is_power_of_two() || !zero(reserved) {
        return Err(EINVAL);
    }
    if flags & !allowed_flags != 0 {
        return Err(EOPNOTSUPP);
    }
    Ok(Queue {
        entries,
        inflight_jobs: word(data, 4),
        deterministic: flags & QUEUE_DETERMINISTIC != 0,
    })
}

fn decode_object(data: &[u8]) -> Result<Operation, i32> {
    let class = u16::try_from(word(data, 0)).map_err(|_| EINVAL)?;
    if class == 0 {
        return Err(EINVAL);
    }
    let flags = word(data, 4);
    if flags & !7 != 0 {
        return Err(EOPNOTSUPP);
    }
    // The old lockboost flag and legacy object-ID field are unused in R32.
    Ok(Operation::AllocObjectContext {
        class,
        gfxp: flags & 2 != 0,
        cilp: flags & 4 != 0,
    })
}

fn decode_preemption(data: &[u8]) -> Result<Operation, i32> {
    let graphics = match word(data, 0) {
        0 => GraphicsPreemption::Unchanged,
        1 => GraphicsPreemption::Wfi,
        2 => GraphicsPreemption::Pixel,
        _ => return Err(EINVAL),
    };
    let compute = match word(data, 4) {
        0 => ComputePreemption::Unchanged,
        1 => ComputePreemption::Wfi,
        2 => ComputePreemption::Cta,
        4 => ComputePreemption::Cilp,
        _ => return Err(EINVAL),
    };
    Ok(Operation::SetPreemption { graphics, compute })
}

fn decode_submit(data: &[u8]) -> Result<Submission, i32> {
    const WAIT: u32 = 1 << 0;
    const GET: u32 = 1 << 1;
    const SYNC_FENCE: u32 = 1 << 3;
    let flags = word(data, 12);
    if flags & !0x3f != 0 {
        return Err(EOPNOTSUPP);
    }
    let entries = wide(data, 0);
    let count = word(data, 8);
    check_array(entries, count, GPFIFO_ENTRY_BYTES as u64)?;
    let sync_file = flags & SYNC_FENCE != 0;
    let wait = if flags & WAIT == 0 {
        None
    } else if sync_file {
        Some(Fence::SyncFile {
            fd: checked_fd(word(data, 16))?,
        })
    } else {
        Some(Fence::Syncpoint {
            id: word(data, 16),
            value: word(data, 20),
        })
    };
    let signal = (flags & GET != 0).then_some(if sync_file {
        FenceKind::SyncFile
    } else {
        FenceKind::Syncpoint
    });
    // Linux R32 takes the native GPFIFO entry shape regardless of HW_FORMAT.
    Ok(Submission {
        wait,
        signal,
        suppress_wfi: flags & (1 << 4) != 0,
        skip_buffer_refcounting: flags & (1 << 5) != 0,
        entries,
        count,
    })
}

/// Writes an already-reserved descriptor at the documented return offset.
/// Do the actual user copy before publishing the descriptor if possible.
pub fn encode_fd(request: u32, data: &mut [u8], fd: u32) -> Result<(), i32> {
    let (size, offset) = match request {
        OPEN_TSG => (8, 0),
        OPEN_CHANNEL => (4, 0),
        TSG_EVENT_ID_CTRL => (16, 8),
        _ => return Err(ENOTTY),
    };
    let data = data.get_mut(..size).ok_or(EFAULT)?;
    data[offset..offset + 4].copy_from_slice(&checked_fd(fd)?.to_le_bytes());
    Ok(())
}

/// Provide a real channel syncpoint counter and an optional GPU address.
pub fn encode_user_syncpoint(
    data: &mut [u8],
    address: Option<u64>,
    id: u32,
    max: u32,
) -> Result<(), i32> {
    let data = data.get_mut(..16).ok_or(EFAULT)?;
    if address.is_some_and(|va| !gpu_span(va, 4)) {
        return Err(EINVAL);
    }
    data[..8].copy_from_slice(&address.unwrap_or(0).to_le_bytes());
    data[8..12].copy_from_slice(&id.to_le_bytes());
    data[12..16].copy_from_slice(&max.to_le_bytes());
    Ok(())
}

/// Kernel submission has no user doorbell token.
pub fn encode_setup_bind(data: &mut [u8]) -> Result<(), i32> {
    let data = data.get_mut(..MAX).ok_or(EFAULT)?;
    if word(data, 8) & QUEUE_USERMODE != 0 {
        return Err(EINVAL);
    }
    data[20..24].fill(0);
    Ok(())
}

/// Return the runtime's software queue token after the shared buffers bind.
pub fn encode_user_setup_bind(data: &mut [u8], token: u32) -> Result<(), i32> {
    let data = data.get_mut(..MAX).ok_or(EFAULT)?;
    if token == 0 || word(data, 8) & QUEUE_USERMODE == 0 {
        return Err(EINVAL);
    }
    data[20..24].copy_from_slice(&token.to_le_bytes());
    Ok(())
}

/// Encode a real completed or queued fence of the requested output type.
pub fn encode_submit_fence(data: &mut [u8], fence: Fence) -> Result<(), i32> {
    let data = data.get_mut(..24).ok_or(EFAULT)?;
    let signal = decode_submit(data)?.signal;
    match (signal, fence) {
        (Some(FenceKind::Syncpoint), Fence::Syncpoint { id, value }) => {
            data[16..20].copy_from_slice(&id.to_le_bytes());
            data[20..24].copy_from_slice(&value.to_le_bytes());
        }
        (Some(FenceKind::SyncFile), Fence::SyncFile { fd }) => {
            data[16..20].copy_from_slice(&checked_fd(fd)?.to_le_bytes());
        }
        _ => return Err(EINVAL),
    }
    Ok(())
}

fn checked_fd(fd: u32) -> Result<u32, i32> {
    if fd > i32::MAX as u32 {
        Err(EINVAL)
    } else {
        Ok(fd)
    }
}

fn check_array(base: u64, count: u32, stride: u64) -> Result<(), i32> {
    if count != 0 && (base == 0 || base.checked_add(u64::from(count) * stride).is_none()) {
        return Err(EFAULT);
    }
    Ok(())
}

fn entry_ptr(base: u64, count: u32, index: u32, stride: u64) -> Result<u64, i32> {
    if index >= count {
        return Err(EINVAL);
    }
    // The constructor checked the exclusive endpoint of the entire array.
    Ok(base + u64::from(index) * stride)
}

fn gpu_span(va: u64, bytes: u64) -> bool {
    va != 0 && va.is_multiple_of(4) && va.checked_add(bytes).is_some_and(|end| end <= VA_END)
}

fn zero(data: &[u8]) -> bool {
    data.iter().all(|&byte| byte == 0)
}

fn word(data: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(data[offset..offset + 4].try_into().unwrap())
}

fn wide(data: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes(data[offset..offset + 8].try_into().unwrap())
}

#[cfg(test)]
mod tests {
    use super::*;
    use Endpoint::*;

    fn put(data: &mut [u8], offset: usize, value: u32) {
        data[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }

    fn put_wide(data: &mut [u8], offset: usize, value: u64) {
        data[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
    }

    #[test]
    fn exact_lp64_envelopes_and_endpoint_dispatch() {
        for (ep, request, linux, shape) in [
            (Control, OPEN_TSG, 0xc008_4709, (8, 8)),
            (Control, OPEN_CHANNEL, 0xc004_470b, (4, 4)),
            (Control, SET_DETERMINISTIC_OPTS, 0xc010_4728, (16, 16)),
            (Tsg, TSG_BIND_CHANNEL, 0x4004_5401, (4, 0)),
            (Tsg, TSG_UNBIND_CHANNEL, 0x4004_5402, (4, 0)),
            (Tsg, TSG_EVENT_ID_CTRL, 0xc010_5407, (16, 16)),
            (Tsg, TSG_GET_TIMESLICE, 0x8008_540a, (0, 8)),
            (Tsg, TSG_SET_TIMESLICE, 0x4008_5409, (8, 0)),
            (Tsg, TSG_BIND_CHANNEL_EX, 0xc018_540b, (24, 24)),
            (Channel, SUBMIT_GPFIFO, 0xc018_486b, (24, 24)),
            (Channel, ALLOC_OBJ_CTX, 0xc010_486c, (16, 16)),
            (Channel, SET_ERROR_NOTIFIER, 0xc018_486f, (24, 24)),
            (Channel, CHANNEL_WDT, 0x4008_4877, (8, 0)),
            (Channel, SET_PREEMPTION_MODE, 0x4008_487a, (8, 0)),
            (Channel, ALLOC_GPFIFO_EX, 0x4020_487b, (32, 0)),
            (Channel, GET_USER_SYNCPOINT, 0x8010_487e, (0, 16)),
            (Channel, SETUP_BIND, 0xc050_4880, (80, 80)),
        ] {
            assert_eq!(request, linux);
            assert_eq!(sizes(ep, linux), Ok(shape));
            if shape.0 != 0 {
                assert_eq!(decode(ep, request, &[0; MAX][..shape.0 - 1]), Err(EFAULT));
            }
        }
        assert_eq!(sizes(Channel, OPEN_TSG), Err(ENOTTY));
        assert_eq!(sizes(Tsg, SETUP_BIND), Err(ENOTTY));
        assert_eq!(sizes(Control, GET_USER_SYNCPOINT), Err(ENOTTY));
        assert_eq!(sizes(Channel, SETUP_BIND ^ (1 << 16)), Err(ENOTTY));
    }

    #[test]
    fn opens_and_tsg_requests_preserve_linux_field_layouts() {
        let mut tsg = [0; 8];
        assert_eq!(decode(Control, OPEN_TSG, &tsg), Ok(Operation::OpenTsg));
        encode_fd(OPEN_TSG, &mut tsg, 7).unwrap();
        assert_eq!(wide(&tsg, 0), 7);
        put(&mut tsg, 4, 1);
        assert_eq!(decode(Control, OPEN_TSG, &tsg), Err(EINVAL));

        let mut open = (-1i32).to_le_bytes();
        assert_eq!(
            decode(Control, OPEN_CHANNEL, &open),
            Ok(Operation::OpenChannel { runlist: None })
        );
        encode_fd(OPEN_CHANNEL, &mut open, 8).unwrap();
        assert_eq!(word(&open, 0), 8);
        assert_eq!(
            decode(Control, OPEN_CHANNEL, &1u32.to_le_bytes()),
            Ok(Operation::OpenChannel { runlist: Some(1) })
        );
        assert_eq!(
            decode(Control, OPEN_CHANNEL, &(-2i32).to_le_bytes()),
            Err(EINVAL)
        );

        let mut bind = [0; 24];
        put(&mut bind, 0, 8);
        put(&mut bind, 4, 1);
        put(&mut bind, 8, 4);
        bind[12] = 1;
        assert_eq!(
            decode(Tsg, TSG_BIND_CHANNEL_EX, &bind),
            Ok(Operation::TsgBind {
                fd: 8,
                subcontext_id: 1,
                active_tpcs: Some(4)
            })
        );
        bind[12] = 0;
        assert_eq!(
            decode(Tsg, TSG_BIND_CHANNEL_EX, &bind),
            Ok(Operation::TsgBind {
                fd: 8,
                subcontext_id: 1,
                active_tpcs: None
            })
        );
        bind[13] = 1;
        assert_eq!(decode(Tsg, TSG_BIND_CHANNEL_EX, &bind), Err(EINVAL));
        assert_eq!(
            decode(Tsg, TSG_UNBIND_CHANNEL, &bind),
            Ok(Operation::TsgUnbind { fd: 8 })
        );
        assert_eq!(
            decode(Tsg, TSG_BIND_CHANNEL, &bind),
            Ok(Operation::TsgBind {
                fd: 8,
                subcontext_id: 0,
                active_tpcs: None
            })
        );
    }

    #[test]
    fn ordinary_queue_setup_and_optional_channel_settings() {
        let mut data = [0; MAX];
        put(&mut data, 0, 1024);
        put(&mut data, 4, 12);
        put(&mut data, 8, 2);
        let queue = Queue {
            entries: 1024,
            inflight_jobs: 12,
            deterministic: true,
        };
        assert_eq!(
            decode(Channel, ALLOC_GPFIFO_EX, &data),
            Ok(Operation::AllocGpfifo(queue))
        );
        put(&mut data, 12, u32::MAX);
        put(&mut data, 16, u32::MAX);
        put(&mut data, 20, 0xaabb_ccdd);
        data[76..80].fill(0xab);
        assert_eq!(
            decode(Channel, SETUP_BIND, &data),
            Ok(Operation::SetupBind(queue))
        );
        encode_setup_bind(&mut data).unwrap();
        assert_eq!(word(&data, 20), 0);
        assert_eq!(word(&data, 16), u32::MAX);
        for flags in [1, 4, 0x100] {
            put(&mut data, 8, flags);
            assert_eq!(decode(Channel, SETUP_BIND, &data), Err(EOPNOTSUPP));
        }
        put(&mut data, 8, 0);
        put(&mut data, 0, 7);
        assert_eq!(decode(Channel, SETUP_BIND, &data), Err(EINVAL));

        put(&mut data, 0, 2 | 4 | 8);
        put(&mut data, 4, 1200);
        assert_eq!(
            decode(Channel, CHANNEL_WDT, &data),
            Ok(Operation::Watchdog {
                enabled: true,
                timeout_ms: Some(1200),
                disable_dump: true
            })
        );
        put(&mut data, 0, 3);
        assert_eq!(decode(Channel, CHANNEL_WDT, &data), Err(EINVAL));

        put(&mut data, 0, 2);
        put(&mut data, 4, 4);
        assert_eq!(
            decode(Channel, SET_PREEMPTION_MODE, &data),
            Ok(Operation::SetPreemption {
                graphics: GraphicsPreemption::Pixel,
                compute: ComputePreemption::Cilp
            })
        );
        put(&mut data, 4, 3);
        assert_eq!(decode(Channel, SET_PREEMPTION_MODE, &data), Err(EINVAL));
    }

    #[test]
    fn user_setup_bind_exact_fields_and_reply() {
        let mut data = [0; MAX];
        put(&mut data, 0, 1024);
        put(&mut data, 4, 4);
        put(&mut data, 8, QUEUE_USERMODE | QUEUE_DETERMINISTIC);
        put(&mut data, 12, 15);
        put(&mut data, 16, 24);
        put(&mut data, 20, 0xffff_ffff);
        put_wide(&mut data, 24, 512);
        put_wide(&mut data, 32, 8);
        let Operation::SetupBindUser(user) = decode(Channel, SETUP_BIND, &data).unwrap() else {
            panic!("expected userspace queue");
        };
        assert_eq!(
            user.queue,
            Queue {
                entries: 1024,
                inflight_jobs: 4,
                deterministic: true
            }
        );
        assert_eq!(
            user.userd,
            QueueBuffer {
                fd: 15,
                offset: 512
            }
        );
        assert_eq!(user.gpfifo, QueueBuffer { fd: 24, offset: 8 });
        assert_eq!(user.validate(1024, 8200, false), Ok(()));
        assert_eq!(user.validate(1023, 8200, false), Err(EINVAL));
        assert_eq!(user.validate(1024, 8199, false), Err(EINVAL));
        assert_eq!(user.validate(8200, 8200, true), Err(EINVAL));
        assert_eq!(user.gpfifo_entry_offset(1023), Ok(8192));
        assert_eq!(user.gpfifo_entry_offset(1024), Err(EINVAL));

        let original = data;
        assert_eq!(encode_setup_bind(&mut data), Err(EINVAL));
        assert_eq!(encode_user_setup_bind(&mut data, 0), Err(EINVAL));
        assert_eq!(data, original);
        encode_user_setup_bind(&mut data, 0xd00a_0019).unwrap();
        assert_eq!(word(&data, 20), 0xd00a_0019);
        assert_eq!(&data[..20], &original[..20]);
        assert_eq!(&data[24..], &original[24..]);
        assert_eq!(decode(Channel, ALLOC_GPFIFO_EX, &original), Err(EINVAL));
        let mut legacy = [0; 32];
        put(&mut legacy, 0, 1024);
        put(&mut legacy, 8, QUEUE_USERMODE);
        assert_eq!(decode(Channel, ALLOC_GPFIFO_EX, &legacy), Err(EOPNOTSUPP));
        put(&mut data, 8, 0);
        assert_eq!(encode_user_setup_bind(&mut data, 1), Err(EINVAL));
    }

    #[test]
    fn user_setup_checks_alignment_aliasing_and_limits() {
        let mut data = [0; MAX];
        put(&mut data, 0, 64);
        put(&mut data, 8, QUEUE_USERMODE);
        put(&mut data, 12, 7);
        put(&mut data, 16, 7);
        put_wide(&mut data, 32, 512);
        let Operation::SetupBindUser(user) = decode(Channel, SETUP_BIND, &data).unwrap() else {
            panic!("expected userspace queue");
        };
        assert_eq!(user.validate(1024, 1024, true), Ok(()));
        assert_eq!(user.validate(1024, 1024, false), Ok(()));
        put_wide(&mut data, 32, 504);
        assert_eq!(decode(Channel, SETUP_BIND, &data), Err(EINVAL));
        put_wide(&mut data, 32, 520);
        assert!(decode(Channel, SETUP_BIND, &data).is_ok());
        put_wide(&mut data, 32, 516);
        assert_eq!(decode(Channel, SETUP_BIND, &data), Err(EINVAL));
        put_wide(&mut data, 32, u64::MAX - 7);
        assert_eq!(decode(Channel, SETUP_BIND, &data), Err(EINVAL));
        put_wide(&mut data, 32, 512);
        put_wide(&mut data, 24, 256);
        assert_eq!(decode(Channel, SETUP_BIND, &data), Err(EINVAL));
        put_wide(&mut data, 24, 0);
        put(&mut data, 12, 0);
        assert_eq!(decode(Channel, SETUP_BIND, &data), Err(EINVAL));
        put(&mut data, 12, u32::MAX);
        assert_eq!(decode(Channel, SETUP_BIND, &data), Err(EINVAL));
    }

    #[test]
    fn inline_push_has_the_same_rules_as_mediated_submit() {
        assert_eq!((USERD_GP_GET, USERD_GP_PUT, USERD_BYTES), (0x88, 0x8c, 512));
        assert_eq!(GPFIFO_ENTRY_BYTES, 8);
        let mut entry = [0; GPFIFO_ENTRY_BYTES];
        put(&mut entry, 0, 0xffff_fffc);
        put(&mut entry, 4, (1 << 31) | (1 << 10) | 0x7f);
        assert_eq!(
            decode_push(&entry),
            Ok(Push {
                va: VA_END - 4,
                bytes: 4,
                wait: true
            })
        );
        assert_eq!(decode_push(&entry[..7]), Err(EFAULT));
        put(&mut entry, 4, (2 << 10) | 0x7f);
        assert_eq!(decode_push(&entry), Err(EINVAL));
        put(&mut entry, 4, (1 << 8) | (1 << 10));
        assert_eq!(decode_push(&entry), Err(EOPNOTSUPP));
    }

    #[test]
    fn notifier_syncpoint_event_and_context_fields() {
        let mut data = [0; MAX];
        put_wide(&mut data, 0, 4080);
        put_wide(&mut data, 8, u64::MAX);
        put(&mut data, 16, 9);
        let Operation::SetErrorNotifier(notifier) =
            decode(Channel, SET_ERROR_NOTIFIER, &data).unwrap()
        else {
            panic!("notifier");
        };
        assert_eq!(
            notifier,
            Notifier {
                fd: 9,
                offset: 4080
            }
        );
        assert_eq!(notifier.validate(4096), Ok(()));
        assert_eq!(notifier.validate(4095), Err(EINVAL));
        put_wide(&mut data, 0, u64::MAX);
        assert_eq!(decode(Channel, SET_ERROR_NOTIFIER, &data), Err(EINVAL));
        assert_eq!(
            decode(Channel, GET_USER_SYNCPOINT, &[]),
            Ok(Operation::GetUserSyncpoint)
        );
        encode_user_syncpoint(&mut data, Some(0x20_0000_0000), 77, 0xfffe).unwrap();
        assert_eq!(wide(&data, 0), 0x20_0000_0000);
        assert_eq!(word(&data, 8), 77);
        assert_eq!(word(&data, 12), 0xfffe);
        assert_eq!(
            encode_user_syncpoint(&mut data, Some(VA_END), 77, 1),
            Err(EINVAL)
        );

        put(&mut data, 0, 1);
        put(&mut data, 4, 5);
        put(&mut data, 12, 0);
        assert_eq!(
            decode(Tsg, TSG_EVENT_ID_CTRL, &data),
            Ok(Operation::TsgEvent { event_id: 5 })
        );
        encode_fd(TSG_EVENT_ID_CTRL, &mut data, 10).unwrap();
        assert_eq!(word(&data, 8), 10);
        for event_id in 0..6 {
            put(&mut data, 4, event_id);
            assert_eq!(
                decode(Tsg, TSG_EVENT_ID_CTRL, &data),
                Ok(Operation::TsgEvent { event_id })
            );
        }
        put(&mut data, 4, 6);
        assert_eq!(decode(Tsg, TSG_EVENT_ID_CTRL, &data), Err(EINVAL));
        put(&mut data, 0, 1000);
        put(&mut data, 4, 0);
        assert_eq!(
            decode(Tsg, TSG_SET_TIMESLICE, &data),
            Ok(Operation::TsgSetTimeslice { microseconds: 1000 })
        );
        assert_eq!(
            decode(Tsg, TSG_GET_TIMESLICE, &[]),
            Ok(Operation::TsgGetTimeslice)
        );

        put(&mut data, 0, 0xc3c0);
        put(&mut data, 4, 4);
        assert_eq!(
            decode(Channel, ALLOC_OBJ_CTX, &data),
            Ok(Operation::AllocObjectContext {
                class: 0xc3c0,
                gfxp: false,
                cilp: true
            })
        );
    }

    struct Memory([u8; 64]);

    impl UserMemory for Memory {
        fn read(&mut self, address: u64, dst: &mut [u8]) -> Result<(), i32> {
            let offset = usize::try_from(address).map_err(|_| EFAULT)?;
            let end = offset.checked_add(dst.len()).ok_or(EFAULT)?;
            dst.copy_from_slice(self.0.get(offset..end).ok_or(EFAULT)?);
            Ok(())
        }

        fn write(&mut self, _: u64, _: &[u8]) -> Result<(), i32> {
            Err(EFAULT)
        }
    }

    #[test]
    fn deterministic_options_use_checked_signed_fd_entries() {
        let mut data = [0; 16];
        put(&mut data, 0, 2);
        put(&mut data, 4, 2);
        put_wide(&mut data, 8, 8);
        let Operation::Deterministic(opts) =
            decode(Control, SET_DETERMINISTIC_OPTS, &data).unwrap()
        else {
            panic!("deterministic options");
        };
        assert_eq!((opts.count(), opts.railgate), (2, Railgate::Disallow));
        let mut user = Memory([0; 64]);
        put(&mut user.0, 8, 15);
        put(&mut user.0, 12, u32::MAX);
        assert_eq!(opts.channel(0, &mut user), Ok(15));
        assert_eq!(opts.channel(1, &mut user), Err(EINVAL));
        assert_eq!(opts.channel(2, &mut user), Err(EINVAL));
        put(&mut data, 4, 3);
        assert_eq!(decode(Control, SET_DETERMINISTIC_OPTS, &data), Err(EINVAL));
        put(&mut data, 4, 1);
        put_wide(&mut data, 8, u64::MAX - 1);
        assert_eq!(decode(Control, SET_DETERMINISTIC_OPTS, &data), Err(EFAULT));
    }

    #[test]
    fn submit_checks_volta_push_records_and_fence_types() {
        let mut data = [0; 24];
        put_wide(&mut data, 0, 8);
        put(&mut data, 8, 2);
        put(&mut data, 12, 1 | 2 | 4 | 16 | 32);
        put(&mut data, 16, 42);
        put(&mut data, 20, 0xffff_ffff);
        let Operation::Submit(submit) = decode(Channel, SUBMIT_GPFIFO, &data).unwrap() else {
            panic!("submission");
        };
        assert_eq!(submit.count(), 2);
        assert!(submit.suppress_wfi && submit.skip_buffer_refcounting);
        assert_eq!(
            submit.wait,
            Some(Fence::Syncpoint {
                id: 42,
                value: u32::MAX
            })
        );
        assert_eq!(submit.signal, Some(FenceKind::Syncpoint));

        let mut user = Memory([0; 64]);
        put(&mut user.0, 8, 0xfffc_0000);
        put(&mut user.0, 12, (1 << 31) | (32 << 10) | 0x45);
        assert_eq!(
            submit.push(0, &mut user),
            Ok(Push {
                va: 0x45_fffc_0000,
                bytes: 128,
                wait: true
            })
        );
        assert_eq!(submit.push(1, &mut user), Err(EINVAL));
        assert_eq!(submit.push(2, &mut user), Err(EINVAL));
        for high in [(1 << 8) | (1 << 10), (3 << 8) | (1 << 10)] {
            put(&mut user.0, 20, high);
            assert_eq!(submit.push(1, &mut user), Err(EOPNOTSUPP));
        }
        for level in [0, 1 << 9] {
            for wait in [false, true] {
                put(
                    &mut user.0,
                    20,
                    (u32::from(wait) << 31) | level | (3 << 10) | 1,
                );
                for bad in [1, 2, 3] {
                    put(&mut user.0, 16, 0x1000 | bad);
                    assert_eq!(submit.push(1, &mut user), Err(EOPNOTSUPP));
                }
                put(&mut user.0, 16, 0x1000);
                assert_eq!(
                    submit.push(1, &mut user),
                    Ok(Push {
                        va: 0x1_0000_1000,
                        bytes: 12,
                        wait
                    })
                );
            }
        }
        put(&mut user.0, 16, u32::MAX - 3);
        put(&mut user.0, 20, (2 << 10) | 0x7f);
        assert_eq!(submit.push(1, &mut user), Err(EINVAL));
        put(&mut user.0, 20, (1 << 10) | 0x7f);
        assert_eq!(
            submit.push(1, &mut user),
            Ok(Push {
                va: VA_END - 4,
                bytes: 4,
                wait: false
            })
        );

        assert_eq!(
            encode_submit_fence(&mut data, Fence::SyncFile { fd: 19 }),
            Err(EINVAL)
        );
        encode_submit_fence(&mut data, Fence::Syncpoint { id: 9, value: 0 }).unwrap();
        assert_eq!(wide(&data, 16), 9);
        put(&mut data, 12, 2 | 8);
        put(&mut data, 20, 123);
        encode_submit_fence(&mut data, Fence::SyncFile { fd: 19 }).unwrap();
        assert_eq!(word(&data, 16), 19);
        assert_eq!(word(&data, 20), 123);

        put_wide(&mut data, 0, 0);
        assert_eq!(decode(Channel, SUBMIT_GPFIFO, &data), Err(EFAULT));
        put(&mut data, 8, 0);
        assert!(decode(Channel, SUBMIT_GPFIFO, &data).is_ok());
    }
}
