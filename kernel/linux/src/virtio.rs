//! Polled VirtIO 1.2 MMIO devices for the optional QEMU network profile.
//!
//! The admitted launcher and QEMU are trusted for coherent identity DMA,
//! completion ordering, and access limited to posted descriptors. The GIC
//! leaves these IRQ sources disabled. Each queue has permanently pinned
//! storage outside the user frame pool. Nothing can reissue those pages,
//! including a successful device reset.
#![allow(unsafe_code)]

use core::ptr::{addr_of_mut, read_volatile, write_volatile};

#[path = "virtqueue.rs"]
mod cursor;
use cursor::{Cursor, Invalid, QUEUE_SIZE};

const TRANSPORT_BASE: usize = 0x0a00_0000;
const TRANSPORT_STRIDE: usize = 0x200;
const TRANSPORTS: usize = 32;
const CONFIG: usize = 0x100;
const MAGIC: u32 = 0x7472_6976;
const QEMU_VENDOR: u32 = 0x554d_4551;
const NET: u32 = 1;
const ENTROPY: u32 = 4;
const MAC: [u8; 6] = [0x52, 0x54, 0x00, 0x12, 0x34, 0x56];

const ACKNOWLEDGE: u32 = 1;
const DRIVER: u32 = 2;
const DRIVER_OK: u32 = 4;
const FEATURES_OK: u32 = 8;
const LIVE: u32 = ACKNOWLEDGE | DRIVER | FEATURES_OK | DRIVER_OK;
const VERSION_1: u32 = 1; // bit 32, in feature word 1
const NET_MAC: u32 = 1 << 5;
const IRQ_USED: u32 = 1;
const IRQ_CONFIG: u32 = 2;

const BUFFER_WRITABLE: u16 = 2;
const NO_INTERRUPT: u16 = 1;
const RX_QUEUE: u32 = 0;
const TX_QUEUE: u32 = 1;
const RNG_QUEUE: u32 = 0;
const ETH_HEADER: usize = 14;
const NET_HEADER: usize = 12;
const ETH_MAX: usize = 1536;
const NET_BUFFER: usize = NET_HEADER + ETH_MAX;
const ENTROPY_CHUNK: usize = 256;
const WAIT_NS: u64 = 2_000_000_000;
const ENODEV: i32 = 19;

#[derive(Clone, Copy)]
#[repr(usize)]
#[cfg(not(test))]
enum Reg {
    Magic = 0x000,
    Version = 0x004,
    DeviceId = 0x008,
    VendorId = 0x00c,
    Features = 0x010,
    FeaturesSel = 0x014,
    DriverFeatures = 0x020,
    DriverFeaturesSel = 0x024,
    QueueSel = 0x030,
    QueueNumMax = 0x034,
    QueueNum = 0x038,
    QueueReady = 0x044,
    QueueNotify = 0x050,
    InterruptStatus = 0x060,
    InterruptAck = 0x064,
    Status = 0x070,
    DescLo = 0x080,
    DescHi = 0x084,
    DriverLo = 0x090,
    DriverHi = 0x094,
    DeviceLo = 0x0a0,
    DeviceHi = 0x0a4,
    ConfigGeneration = 0x0fc,
}

#[cfg(not(test))]
struct Device {
    base: usize,
    enabled: bool,
}

#[cfg(not(test))]
impl Device {
    fn read(&self, reg: Reg) -> u32 {
        // SAFETY: probe creates this handle only for a fixed, aligned,
        // identity-mapped transport in the admitted MMIO aperture.
        u32::from_le(unsafe { read_volatile((self.base + reg as usize) as *const u32) })
    }

    fn write(&self, reg: Reg, value: u32) {
        // SAFETY: same fixed mapping as read. Callers select only writable
        // control registers and the device is owned by the sole PE.
        unsafe { write_volatile((self.base + reg as usize) as *mut u32, value.to_le()) }
    }

