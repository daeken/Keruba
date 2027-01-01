//! Polled VirtIO 1.2 for the optional QEMU disk and network profiles.
//!
//! The admitted launcher and QEMU are trusted for coherent guest-physical
//! DMA, completion ordering, and access limited to posted descriptors.
//! Device interrupts stay masked. CPU 0 claims and services the queues.
//! Their statically pinned storage remains outside the user frame pool for
//! the whole boot, including after a successful device reset.
#![allow(unsafe_code)]

use core::ptr::{addr_of_mut, read_volatile, write_volatile};

#[cfg_attr(not(any(keruba_network, test)), allow(dead_code))]
#[path = "virtqueue.rs"]
mod cursor;
#[cfg(any(keruba_network, test))]
use cursor::Invalid;
use cursor::{Cursor, QUEUE_SIZE};

#[cfg(any(feature = "disk", test))]
#[path = "virtio_block.rs"]
mod block;
#[cfg(feature = "disk")]
pub(crate) use block::BlockTimeout;
#[cfg(all(feature = "disk", not(test)))]
pub(crate) use block::{Block, claim_block};

#[cfg(all(not(keruba_x86), not(test)))]
#[path = "virtio/mmio.rs"]
mod mmio;
#[cfg(all(not(keruba_x86), not(test)))]
use mmio as transport;
#[cfg(keruba_x86)]
#[path = "virtio/pci.rs"]
mod pci;
#[cfg(all(keruba_x86, not(test)))]
use pci as transport;
#[cfg(all(keruba_x86, feature = "bootstrap", not(test)))]
pub(crate) use pci::{bind_bootstrap_aperture, bootstrap_aperture};

#[cfg(keruba_network)]
const NET: u32 = 1;
#[cfg(feature = "disk")]
const BLOCK: u32 = 2;
#[cfg(keruba_network)]
const ENTROPY: u32 = 4;
#[cfg(keruba_network)]
const MAC: [u8; 6] = [0x52, 0x54, 0x00, 0x12, 0x34, 0x56];

const ACKNOWLEDGE: u32 = 1;
const DRIVER: u32 = 2;
const DRIVER_OK: u32 = 4;
const FEATURES_OK: u32 = 8;
const LIVE: u32 = ACKNOWLEDGE | DRIVER | FEATURES_OK | DRIVER_OK;
const VERSION_1: u32 = 1; // bit 32, in feature word 1
#[cfg(keruba_network)]
const NET_MAC: u32 = 1 << 5;
const IRQ_USED: u32 = 1;
const IRQ_CONFIG: u32 = 2;

const BUFFER_WRITABLE: u16 = 2;
const NO_INTERRUPT: u16 = 1;
#[cfg(keruba_network)]
const RX_QUEUE: u32 = 0;
#[cfg(keruba_network)]
const TX_QUEUE: u32 = 1;
#[cfg(any(keruba_network, test))]
const RNG_QUEUE: u32 = 0;
#[cfg(any(keruba_network, test))]
const ETH_HEADER: usize = 14;
#[cfg(any(keruba_network, test))]
const NET_HEADER: usize = 12;
#[cfg(any(keruba_network, test))]
const ETH_MAX: usize = 1536;
#[cfg(any(keruba_network, test))]
const NET_BUFFER: usize = NET_HEADER + ETH_MAX;
#[cfg(any(keruba_network, test))]
const ENTROPY_CHUNK: usize = 256;
const WAIT_NS: u64 = 2_000_000_000;
const EIO: i32 = 5;
const ENODEV: i32 = 19;
const EOPNOTSUPP: i32 = 95;
const ETIMEDOUT: i32 = 110;

#[derive(Clone, Copy)]
#[repr(usize)]
#[cfg(not(test))]
enum Reg {
    Features = 0x010,
    FeaturesSel = 0x014,
    DriverFeatures = 0x020,
    DriverFeaturesSel = 0x024,
    QueueSel = 0x030,
    QueueNumMax = 0x034,
    QueueNum = 0x038,
    QueueReady = 0x044,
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
    transport: transport::Transport,
    enabled: bool,
}

