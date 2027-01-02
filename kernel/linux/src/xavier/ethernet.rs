//! CPU 0 owns the factory Ethernet address, EQOS registers and these
//! private coherent DMA pages until reset. No packet can select an address.
use super::{
    Uart,
    ports::{bpmp, host::Bus},
    runtime,
};
use crate::net::Ethernet;
use bpmp::Io;
use core::{
    mem::MaybeUninit,
    ptr::{read_volatile, write_volatile},
};
use keruba_linux::xavier::{storage_map, storage_window};

#[path = "../../../xavier/eqos.rs"]
mod eqos;
#[path = "../../../xavier/eqos_ring.rs"]
mod eqos_ring;

#[repr(align(4096))]
struct Dma([u32; eqos::DMA_BYTES / 4]);
static mut DMA: Dma = Dma([0; eqos::DMA_BYTES / 4]);
static mut DRIVER: MaybeUninit<Driver> = MaybeUninit::uninit();

struct Hardware {
    bus: Bus,
    data: *mut u32,
}
impl Hardware {
    fn word(&self, offset: usize) -> *mut u32 {
        assert!(offset < eqos::DMA_BYTES && offset & 3 == 0);
        self.data.wrapping_add(offset / 4)
    }
}

impl Io for Hardware {
    fn read(&mut self, pa: usize) -> u32 {
        self.bus.read(pa)
    }
    fn write(&mut self, pa: usize, val: u32) {
        self.bus.write(pa, val)
    }
    fn barrier(&mut self) {
        self.bus.barrier()
    }
    fn delay_us(&mut self, us: u32) {
        self.bus.delay_us(us)
    }
}

impl eqos::Host for Hardware {
    fn base(&self) -> u64 {
        self.data.addr() as u64
    }
    fn load(&mut self, offset: usize) -> u32 {
        // SAFETY: aligned in the dedicated coherent region. DMA
        // ownership is checked before the driver reads frame contents.
        u32::from_le(unsafe { read_volatile(self.word(offset)) })
    }
    fn store(&mut self, offset: usize, value: u32) {
        // SAFETY: CPU-owned word in the same permanently pinned area.
        unsafe { write_volatile(self.word(offset), value.to_le()) }
    }
}

struct Driver(eqos::Port<Hardware>);

impl Ethernet for Driver {
    fn mac(&self) -> [u8; 6] {
        self.0.mac()
    }
    fn receive(&mut self, out: &mut [u8; 1536]) -> Option<usize> {
        self.0.receive(out)
    }
    fn can_transmit(&mut self) -> bool {
        self.0.can_transmit()
    }
    fn transmit(&mut self, data: &[u8]) -> bool {
        let queued = self.0.transmit(data);
        if !queued {
            self.0.counts.tx_errors += 1;
        }
        queued
    }
    fn stop(&mut self) {
        let status = self.0.status();
        let result = self.0.stop();
        let c = &self.0.counts;
        runtime::driver_log(format_args!(
            "Keruba EQOS rx={} tx={} dropped={} tx_errors={} dma={status:#x} stop={result:?}\n",
            c.rx, c.tx, c.rx_dropped, c.tx_errors
        ));
    }
}

/// # Safety
/// Only once on the boot CPU with validated Xavier mappings. The BPMP
/// channel is polled synchronously here, with no other requests in flight.
pub(super) unsafe fn claim(
    counter_hz: u64,
    mac: Option<[u8; 6]>,
    uart: &Uart,
) -> Result<&'static mut dyn Ethernet, i32> {
    let mac = mac.ok_or(19)?;
    // SAFETY: privileged scratch aliases from the validated DT. The
    // linker places DMA in the identity-mapped part of the kernel image.
    let hw = unsafe {
        Hardware {
            bus: Bus::new(counter_hz, |pa| {
                storage_window::alias(pa).expect("EQOS register")
            }),
            data: (&raw mut DMA.0).cast(),
        }
    };
    let (port, link) = eqos::Port::open(hw, mac).map_err(|err| {
        uart.write_args(format_args!("Keruba EQOS initialization {err:?}\n"));
        5
    })?;
    uart.write_args(format_args!(
        "Keruba EQOS Marvell 88E151x rev {} RGMII-ID {} Mb/s full duplex\n",
        link.revision, link.speed
    ));
    // SAFETY: unique boot-time initialization. No other references
    // to the driver are created and it is never moved or reclaimed.
    let slot = (&raw mut DRIVER).cast::<Driver>();
    unsafe {
        slot.write(Driver(port));
        Ok(&mut *slot)
    }
}