    fn configure(&mut self, features: u32, queues: &[u32]) {
        self.reset(queues);
        self.write(Reg::Status, ACKNOWLEDGE);
        self.write(Reg::Status, ACKNOWLEDGE | DRIVER);
        self.write(Reg::FeaturesSel, 0);
        assert_eq!(
            self.read(Reg::Features) & features,
            features,
            "VirtIO missing device features"
        );
        self.write(Reg::FeaturesSel, 1);
        assert_ne!(
            self.read(Reg::Features) & VERSION_1,
            0,
            "VirtIO missing VERSION_1"
        );
        self.write(Reg::DriverFeaturesSel, 0);
        self.write(Reg::DriverFeatures, features);
        self.write(Reg::DriverFeaturesSel, 1);
        self.write(Reg::DriverFeatures, VERSION_1);
        let status = ACKNOWLEDGE | DRIVER | FEATURES_OK;
        self.write(Reg::Status, status);
        assert_eq!(self.read(Reg::Status), status, "VirtIO rejected features");
    }

    fn validate_mac(&self) {
        let limit = deadline();
        loop {
            let before = self.read(Reg::ConfigGeneration);
            let actual = core::array::from_fn(|i| {
                // SAFETY: MAC was negotiated. Its six one-byte
                // fields are inside this net device's config window.
                unsafe { read_volatile((self.base + CONFIG + i) as *const u8) }
            });
            if self.read(Reg::ConfigGeneration) == before {
                assert_eq!(MAC, actual, "VirtIO unexpected MAC");
                break;
            }
            wait_step(limit, "VirtIO unstable MAC configuration");
        }
    }

    fn enable(&mut self) {
        barrier();
        self.write(Reg::Status, LIVE);
        assert_eq!(self.read(Reg::Status), LIVE, "VirtIO rejected DRIVER_OK");
        self.enabled = true;
    }

    fn setup_queue<const BUFFERS: usize>(&self, queue: &Queue<BUFFERS>) {
        self.write(Reg::QueueSel, queue.index);
        assert_eq!(self.read(Reg::QueueReady), 0, "VirtIO queue busy");
        assert!(
            self.read(Reg::QueueNumMax) >= QUEUE_SIZE as u32,
            "VirtIO queue too small"
        );
        self.write(Reg::QueueNum, QUEUE_SIZE as u32);
        let pins = queue.pins;
        // SAFETY: claim reserved the three ring pages exclusively for this
        // queue. Their addresses are guest physical for this profile.
        unsafe {
            write_volatile(
                addr_of_mut!((*pins).avail.value.flags),
                NO_INTERRUPT.to_le(),
            );
            self.write_address(Reg::DescLo, Reg::DescHi, addr_of_mut!((*pins).desc.value));
            self.write_address(
                Reg::DriverLo,
                Reg::DriverHi,
                addr_of_mut!((*pins).avail.value),
            );
            self.write_address(
                Reg::DeviceLo,
                Reg::DeviceHi,
                addr_of_mut!((*pins).used.value),
            );
        }
        barrier();
        self.write(Reg::QueueReady, 1);
        assert_eq!(self.read(Reg::QueueReady), 1, "VirtIO queue not ready");
    }

    fn write_address<T>(&self, lo: Reg, hi: Reg, addr: *mut T) {
        let address = addr.addr() as u64;
        self.write(lo, address as u32);
        self.write(hi, (address >> 32) as u32);
    }

    fn notify(&self, queue: u32) {
        barrier();
        self.write(Reg::QueueNotify, queue);
    }

    fn check_live(&self) {
        assert!(
            self.enabled && self.read(Reg::Status) == LIVE,
            "VirtIO device left live state"
        );
    }

    fn reset(&mut self, queues: &[u32]) {
        self.enabled = false;
        barrier();
        self.write(Reg::Status, 0);
        let limit = deadline();
        while self.read(Reg::Status) != 0 {
            wait_step(limit, "VirtIO reset timed out");
        }
        barrier();
        for &queue in queues {
            self.write(Reg::QueueSel, queue);
            assert_eq!(
                self.read(Reg::QueueReady),
                0,
                "VirtIO reset left queue ready"
            );
        }
        assert_eq!(
            self.read(Reg::InterruptStatus) & (IRQ_USED | IRQ_CONFIG),
            0,
            "VirtIO reset left pending IRQ"
        );
        barrier();
    }
}