#[cfg(not(test))]
impl Device {
    fn open(endpoint: transport::Endpoint) -> Result<Self, i32> {
        Ok(Self {
            transport: endpoint.open()?,
            enabled: false,
        })
    }

    fn read(&self, reg: Reg) -> u32 {
        self.transport.read(reg)
    }

    fn write(&self, reg: Reg, value: u32) {
        self.transport.write(reg, value);
    }

    fn configure(&mut self, required: u32, optional: u32, queues: &[u32]) -> Result<u32, i32> {
        self.reset(queues)?;
        self.write(Reg::Status, ACKNOWLEDGE);
        self.write(Reg::Status, ACKNOWLEDGE | DRIVER);
        self.write(Reg::FeaturesSel, 0);
        let offered = self.read(Reg::Features);
        self.write(Reg::FeaturesSel, 1);
        if offered & required != required || self.read(Reg::Features) & VERSION_1 == 0 {
            return Err(EOPNOTSUPP);
        }
        let features = offered & (required | optional);
        self.write(Reg::DriverFeaturesSel, 0);
        self.write(Reg::DriverFeatures, features);
        self.write(Reg::DriverFeaturesSel, 1);
        self.write(Reg::DriverFeatures, VERSION_1);
        let status = ACKNOWLEDGE | DRIVER | FEATURES_OK;
        self.write(Reg::Status, status);
        if self.read(Reg::Status) != status {
            return Err(EIO);
        }
        Ok(features)
    }

    #[cfg(keruba_network)]
    fn validate_mac(&self) {
        let limit = deadline();
        loop {
            let before = self.read(Reg::ConfigGeneration);
            let actual = core::array::from_fn(|i| {
                self.transport
                    .config_byte(i)
                    .expect("VirtIO MAC config window")
            });
            if self.read(Reg::ConfigGeneration) == before {
                assert_eq!(MAC, actual, "VirtIO unexpected MAC");
                break;
            }
            wait_step(limit).expect("VirtIO unstable MAC configuration");
        }
    }

    fn enable(&mut self) -> Result<(), i32> {
        barrier();
        self.write(Reg::Status, LIVE);
        if self.read(Reg::Status) != LIVE {
            return Err(EIO);
        }
        self.enabled = true;
        Ok(())
    }

    fn setup_queue(&mut self, queue: &SplitQueue) -> Result<(), i32> {
        self.write(Reg::QueueSel, queue.index);
        if self.read(Reg::QueueReady) != 0 || self.read(Reg::QueueNumMax) < QUEUE_SIZE as u32 {
            return Err(EIO);
        }
        #[cfg(keruba_x86)]
        self.transport.setup_notify(queue.index)?;
        self.write(Reg::QueueNum, QUEUE_SIZE as u32);
        #[cfg(keruba_x86)]
        if self.read(Reg::QueueNumMax) != QUEUE_SIZE as u32 {
            return Err(EIO);
        }
        let pins = queue.pins;
        // SAFETY: claim reserved the three ring pages exclusively for this
        // queue. Only their guest-physical addresses go to the device.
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
        // QEMU resolves the DMA mappings as soon as QueueEnable is written.
        #[cfg(keruba_x86)]
        self.transport.set_bus_master(true)?;
        self.write(Reg::QueueReady, 1);
        if self.read(Reg::QueueReady) != 1 {
            return Err(EIO);
        }
        Ok(())
    }

    fn write_address<T>(&self, lo: Reg, hi: Reg, addr: *mut T) {
        let address = dma_address(addr, core::mem::size_of::<T>());
        self.write(lo, address as u32);
        self.write(hi, (address >> 32) as u32);
    }

    fn notify(&self, queue: u32) {
        barrier();
        self.transport.notify(queue);
    }

    fn check_live(&self) -> Result<(), i32> {
        if !self.enabled {
            return Err(ENODEV);
        }
        if self.read(Reg::Status) != LIVE {
            return Err(EIO);
        }
        Ok(())
    }

