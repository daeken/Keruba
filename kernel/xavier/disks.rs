//! Read-only checks through the same transport code used by host tests.
use crate::bpmp::{Channel, Io};
use crate::host::{Bus, DMA_BYTES, Drive, Mmc};
use crate::storage_map::{MEM, MMC};
use crate::{Console, emmc, gpt, nvme, pcie};

unsafe extern "C" {
    static __dma_start: u8;
    static __dma_end: u8;
}

fn check<E>(
    c: &Console,
    sectors: u64,
    mut read: impl FnMut(u64, &mut [u8; 512]) -> Result<(), E>,
) -> Result<(), E> {
    let mut sector = [0u8; 512];
    for lba in [0, 1, 2, sectors - 1] {
        read(lba, &mut sector)?;
        let _ = c.fields(b"Sector LBA CRC32", &[lba, u64::from(gpt::crc32(&sector))]);
    }
    let mut parts = [gpt::Partition::EMPTY; 64];
    let Ok(table) = gpt::read(sectors, &mut parts, &mut read) else {
        let _ = c.text(b"GPT unavailable\n");
        return Ok(());
    };
    let _ = c.fields(
        b"GPT backup partitions truncated",
        &[
            (table.source == gpt::Source::Backup) as u64,
            table.count as u64,
            table.truncated() as u64,
        ],
    );
    if let Some(p) = parts[..table.written].iter().find(|p| p.index == 1) {
        let _ = c.fields(
            b"Partition 1 first last name units",
            &[p.first_lba, p.last_lba, p.name().len() as u64],
        );
        read(p.first_lba, &mut sector)?;
        let _ = c.fields(
            b"Sector LBA CRC32",
            &[p.first_lba, u64::from(gpt::crc32(&sector))],
        );
        if p.last_lba - p.first_lba >= 2 {
            read(p.first_lba + 2, &mut sector)?;
            if sector[56..58] == [0x53, 0xef] {
                let _ = c.fields(
                    b"Ext magic inodes log block size",
                    &[
                        0xef53,
                        u32::from_le_bytes(sector[..4].try_into().unwrap()) as u64,
                        u32::from_le_bytes(sector[24..28].try_into().unwrap()) as u64,
                    ],
                );
            }
        }
    }
    Ok(())
}

fn mmc_error(c: &Console, e: emmc::Error) -> Option<()> {
    use emmc::Error::*;
    let (code, detail) = match e {
        HostUnavailable => (1, 0),
        UnsupportedHost(v) => (2, v as u64),
        HostPowerOff => (3, 0),
        HostQueueActive => (4, 0),
        ClockRate => (5, 0),
        Timeout(w) => (6, w as u64),
        Interrupt(s) => (7, s as u64),
        CardStatus { command, status } => (8, (u64::from(command) << 32) | u64::from(status)),
        UnsupportedOcr(v) => (9, v as u64),
        NonUserPartition(v) => (10, v as u64),
        UnsupportedSectorSize(v) => (11, v as u64),
        UnexpectedTiming {
            bus_width,
            hs_timing,
        } => (12, (u64::from(bus_width) << 8) | u64::from(hs_timing)),
        InvalidCapacity => (13, 0),
        OutOfRange => (14, 0),
    };
    c.fields(b"eMMC error code detail", &[code, detail])
}

pub fn mmc(c: &Console, hw: &mut Bus, rate: u64) -> Option<()> {
    c.fields(
        b"SDMMC4 host2 vendor clock strobe",
        &[
            hw.read(MMC + 0x3c) as u64,
            hw.read(MMC + 0x100) as u64,
            hw.read(MMC + 0x104) as u64,
        ],
    )?;
    let mut host = Mmc {
        bus: hw,
        last_command: None,
    };
    c.text(b"eMMC identification\n")?;
    let rate = u32::try_from(rate).ok()?;
    let card = match emmc::Card::from_firmware(&mut host, rate) {
        Ok(card) => {
            c.text(b"eMMC firmware timing retained\n")?;
            Ok(card)
        }
        Err(e @ (emmc::Error::Interrupt(_) | emmc::Error::Timeout(emmc::Wait::Command))) => {
            c.text(b"eMMC handoff unavailable\n")?;
            mmc_error(c, e)?;
            c.text(b"eMMC legacy identification\n")?;
            emmc::Card::initialize(&mut host, rate)
        }
        Err(e) => Err(e),
    };
    let r = card.and_then(|card| {
        let _ = c.fields(
            b"eMMC USER sectors Hz",
            &[u64::from(card.sectors()), u64::from(card.clock_hz())],
        );
        check(c, card.sectors().into(), |lba, out| {
            card.read_sector(&mut host, lba, out)
        })
    });
    if let Err(e) = r {
        mmc_error(c, e)?;
        c.fields(
            b"eMMC last cmd present irq",
            &[
                host.last_command.unwrap_or(255) as u64,
                hw.read(MMC + 0x24) as u64,
                hw.read(MMC + 0x30) as u64,
            ],
        )
    } else {
        c.text(b"eMMC sector reads OK\n")
    }
}