#[cfg(not(test))]
fn barrier() {
    // This full-system DSB is also a compiler memory barrier. Coherence
    // beyond the CPU is supplied by the fixed QEMU Normal RAM profile.
    arch_aarch64::cpu::full_barrier();
}

#[cfg(test)]
fn barrier() {
    // The host tests own inert ring bytes and do not post descriptors to DMA.
    core::sync::atomic::compiler_fence(core::sync::atomic::Ordering::SeqCst);
}

#[cfg(not(test))]
fn deadline() -> u64 {
    crate::memory::nanos().saturating_add(WAIT_NS)
}

#[cfg(not(test))]
fn wait_step(limit: u64, message: &'static str) {
    assert!(crate::memory::nanos() < limit, "{message}");
    core::hint::spin_loop();
}

#[repr(C, align(4096))]
struct Page<T> {
    value: T,
}

#[derive(Clone, Copy)]
#[repr(C)]
struct Descriptor {
    address: u64,
    len: u32,
    flags: u16,
    next: u16,
}

#[repr(C)]
struct Avail {
    flags: u16,
    index: u16,
    ring: [u16; QUEUE_SIZE],
    event: u16,
}

#[derive(Clone, Copy)]
#[repr(C)]
struct UsedElem {
    id: u32,
    len: u32,
}

#[repr(C)]
struct Used {
    flags: u16,
    index: u16,
    ring: [UsedElem; QUEUE_SIZE],
    event: u16,
}

#[repr(C)]
struct Pinned<const BUFFERS: usize> {
    desc: Page<[Descriptor; QUEUE_SIZE]>,
    avail: Page<Avail>,
    used: Page<Used>,
    data: [Page<[u8; NET_BUFFER]>; BUFFERS],
}

impl<const BUFFERS: usize> Pinned<BUFFERS> {
    const ZERO: Self = Self {
        desc: Page {
            value: [Descriptor {
                address: 0,
                len: 0,
                flags: 0,
                next: 0,
            }; QUEUE_SIZE],
        },
        avail: Page {
            value: Avail {
                flags: 0,
                index: 0,
                ring: [0; QUEUE_SIZE],
                event: 0,
            },
        },
        used: Page {
            value: Used {
                flags: 0,
                index: 0,
                ring: [UsedElem { id: 0, len: 0 }; QUEUE_SIZE],
                event: 0,
            },
        },
        data: [const {
            Page {
                value: [0; NET_BUFFER],
            }
        }; BUFFERS],
    };
}

#[cfg(not(test))]
static mut RX: Pinned<QUEUE_SIZE> = Pinned::ZERO;
#[cfg(not(test))]
static mut TX: Pinned<1> = Pinned::ZERO;
#[cfg(not(test))]
static mut ENTROPY_QUEUE: Pinned<1> = Pinned::ZERO;
#[cfg(not(test))]
static mut CLAIMED: bool = false;

const _: () = {
    assert!(QUEUE_SIZE.is_power_of_two());
    assert!(core::mem::size_of::<Descriptor>() == 16);
    assert!(core::mem::size_of::<UsedElem>() == 8);
    assert!(core::mem::offset_of!(Avail, ring) == 4);
    assert!(core::mem::offset_of!(Used, ring) == 4);
    assert!(core::mem::size_of::<Pinned<QUEUE_SIZE>>() == (QUEUE_SIZE + 3) * 4096);
    assert!(core::mem::size_of::<Pinned<1>>() == 4 * 4096);
};

struct Queue<const BUFFERS: usize> {
    pins: *mut Pinned<BUFFERS>,
    index: u32,
    cursor: Cursor,
}

impl<const BUFFERS: usize> Queue<BUFFERS> {
    /// The caller supplies the unique permanent pin for this queue.
    unsafe fn new(pins: *mut Pinned<BUFFERS>, index: u32) -> Self {
        assert!(BUFFERS == 1 || BUFFERS == QUEUE_SIZE);
        Self {
            pins,
            index,
            cursor: Cursor::new(),
        }
    }

    fn data(&self, head: usize) -> *mut u8 {
        let offset = if BUFFERS == 1 { 0 } else { head };
        // SAFETY: the head is a private cursor output, and each data pin
        // belongs permanently to this queue.
        unsafe { addr_of_mut!((*self.pins).data[offset].value).cast::<u8>() }
    }

