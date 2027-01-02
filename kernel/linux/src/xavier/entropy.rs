//! PIO random bytes from the admitted R32 RNG1 bank. No DMA buffers and
//! no CPU-timer substitute. Only the boot CPU drives this interface.
use super::{
    Uart,
    ports::{bpmp, host::Bus},
    runtime,
};
use crate::net::{Devices, RandomSource};
use keruba_linux::xavier::{storage_map, storage_window};

#[path = "../../../xavier/rng1.rs"]
mod rng1;

struct Driver {
    bus: Bus,
    source: rng1::Generator,
}

impl RandomSource for Driver {
    fn fill(&mut self, out: &mut [u8]) -> Result<(), i32> {
        self.source.fill(&mut self.bus, out).map_err(|error| {
            if error != rng1::Error::Stopped {
                runtime::driver_log(format_args!("Keruba RNG1 stopped {error:?}\n"));
            }
            5
        })
    }

    fn stop(&mut self) {
        self.source.stop();
    }
}

/// # Safety
/// Once on CPU 0 after admitting the physical FDT and installing the
/// privileged device mappings. The BPMP mailbox must be idle.
pub(super) unsafe fn attach(
    devices: Devices,
    counter_hz: u64,
    available: bool,
    uart: &Uart,
) -> Devices {
    if !available {
        uart.write_line("Keruba RNG1 unavailable in device tree");
        return devices;
    }
    // SAFETY: this is the only owner of the RNG1 alias. Firmware calls
    // are synchronous, before entering userspace on the boot CPU.
    let mut bus = unsafe {
        Bus::new(counter_hz, |pa| {
            storage_window::alias(pa).expect("RNG1 or BPMP register")
        })
    };
    match rng1::Generator::start(&mut bus) {
        Ok((source, rate)) => {
            uart.write_args(format_args!(
                "Keruba RNG1 hardware random bytes ready clock={rate} Hz\n"
            ));
            devices.with_random_source(Driver { bus, source })
        }
        Err(error) => {
            uart.write_args(format_args!("Keruba RNG1 unavailable {error:?}\n"));
            devices
        }
    }
}
