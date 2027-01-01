//! First storage handoff. Inspect controller state with the MMU off at EL2.
//! Only the firmware mailbox is written. No PCI or card commands are sent.
use crate::bpmp::{self, Channel, Io};
use crate::storage_map::{self, APPL, ATU, DBI, MMC};
use crate::{Board, Console, counter, cpu, registers, reset_board};
use core::arch::{asm, global_asm};
use core::ptr::{read_volatile, write_volatile};

global_asm!(include_str!("storage_vectors.S"));

struct Hardware {
    hz: u64,
}

impl Io for Hardware {
    fn read(&mut self, pa: usize) -> u32 {
        // SAFETY: the caller selects an aligned word inside an admitted
        // device or IVC span. CPU 0 owns the polled handoff.
        unsafe { read_volatile(pa as *const u32) }
    }
    fn write(&mut self, pa: usize, value: u32) {
        // SAFETY: only the CPU's halves of the shared channel and the
        // doorbell trigger are writable through the firmware interface.
        unsafe {
            write_volatile(pa as *mut u32, value);
        }
    }
    fn barrier(&mut self) {
        cpu::full_barrier();
    }
    fn delay_us(&mut self, us: u32) {
        let delay = (self.hz * u64::from(us)).div_ceil(1_000_000);
        let start = counter();
        while counter().wrapping_sub(start) < delay {
            core::hint::spin_loop();
        }
    }
}

impl Console {
    fn fields(&self, name: &[u8], values: &[u64]) -> Option<()> {
        self.text(name)?;
        for &v in values {
            self.put(b' ')?;
            self.hex(v)?;
        }
        self.text(b"\n")
    }
    fn bpmp_error(&self, err: bpmp::Error) -> Option<()> {
        use bpmp::Error::*;
        self.text(b"BPMP ")?;
        match err {
            Doorbell => self.text(b"no doorbell\n"),
            Busy => self.text(b"busy\n"),
            Sync => self.text(b"sync timeout\n"),
            Timeout => self.text(b"message timeout\n"),
            Reply => self.text(b"invalid reply\n"),
            Firmware(e) => self.fields(b"status", &[e as u32 as u64]),
        }
    }
}

#[unsafe(no_mangle)]
extern "C" fn storage_stop(esr: u64, far: u64, elr: u64) -> ! {
    let c = Console {
        board: Board::Xavier,
        timeout: registers().1 / 10,
    };
    let _ = c.fields(b"Keruba storage stop ESR FAR ELR", &[esr, far, elr]);
    let _ = c.ready();
    // SAFETY: installed only on this kit with the PSCI SMC handoff.
    unsafe { reset_board() }
}

pub fn run(c: &Console, fdt: &[u8], hz: u64) -> Option<()> {
    c.text(b"Keruba storage inventory\n")?;
    if c.board != Board::Xavier {
        return c.text(b"Storage skipped on virt\n");
    }
    if !storage_map::available(fdt) {
        return c.text(b"Storage handoff not recognized\n");
    }
    // SAFETY: the vector block is 2 KiB aligned, in this image and only
    // installed at EL2 on CPU 0. All entries stop and reset the board.
    unsafe {
        asm!("adr {0},storage_vectors","msr vbar_el2,{0}","isb",out(reg) _,options(nostack));
    }
    let hw = &mut Hardware { hz };
    c.fields(b"HSP dimensions", &[u64::from(hw.read(0x03c0_0380))])?;
    let mut ch = match Channel::open(hw) {
        Ok(ch) => ch,
        Err(e) => return c.bpmp_error(e),
    };
    c.text(b"BPMP ping OK\n")?;
    let mut mmc = false;
    let mut core = false;
    for id in [123, 220] {
        let enabled = match ch.clock_enabled(hw, id) {
            Ok(v) => v,
            Err(e) => {
                c.bpmp_error(e)?;
                continue;
            }
        };
        let rate = match ch.rate(hw, id) {
            Ok(v) => v,
            Err(e) => {
                c.bpmp_error(e)?;
                continue;
            }
        };
        c.fields(
            b"Clock id enabled Hz",
            &[u64::from(id), enabled as u64, rate],
        )?;
        if id == 123 {
            mmc = enabled && rate > 0;
        } else {
            core = enabled && rate > 0;
        }
    }
    if mmc {
        c.text(b"Reading SDMMC4\n")?;
        c.fields(
            b"SDMMC4 present host clock caps",
            &[
                hw.read(MMC + 0x24) as u64,
                hw.read(MMC + 0x28) as u64,
                hw.read(MMC + 0x2c) as u64,
                hw.read(MMC + 0x40) as u64,
            ],
        )?;
    }
    let state = match ch.power(hw, 21) {
        Ok(v) => v,
        Err(e) => return c.bpmp_error(e),
    };
    c.fields(b"PCIe C0 power", &[state as u64])?;
    if !core || !matches!(state, 1 | 2) {
        return c.text(b"PCIe C0 inactive\n");
    }
    let status = hw.read(APPL + 0xcc);
    c.fields(
        b"PCIe C0 pins control link debug",
        &[
            hw.read(APPL) as u64,
            hw.read(APPL + 4) as u64,
            status as u64,
            hw.read(APPL + 0xd0) as u64,
        ],
    )?;
    if status & 1 == 0 {
        return c.text(b"PCIe C0 link down\n");
    }
    c.fields(
        b"PCIe C0 root id class buses",
        &[
            hw.read(DBI) as u64,
            hw.read(DBI + 8) as u64,
            hw.read(DBI + 0x18) as u64,
        ],
    )?;
    for i in 0..4 {
        let a = ATU + i * 512;
        c.fields(
            b"iATU ctrl ctrl2 base lo hi limit target",
            &[
                hw.read(a) as u64,
                hw.read(a + 4) as u64,
                hw.read(a + 8) as u64,
                hw.read(a + 12) as u64,
                hw.read(a + 16) as u64,
                hw.read(a + 20) as u64,
            ],
        )?;
    }
    Some(())
}