    /// Start a buffer use. Only the writable RX ring can have multiple uses
    /// outstanding, and each descriptor names its distinct data page.
    fn post(&mut self, len: usize, write: bool) {
        assert!((1..=NET_BUFFER).contains(&len));
        let (head, index) = self.cursor.reserve(BUFFERS).expect("VirtIO queue is full");
        let data = self.data(head);
        let flags = if write { BUFFER_WRITABLE } else { 0 };
        let pins = self.pins;
        // SAFETY: reserve ensures head is no longer device-owned. No shared
        // Rust reference into DMA memory is created.
        unsafe {
            let descriptor = addr_of_mut!((*pins).desc.value[head]);
            write_volatile(
                descriptor,
                Descriptor {
                    address: (data.addr() as u64).to_le(),
                    len: (len as u32).to_le(),
                    flags: flags.to_le(),
                    next: 0,
                },
            );
            write_volatile(
                addr_of_mut!((*pins).avail.value.ring[head]),
                (head as u16).to_le(),
            );
            barrier();
            write_volatile(addr_of_mut!((*pins).avail.value.index), index.to_le());
        }
    }

    fn complete(&mut self) -> Option<(usize, usize)> {
        let pins = self.pins;
        // SAFETY: only the device writes this field. The observation of the
        // index and the subsequent data reads use volatile accesses.
        let index = u16::from_le(unsafe { read_volatile(addr_of_mut!((*pins).used.value.index)) });
        let slot = self
            .cursor
            .observe(index)
            .expect("VirtIO unexpected used index")?;
        barrier();
        // SAFETY: the observed used index covers this element and the QEMU
        // profile orders the used record and DMA data before that index.
        let used = unsafe { read_volatile(addr_of_mut!((*pins).used.value.ring[slot])) };
        let head = self
            .cursor
            .retire(u32::from_le(used.id))
            .expect("VirtIO unexpected used head");
        Some((head, u32::from_le(used.len) as usize))
    }

    #[cfg(not(test))]
    fn wait(&mut self, device: &Device) -> (usize, usize) {
        let limit = deadline();
        loop {
            device.check_live();
            if let Some(done) = self.complete() {
                device.ack_used();
                return done;
            }
            wait_step(limit, "VirtIO completion timed out");
        }
    }
}

#[cfg(not(test))]
impl Device {
    fn ack_used(&self) {
        if self.read(Reg::InterruptStatus) & IRQ_USED != 0 {
            self.write(Reg::InterruptAck, IRQ_USED);
        }
    }
}

#[cfg(not(test))]
pub(crate) struct Nic {
    device: Device,
    rx: Queue<QUEUE_SIZE>,
    tx: Queue<1>,
}

#[cfg(not(test))]
impl Nic {
    pub(crate) fn receive(&mut self, out: &mut [u8; ETH_MAX]) -> Option<usize> {
        self.device.check_live();
        if self.device.read(Reg::InterruptStatus) & IRQ_CONFIG != 0 {
            self.device.validate_mac();
            self.device.write(Reg::InterruptAck, IRQ_CONFIG);
        }
        let (head, length) = self.rx.complete()?;
        assert!(
            (NET_HEADER..=NET_BUFFER).contains(&length),
            "VirtIO RX length"
        );
        let buffer = self.rx.data(head);
        let mut header = [0; NET_HEADER];
        // SAFETY: the exact used entry has released this page and already
        // bounded the bytes read here. RX is reposted only after the copies.
        unsafe { read_bytes(buffer, &mut header) };
        let len = rx_payload(length, &header).expect("VirtIO RX header");
        if len >= ETH_HEADER {
            // SAFETY: length includes the validated header and payload.
            unsafe { read_bytes(buffer.add(NET_HEADER), &mut out[..len]) };
        }
        self.rx.post(NET_BUFFER, true);
        self.device.notify(RX_QUEUE);
        self.device.ack_used();
        (len >= ETH_HEADER).then_some(len)
    }