fn pcie_error(c: &Console, e: pcie::Error) -> Option<()> {
    use pcie::Error::*;
    match e {
        Firmware(err) => c.bpmp_error(err),
        Power(v) => c.fields(b"PCIe power state", &[v as u64]),
        Clock => c.text(b"PCIe clock inactive or unexpected rate\n"),
        Root(v) => c.fields(b"PCIe unexpected root", &[v as u64]),
        Link(v) => c.fields(b"PCIe link down debug", &[v as u64]),
        Window => c.text(b"PCIe iATU unavailable\n"),
        Endpoint(v) => c.fields(b"PCIe no endpoint", &[v as u64]),
        Class(v) => c.fields(b"PCIe unexpected class", &[v as u64]),
        Bar => c.text(b"PCIe BAR unavailable\n"),
        Config => c.text(b"PCIe config mismatch\n"),
    }
}

fn drive_error(c: &Console, e: nvme::Error) -> Option<()> {
    use nvme::{Error::*, Wait};
    match e {
        ControllerAbsent => c.text(b"NVMe absent\n"),
        ControllerFatal => c.text(b"NVMe fatal\n"),
        UnsupportedController => c.text(b"NVMe unsupported controller\n"),
        UnsupportedNamespace => c.text(b"NVMe unsupported namespace\n"),
        NoNamespace => c.text(b"NVMe no namespace\n"),
        InvalidDma => c.text(b"NVMe DMA invalid\n"),
        MmioWindow => c.text(b"NVMe BAR too small\n"),
        NotReady | AlreadyInitialized | LbaOutOfRange | InvalidTransferSize => {
            c.text(b"NVMe invalid state, length or LBA\n")
        }
        Timeout(Wait::Command { queue, opcode }) => {
            c.fields(b"NVMe timeout queue opcode", &[queue as u64, opcode as u64])
        }
        Timeout(_) => c.text(b"NVMe controller timeout\n"),
        UnexpectedCompletion { queue, cid } => {
            c.fields(b"NVMe unexpected queue cid", &[queue as u64, cid as u64])
        }
        CommandStatus {
            queue,
            opcode,
            status,
        } => c.fields(
            b"NVMe queue opcode status",
            &[queue as u64, opcode as u64, status as u64],
        ),
    }
}

pub fn ssd(c: &Console, hw: &mut Bus, fw: &mut Channel) -> Option<()> {
    c.text(b"PCIe C0 start\n")?;
    let ep = match pcie::open(hw, fw, |label, value| {
        let _ = c.fields(label, &[u64::from(value)]);
    }) {
        Ok(v) => v,
        Err(e) => return pcie_error(c, e),
    };
    c.fields(
        b"NVMe CAP lo hi version",
        &[
            hw.read(MEM) as u64,
            hw.read(MEM + 4) as u64,
            hw.read(MEM + 8) as u64,
        ],
    )?;
    let dma = (&raw const __dma_start) as usize;
    let end = (&raw const __dma_end) as usize;
    if dma.checked_add(DMA_BYTES) != Some(end) || !dma.is_multiple_of(4096) {
        return c.text(b"NVMe DMA reservation mismatch\n");
    }
    c.fields(b"NVMe queues and data begin end", &[dma as u64, end as u64])?;
    if let Err(e) = ep.master(hw, true) {
        return pcie_error(c, e);
    }
    // SAFETY: the Image explicitly reserves these five pages beyond the
    // stack. No other code uses them, including on shutdown failure.
    let mut host = unsafe { Drive::new(hw, &ep, dma) };
    let mut ctl = nvme::Controller::new(&mut host);
    let result = ctl.initialize().and_then(|ns| {
        let _ = c.fields(b"NVMe namespace sectors", &[u64::from(ns.id), ns.blocks]);
        check(c, ns.blocks, |lba, out| ctl.read_sector(lba, out))?;
        let _ = c.text(b"NVMe sector reads OK\n");
        ctl.shutdown()
    });
    let stopped = result.is_ok() || ctl.disable().is_ok();
    let disabled = ep.master(hw, false);
    if let Err(e) = result {
        drive_error(c, e)?;
    }
    if let Err(e) = disabled {
        return pcie_error(c, e);
    }
    if !stopped {
        return c.text(b"NVMe stop unconfirmed\n");
    }
    c.text(b"NVMe disabled\n")
}