    fn reset(&mut self, queues: &[u32]) -> Result<(), i32> {
        self.enabled = false;
        barrier();
        self.write(Reg::Status, 0);
        let reset = self.wait_reset(queues);
        #[cfg(keruba_x86)]
        let reset = reset.and(self.transport.set_bus_master(false));
        reset
    }

    fn wait_reset(&mut self, queues: &[u32]) -> Result<(), i32> {
        let limit = deadline();
        while self.read(Reg::Status) != 0 {
            wait_step(limit)?;
        }
        barrier();
        for &queue in queues {
            self.write(Reg::QueueSel, queue);
            if self.read(Reg::QueueReady) != 0 {
                return Err(EIO);
            }
        }
        #[cfg(keruba_x86)]
        self.transport.clear_pending();
        if self.read(Reg::InterruptStatus) & (IRQ_USED | IRQ_CONFIG) != 0 {
            return Err(EIO);
        }
        barrier();
        Ok(())
    }
}

#[cfg(all(not(keruba_x86), not(test)))]
fn barrier() {
    // This full-system DSB is also a compiler memory barrier. Coherence
    // beyond the CPU is supplied by the fixed QEMU Normal RAM profile.
    arch_aarch64::cpu::full_barrier();
}

#[cfg(all(keruba_x86, not(test)))]
fn barrier() {
    // An x86 full fence orders coherent DMA memory and uncached PCI MMIO.
    core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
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
fn wait_step(limit: u64) -> Result<(), i32> {
    if crate::memory::nanos() >= limit {
        #[cfg(feature = "diagnostics")]
        crate::diagnostics::timeout();
        return Err(ETIMEDOUT);
    }
    core::hint::spin_loop();
    Ok(())
}

#[repr(C, align(4096))]
struct Page<T> {
    value: T,
}

fn dma_address<T>(ptr: *mut T, len: usize) -> u64 {
    #[cfg(all(keruba_x86, not(test)))]
    let address = x86_dma_address(ptr.addr(), len).expect("VirtIO DMA extent");
    #[cfg(any(not(keruba_x86), test))]
    let address = {
        let _ = len;
        ptr.addr()
    };
    address as u64
}

#[cfg(keruba_x86)]
fn x86_dma_address(virtual_address: usize, len: usize) -> Option<usize> {
    const KERNEL_OFFSET: usize = 0x4000_0000;
    const RAM_END: usize = 512 * 1024 * 1024;
    let physical = virtual_address.checked_sub(KERNEL_OFFSET)?;
    if physical == 0 || len == 0 || physical.checked_add(len)? > RAM_END {
        return None;
    }
    Some(physical)
}

#[derive(Clone, Copy)]
#[repr(C)]
struct Descriptor {
    address: u64,
    len: u32,
    flags: u16,
    next: u16,
}

impl Descriptor {
    fn new<T>(address: *mut T, len: usize, writable: bool) -> Self {
        Self {
            address: dma_address(address, len).to_le(),
            len: (len as u32).to_le(),
            flags: if writable { BUFFER_WRITABLE.to_le() } else { 0 },
            next: 0,
        }
    }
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
struct Rings {
    desc: Page<[Descriptor; QUEUE_SIZE]>,
    avail: Page<Avail>,
    used: Page<Used>,
}

impl Rings {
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
    };
}

#[cfg(any(keruba_network, test))]
#[repr(C)]
struct Pinned<const BUFFERS: usize> {
    rings: Rings,
    data: [Page<[u8; NET_BUFFER]>; BUFFERS],
}

#[cfg(any(keruba_network, test))]
impl<const BUFFERS: usize> Pinned<BUFFERS> {
    const ZERO: Self = Self {
        rings: Rings::ZERO,
        data: [const {
            Page {
                value: [0; NET_BUFFER],
            }
        }; BUFFERS],
    };
}

#[cfg(all(keruba_network, not(test)))]
static mut RX: Pinned<QUEUE_SIZE> = Pinned::ZERO;
#[cfg(all(keruba_network, not(test)))]
static mut TX: Pinned<1> = Pinned::ZERO;
#[cfg(all(keruba_network, not(test)))]
static mut ENTROPY_QUEUE: Pinned<1> = Pinned::ZERO;
#[cfg(all(keruba_network, not(test)))]
static mut NETWORK_CLAIMED: bool = false;

const _: () = {
    assert!(QUEUE_SIZE.is_power_of_two());
    assert!(core::mem::size_of::<Descriptor>() == 16);
    assert!(core::mem::size_of::<UsedElem>() == 8);
    assert!(core::mem::offset_of!(Avail, ring) == 4);
    assert!(core::mem::offset_of!(Used, ring) == 4);
    assert!(core::mem::size_of::<Rings>() == 3 * 4096);
};

#[cfg(any(keruba_network, test))]
const _: () = {
    assert!(core::mem::size_of::<Pinned<QUEUE_SIZE>>() == (QUEUE_SIZE + 3) * 4096);
    assert!(core::mem::size_of::<Pinned<1>>() == 4 * 4096);
};

struct SplitQueue {
    pins: *mut Rings,
    index: u32,
    cursor: Cursor,
}

impl SplitQueue {
    /// The caller supplies the unique permanent pin for this queue.
    unsafe fn new(pins: *mut Rings, index: u32) -> Self {
        Self {
            pins,
            index,
            cursor: Cursor::new(),
        }
    }

    /// Multi-descriptor requests use the queue with one request in flight.
    fn reserve(&mut self, capacity: usize) -> Result<(usize, u16), i32> {
        self.cursor.reserve(capacity).map_err(|_| EIO)
    }

    /// Publish the just-reserved head and up to one ring of descriptors.
    /// The caller uses capacity one for any chain with multiple descriptors.
    fn publish(&mut self, head: usize, index: u16, descriptors: &[Descriptor]) {
        const NEXT: u16 = 1;
        let pins = self.pins;
        // SAFETY: the reservation owns the descriptor slots. RX can have
        // more than one outstanding head and uses single descriptors only.
        // No shared Rust reference into DMA memory is created.
        unsafe {
            for (offset, &descriptor) in descriptors.iter().enumerate() {
                let slot = (head + offset) % QUEUE_SIZE;
                let mut descriptor = descriptor;
                if offset + 1 < descriptors.len() {
                    descriptor.flags |= NEXT.to_le();
                    descriptor.next = (((slot + 1) % QUEUE_SIZE) as u16).to_le();
                }
                write_volatile(addr_of_mut!((*pins).desc.value[slot]), descriptor);
            }
            write_volatile(
                addr_of_mut!((*pins).avail.value.ring[head]),
                (head as u16).to_le(),
            );
            barrier();
            write_volatile(addr_of_mut!((*pins).avail.value.index), index.to_le());
        }
    }

    fn complete(&mut self) -> Result<Option<(usize, usize)>, i32> {
        let pins = self.pins;
        // SAFETY: only the device writes this field. The observation of the
        // index and the subsequent data reads use volatile accesses.
        let index = u16::from_le(unsafe { read_volatile(addr_of_mut!((*pins).used.value.index)) });
        let Some(slot) = self.cursor.observe(index).map_err(|_| EIO)? else {
            return Ok(None);
        };
        barrier();
        // SAFETY: the observed used index covers this element and the QEMU
        // profile orders the used record and DMA data before that index.
        let used = unsafe { read_volatile(addr_of_mut!((*pins).used.value.ring[slot])) };
        let head = self.cursor.retire(u32::from_le(used.id)).map_err(|_| EIO)?;
        Ok(Some((head, u32::from_le(used.len) as usize)))
    }
}

#[cfg(any(keruba_network, test))]
struct Queue<const BUFFERS: usize> {
    pins: *mut Pinned<BUFFERS>,
    ring: SplitQueue,
}

#[cfg(any(keruba_network, test))]
impl<const BUFFERS: usize> Queue<BUFFERS> {
    /// The caller supplies the unique permanent pin for this queue.
    unsafe fn new(pins: *mut Pinned<BUFFERS>, index: u32) -> Self {
        assert!(BUFFERS == 1 || BUFFERS == QUEUE_SIZE);
        // SAFETY: claim supplies the exclusive ring pages within the same pin.
        let ring = unsafe { SplitQueue::new(addr_of_mut!((*pins).rings), index) };
        Self { pins, ring }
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
        let (head, index) = self.ring.reserve(BUFFERS).expect("VirtIO queue is full");
        let descriptor = Descriptor::new(self.data(head), len, write);
        self.ring.publish(head, index, &[descriptor]);
    }

    fn complete(&mut self) -> Option<(usize, usize)> {
        self.ring.complete().expect("VirtIO unexpected used entry")
    }

    #[cfg(all(keruba_network, not(test)))]
    fn wait(&mut self, device: &Device) -> (usize, usize) {
        let limit = deadline();
        loop {
            device.check_live().expect("VirtIO device left live state");
            if let Some(done) = self.complete() {
                device.ack_used();
                return done;
            }
            wait_step(limit).expect("VirtIO completion timed out");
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

#[cfg(all(keruba_network, not(test)))]
pub(crate) struct Nic {
    device: Device,
    rx: Queue<QUEUE_SIZE>,
    tx: Queue<1>,
}

#[cfg(all(keruba_network, not(test)))]
impl Nic {
    pub(crate) fn receive(&mut self, out: &mut [u8; ETH_MAX]) -> Option<usize> {
        self.device
            .check_live()
            .expect("VirtIO device left live state");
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
        self.device
            .check_live()
            .expect("VirtIO device left live state");
        assert!(self.tx.ring.cursor.is_idle());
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
        self.device
            .reset(&[RX_QUEUE, TX_QUEUE])
            .expect("VirtIO net reset failed");
    }
}

#[cfg(any(keruba_network, test))]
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

#[cfg(all(keruba_network, not(test)))]
pub(crate) struct Rng {
    device: Device,
    queue: Queue<1>,
}

#[cfg(all(keruba_network, not(test)))]
impl Rng {
    pub(crate) fn fill(&mut self, mut out: &mut [u8]) -> Result<(), i32> {
        if !self.device.enabled {
            return Err(ENODEV);
        }
        while !out.is_empty() {
            self.device
                .check_live()
                .expect("VirtIO device left live state");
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
        self.device
            .reset(&[RNG_QUEUE])
            .expect("VirtIO entropy reset failed");
    }
}

unsafe fn read_bytes(source: *const u8, target: &mut [u8]) {
    for (idx, byte) in target.iter_mut().enumerate() {
        // SAFETY: the caller owns the extent and has bounded this copy.
        *byte = unsafe { read_volatile(source.add(idx)) };
    }
}

unsafe fn write_bytes(target: *mut u8, source: &[u8]) {
    for (idx, &byte) in source.iter().enumerate() {
        // SAFETY: the caller owns the extent and has bounded this copy.
        unsafe { write_volatile(target.add(idx), byte) };
    }
}

#[cfg(not(test))]
#[derive(Default)]
struct Devices {
    #[cfg(keruba_network)]
    net: Option<transport::Endpoint>,
    #[cfg(keruba_network)]
    rng: Option<transport::Endpoint>,
    #[cfg(feature = "disk")]
    block: Option<transport::Endpoint>,
}

/// Claim the admitted network and entropy devices for this boot.
///
/// # Safety
///
/// The unique CPU 0 boot entry calls once, before starting other CPUs or userspace.
/// The launcher must provide the fixed QEMU topology and exclude extra DMA
/// masters, reset/replay/hotplug and host-side device alteration. The
/// platform provides uncached privileged transport MMIO and coherent private
/// pins, translated to the guest-physical DMA addresses of this profile.
#[cfg(all(keruba_network, not(test)))]
pub(crate) unsafe fn claim() -> (Nic, Rng) {
    let claimed = addr_of_mut!(NETWORK_CLAIMED);
    // SAFETY: only the boot entry accesses the claim flag, with no other PE
    // or exception entering this module.
    unsafe {
        assert!(!read_volatile(claimed), "VirtIO network already claimed");
        write_volatile(claimed, true);
    }
    let found = transport::discover().expect("VirtIO invalid device topology");
    let mut device = Device::open(found.net.expect("VirtIO net device missing"))
        .expect("VirtIO net transport setup failed");
    let mut rng_device = Device::open(found.rng.expect("VirtIO entropy device missing"))
        .expect("VirtIO entropy transport setup failed");

    // SAFETY: the unique claim assigns each static allocation to exactly
    // one device and one queue. No other module can access these pins.
    let (rx, tx, queue) = unsafe {
        (
            Queue::new(addr_of_mut!(RX), RX_QUEUE),
            Queue::new(addr_of_mut!(TX), TX_QUEUE),
            Queue::new(addr_of_mut!(ENTROPY_QUEUE), RNG_QUEUE),
        )
    };

    device
        .configure(NET_MAC, 0, &[RX_QUEUE, TX_QUEUE])
        .expect("VirtIO net feature negotiation failed");
    rng_device
        .configure(0, 0, &[RNG_QUEUE])
        .expect("VirtIO entropy feature negotiation failed");
    device.validate_mac();
    device
        .setup_queue(&rx.ring)
        .expect("VirtIO RX queue setup failed");
    device
        .setup_queue(&tx.ring)
        .expect("VirtIO TX queue setup failed");
    rng_device
        .setup_queue(&queue.ring)
        .expect("VirtIO entropy queue setup failed");
    device.enable().expect("VirtIO net activation failed");
    rng_device
        .enable()
        .expect("VirtIO entropy activation failed");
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
    #[cfg(keruba_x86)]
    fn dma_uses_guest_physical_addresses_within_ram() {
        assert_eq!(x86_dma_address(0x4010_0000, 4096), Some(0x10_0000));
        assert_eq!(x86_dma_address(0x5fff_f000, 4096), Some(0x1fff_f000));
        assert_eq!(x86_dma_address(0x5fff_f000, 4097), None);
        assert_eq!(x86_dma_address(0x4010_0000, usize::MAX), None);
        assert_eq!(x86_dma_address(0x3fff_f000, 4096), None);
        assert_eq!(x86_dma_address(0x4000_0000, 4096), None);
        assert_eq!(x86_dma_address(0x4010_0000, 0), None);
    }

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
            let desc = read_volatile(addr_of_mut!((*ptr).rings.desc.value[0]));
            assert_eq!(desc.address, (queue.data(0).addr() as u64).to_le());
            assert_eq!(desc.len, (ENTROPY_CHUNK as u32).to_le());
            assert_eq!(desc.flags, BUFFER_WRITABLE.to_le());
            assert_eq!(desc.next, 0);
            assert_eq!(
                read_volatile(addr_of_mut!((*ptr).rings.avail.value.index)),
                1u16.to_le()
            );
            write_volatile(
                addr_of_mut!((*ptr).rings.used.value.ring[0]),
                UsedElem {
                    id: 0,
                    len: 16u32.to_le(),
                },
            );
            assert_eq!(queue.complete(), None);
            write_volatile(addr_of_mut!((*ptr).rings.used.value.index), 1u16.to_le());
            assert_eq!(queue.complete(), Some((0, 16)));
            assert_eq!(queue.complete(), None);
            queue.post(32, false);
            let desc = read_volatile(addr_of_mut!((*ptr).rings.desc.value[1]));
            assert_eq!(desc.address, (queue.data(1).addr() as u64).to_le());
            assert_eq!(desc.len, 32u32.to_le());
            assert_eq!(desc.flags, 0);
        }
    }
}