    pub(crate) fn transmit(&mut self, frame: &[u8]) {
        assert!(
            (ETH_HEADER..=ETH_MAX).contains(&frame.len()),
            "VirtIO TX length"
        );
        self.device.check_live();
        assert!(self.tx.cursor.is_idle());
        let buffer = self.tx.data(0);
        // SAFETY: the previous synchronous send is retired and no other
        // descriptor targets TX storage. The buffer is large enough.
        unsafe {
            write_bytes(buffer, &[0; NET_HEADER]);
            write_bytes(buffer.add(NET_HEADER), frame);
        }
        self.tx.post(NET_HEADER + frame.len(), false);
        self.device.notify(TX_QUEUE);
        let (_, length) = self.tx.wait(&self.device);
        assert_eq!(length, 0, "VirtIO TX reported a write to read-only DMA");
    }

    pub(crate) fn stop(&mut self) {
        self.device.reset(&[RX_QUEUE, TX_QUEUE]);
    }
}

fn rx_payload(length: usize, header: &[u8; NET_HEADER]) -> Result<usize, Invalid> {
    if !(NET_HEADER..=NET_BUFFER).contains(&length) {
        return Err(Invalid::Length);
    }
    // The pinned QEMU usernet receive path can leave num_buffers at zero
    // with merging disabled. The split-ring receipt covers exactly one
    // descriptor in this profile. Neither 0 nor 1 changes the header size.
    let buffers = u16::from_le_bytes([header[10], header[11]]);
    if header[0] & 0x07 != 0 || header[1] != 0 || buffers > 1 {
        return Err(Invalid::Header);
    }
    Ok(length - NET_HEADER)
}

#[cfg(not(test))]
pub(crate) struct Rng {
    device: Device,
    queue: Queue<1>,
}

#[cfg(not(test))]
impl Rng {
    pub(crate) fn fill(&mut self, mut out: &mut [u8]) -> Result<(), i32> {
        if !self.device.enabled {
            return Err(ENODEV);
        }
        while !out.is_empty() {
            self.device.check_live();
            let request = out.len().min(ENTROPY_CHUNK);
            self.queue.post(request, true);
            self.device.notify(RNG_QUEUE);
            let (head, count) = self.queue.wait(&self.device);
            assert!((1..=request).contains(&count), "VirtIO entropy length");
            let buffer = self.queue.data(head);
            // SAFETY: this request is retired and count lies inside the
            // exact writable extent that was posted. Erase the consumed copy.
            unsafe {
                read_bytes(buffer, &mut out[..count]);
                write_bytes(buffer, &[0; ENTROPY_CHUNK][..count]);
            }
            out = &mut out[count..];
        }
        Ok(())
    }

    pub(crate) fn stop(&mut self) {
        self.device.reset(&[RNG_QUEUE]);
    }
}

#[cfg(not(test))]
unsafe fn read_bytes(source: *const u8, target: &mut [u8]) {
    for (idx, byte) in target.iter_mut().enumerate() {
        // SAFETY: the caller owns the extent and has bounded this copy.
        *byte = unsafe { read_volatile(source.add(idx)) };
    }
}

#[cfg(not(test))]
unsafe fn write_bytes(target: *mut u8, source: &[u8]) {
    for (idx, &byte) in source.iter().enumerate() {
        // SAFETY: the caller owns the extent and has bounded this copy.
        unsafe { write_volatile(target.add(idx), byte) };
    }
}

/// Claim the two admitted VirtIO devices for this boot.
///
/// # Safety
///
/// The unique entry on the sole PE calls once, before any EL0 execution.
/// The launcher must provide the pinned QEMU virt-10.0 topology and must
/// exclude extra DMA masters, reset/replay/hotplug and host-side device
/// alteration. The transport aperture must be Device-nGnRnE XN, and static
/// pins must be identity-mapped, coherent Normal RAM, private to this owner.
#[cfg(not(test))]
pub(crate) unsafe fn claim() -> (Nic, Rng) {
    let claimed = addr_of_mut!(CLAIMED);
    // SAFETY: only the boot entry accesses the claim flag, with no other
    // PE or exception entering this module.
    unsafe {
        assert!(!read_volatile(claimed), "VirtIO already claimed");
        write_volatile(claimed, true);
    }
    let mut net = None;
    let mut rng = None;
    for slot in 0..TRANSPORTS {
        let device = Device {
            base: TRANSPORT_BASE + slot * TRANSPORT_STRIDE,
            enabled: false,
        };
        if device.read(Reg::Magic) != MAGIC || device.read(Reg::Version) != 2 {
            continue;
        }
        match device.read(Reg::DeviceId) {
            0 => continue,
            NET if net.is_none() => net = Some(device),
            ENTROPY if rng.is_none() => rng = Some(device),
            _ => panic!("VirtIO unexpected or duplicate device"),
        }
    }
    let mut device = net.expect("VirtIO net device missing");
    let mut rng_device = rng.expect("VirtIO entropy device missing");
    assert_eq!(device.read(Reg::VendorId), QEMU_VENDOR);
    assert_eq!(rng_device.read(Reg::VendorId), QEMU_VENDOR);

    // SAFETY: the unique claim assigns each static allocation to exactly
    // one device and one queue. No other module can access these pins.
    let (rx, tx, queue) = unsafe {
        (
            Queue::new(addr_of_mut!(RX), RX_QUEUE),
            Queue::new(addr_of_mut!(TX), TX_QUEUE),
            Queue::new(addr_of_mut!(ENTROPY_QUEUE), RNG_QUEUE),
        )
    };

    device.configure(NET_MAC, &[RX_QUEUE, TX_QUEUE]);
    rng_device.configure(0, &[RNG_QUEUE]);
    device.validate_mac();
    device.setup_queue(&rx);
    device.setup_queue(&tx);
    rng_device.setup_queue(&queue);
    device.enable();
    rng_device.enable();
    let mut nic = Nic { device, rx, tx };
    for _ in 0..QUEUE_SIZE {
        nic.rx.post(NET_BUFFER, true);
    }
    nic.device.notify(RX_QUEUE);
    (
        nic,
        Rng {
            device: rng_device,
            queue,
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn receive_cursor_reserves_each_head_then_reuses_only_after_retirement() {
        let mut cursor = Cursor::new();
        for head in 0..QUEUE_SIZE {
            assert_eq!(cursor.reserve(QUEUE_SIZE), Ok((head, head as u16 + 1)));
        }
        assert_eq!(cursor.reserve(QUEUE_SIZE), Err(Invalid::Full));
        assert_eq!(cursor.observe(3), Ok(Some(0)));
        assert_eq!(cursor.retire(0), Ok(0));
        assert_eq!(cursor.observe(3), Ok(Some(1)));
        assert_eq!(cursor.retire(0), Err(Invalid::Identity));
        assert_eq!(cursor.retire(2), Err(Invalid::Identity));
        assert_eq!(cursor.retire(1), Ok(1));
        assert_eq!(cursor.retire(2), Ok(2));
        assert_eq!(cursor.observe(3), Ok(None));
        assert_eq!(cursor.reserve(QUEUE_SIZE), Ok((0, 9)));
        assert_eq!(cursor.reserve(QUEUE_SIZE), Ok((1, 10)));
        assert_eq!(cursor.observe(11), Err(Invalid::Index));
        assert_eq!(cursor.observe(2), Err(Invalid::Index));
    }

    #[test]
    fn single_request_rejects_duplicate_head_and_handles_the_16_bit_wrap() {
        let mut cursor = Cursor::empty_at(u16::MAX as u64);
        assert_eq!(cursor.reserve(1), Ok((7, 0)));
        assert_eq!(cursor.reserve(1), Err(Invalid::Full));
        assert_eq!(cursor.observe(u16::MAX), Ok(None));
        assert_eq!(cursor.observe(0), Ok(Some(7)));
        assert_eq!(cursor.retire(6), Err(Invalid::Identity));
        assert_eq!(cursor.retire(7), Ok(7));
        assert_eq!(cursor.observe(u16::MAX), Err(Invalid::Index));
        assert_eq!(cursor.retire(7), Err(Invalid::Identity));
        assert_eq!(cursor.reserve(1), Ok((0, 1)));
        assert_eq!(cursor.observe(1), Ok(Some(0)));
        assert_eq!(cursor.retire(7), Err(Invalid::Identity));
        assert_eq!(cursor.retire(0), Ok(0));
    }

    #[test]
    fn counter_exhaustion_preserves_the_last_outstanding_head() {
        for capacity in [1, QUEUE_SIZE] {
            let mut cursor = Cursor::empty_at(u64::MAX - 1);
            assert!(cursor.is_idle());
            assert_eq!(cursor.reserve(capacity), Ok((6, u16::MAX)));
            assert!(!cursor.is_idle());
            let refusal = if capacity == 1 {
                Invalid::Full
            } else {
                Invalid::Counter
            };
            assert_eq!(cursor.reserve(capacity), Err(refusal));
            assert_eq!(cursor.observe(0), Err(Invalid::Index));
            assert_eq!(cursor.observe(u16::MAX), Ok(Some(6)));
            assert_eq!(cursor.retire(0x1_0006), Err(Invalid::Identity));
            assert_eq!(cursor.observe(u16::MAX), Ok(Some(6)));
            assert_eq!(cursor.retire(6), Ok(6));
            assert!(cursor.is_idle());
            assert_eq!(cursor.reserve(capacity), Err(Invalid::Counter));
            assert_eq!(cursor.observe(u16::MAX), Ok(None));
            assert_eq!(cursor.retire(7), Err(Invalid::Identity));
        }
    }

    #[test]
    fn receive_header_checks_length_direction_and_no_merge() {
        let mut header = [0; NET_HEADER];
        assert_eq!(rx_payload(NET_HEADER + ETH_HEADER, &header), Ok(ETH_HEADER));
        header[10] = 1;
        assert_eq!(rx_payload(NET_HEADER + ETH_HEADER, &header), Ok(ETH_HEADER));
        assert_eq!(rx_payload(NET_BUFFER, &header), Ok(ETH_MAX));
        assert_eq!(rx_payload(NET_HEADER - 1, &header), Err(Invalid::Length));
        assert_eq!(rx_payload(NET_BUFFER + 1, &header), Err(Invalid::Length));
        header[10] = 2;
        assert_eq!(rx_payload(NET_BUFFER, &header), Err(Invalid::Header));
        header[10] = 1;
        for flag in [1, 2, 4] {
            header[0] = flag;
            assert_eq!(rx_payload(NET_BUFFER, &header), Err(Invalid::Header));
        }
        header[0] = 0x80;
        assert_eq!(rx_payload(NET_BUFFER, &header), Ok(ETH_MAX));
        header[1] = 1;
        assert_eq!(rx_payload(NET_BUFFER, &header), Err(Invalid::Header));
    }

    #[test]
    fn split_ring_publishes_direction_extent_and_only_the_index_releases_a_head() {
        let mut pins = Pinned::<1>::ZERO;
        let ptr = &raw mut pins;
        // SAFETY: the test owns the storage and this queue has no hardware.
        let mut queue = unsafe { Queue::new(ptr, RNG_QUEUE) };
        queue.post(ENTROPY_CHUNK, true);
        // SAFETY: this test supplies inert used-ring bytes through raw
        // pointers to model a device without giving the driver a second pin.
        unsafe {
            let desc = read_volatile(addr_of_mut!((*ptr).desc.value[0]));
            assert_eq!(desc.address, (queue.data(0).addr() as u64).to_le());
            assert_eq!(desc.len, (ENTROPY_CHUNK as u32).to_le());
            assert_eq!(desc.flags, BUFFER_WRITABLE.to_le());
            assert_eq!(desc.next, 0);
            assert_eq!(
                read_volatile(addr_of_mut!((*ptr).avail.value.index)),
                1u16.to_le()
            );
            write_volatile(
                addr_of_mut!((*ptr).used.value.ring[0]),
                UsedElem {
                    id: 0,
                    len: 16u32.to_le(),
                },
            );
            assert_eq!(queue.complete(), None);
            write_volatile(addr_of_mut!((*ptr).used.value.index), 1u16.to_le());
            assert_eq!(queue.complete(), Some((0, 16)));
            assert_eq!(queue.complete(), None);
            queue.post(32, false);
            let desc = read_volatile(addr_of_mut!((*ptr).desc.value[1]));
            assert_eq!(desc.address, (queue.data(1).addr() as u64).to_le());
            assert_eq!(desc.len, 32u32.to_le());
            assert_eq!(desc.flags, 0);
        }
    }
}
