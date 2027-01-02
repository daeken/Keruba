//! PIO eMMC USER-area access on Tegra194 SDMMC4.
//!
//! The caller supplies ordered, little-endian MMIO and an exclusive,
//! powered host with its reset deasserted and its pads, rails and clocks
//! set up. In particular, the input clock is the actual clock before the
//! SDHCI divider. The caller must quiesce any previous owner.
//!
//! Register and protocol references:
//! - SD Association, SD Host Controller Simplified Specification (Part A2)
//!   <https://www.sdcard.org/downloads/pls/archives/>
//! - JEDEC JESD84-B51, eMMC 5.1, device identification and partition access
//!   <https://e2e.ti.com/cfs-file/__key/communityserver-discussions-components-files/791/JESD84_2D00_B51-_2800_1_2900_.pdf>
//! - Linux status transaction and ready-state test
//!   <https://github.com/torvalds/linux/blob/v6.12/drivers/mmc/core/mmc_ops.c>
//!   <https://github.com/torvalds/linux/blob/v6.12/include/linux/mmc/mmc.h>
//! - Linux Tegra SDHCI match data and host reset quirks
//!   <https://github.com/torvalds/linux/blob/v6.12/drivers/mmc/host/sdhci-tegra.c>

pub const BASE: usize = 0x0346_0000;
pub const SECTOR_BYTES: usize = 512;
const IDENT_HZ: u32 = 400_000;
const DEFAULT_TRANSFER_HZ: u32 = 20_000_000;

const BLOCK_SIZE_COUNT: usize = 0x04;
const ARG: usize = 0x08;
const TRANSFER_COMMAND: usize = 0x0c;
const RESPONSE: usize = 0x10;
const DATA_PORT: usize = 0x20;
const PRESENT: usize = 0x24;
const HOST_CONTROL: usize = 0x28;
const POWER: usize = 0x29;
const CLOCK: usize = 0x2c;
const TIMEOUT: usize = 0x2e;
const RESET: usize = 0x2f;
const INT_STATUS: usize = 0x30;
const INT_ENABLE: usize = 0x34;
const INT_SIGNAL: usize = 0x38;
const HOST_CONTROL2: usize = 0x3e;
const CAPABILITIES: usize = 0x40;
const VERSION: usize = 0xfe;
#[cfg(any(test, feature = "xavier-storage-write"))]
const VENDOR_SYS_SW_CTRL: usize = 0x104;
const CQE_CONFIG: usize = 0xf008;

const INHIBIT_CMD: u32 = 1 << 0;
const INHIBIT_DAT: u32 = 1 << 1;
#[cfg(any(test, feature = "xavier-storage-write"))]
const BUFFER_WRITE: u32 = 1 << 10;
#[cfg(any(test, feature = "xavier-storage-write"))]
const DOING_WRITE: u32 = 1 << 8;
#[cfg(any(test, feature = "xavier-storage-write"))]
const DOING_READ: u32 = 1 << 9;
const BUFFER_READ: u32 = 1 << 11;
const DAT0_HIGH: u32 = 1 << 20;
const POWER_ON: u8 = 1;
const CQE_ENABLE: u32 = 1;
const WIDTH_SPEED_DMA: u8 = 0x3e;
const MODE_TUNING_PRESET_V4: u16 = 0xb0c7;
const CLOCK_INT_ENABLE: u16 = 1 << 0;
const CLOCK_INT_STABLE: u16 = 1 << 1;
const CLOCK_CARD_ENABLE: u16 = 1 << 2;
const RESET_CMD_DAT: u8 = (1 << 1) | (1 << 2);
const CMD_DONE: u32 = 1 << 0;
const TRANSFER_DONE: u32 = 1 << 1;
#[cfg(any(test, feature = "xavier-storage-write"))]
const WRITE_READY: u32 = 1 << 4;
const READ_READY: u32 = 1 << 5;
const INT_ERRORS: u32 = 0xffff_8000;
#[cfg(not(any(test, feature = "xavier-storage-write")))]
const INT_EVENTS: u32 = CMD_DONE | TRANSFER_DONE | READ_READY;
#[cfg(any(test, feature = "xavier-storage-write"))]
const INT_EVENTS: u32 = CMD_DONE | TRANSFER_DONE | READ_READY | WRITE_READY;
const INT_CMD_DAT_ERRORS: u32 = 0x007f_0000;
const TRANSFER_READ: u32 = 1 << 4;
#[cfg(any(test, feature = "xavier-storage-write"))]
const TRANSFER_BLOCK_COUNT_ENABLE: u32 = 1 << 1;

const POLL_US: u32 = 20;
const HOST_TIMEOUT_US: u32 = 100_000;
const DATA_TIMEOUT_US: u32 = 500_000;
// CMD24 may still have data in flight before the card signals busy on
// DAT0. Bound both waits by one deadline measured from the last PIO word.
#[cfg(any(test, feature = "xavier-storage-write"))]
const WRITE_TRANSFER_MAX_US: u32 = 2_000_000;
#[cfg(any(test, feature = "xavier-storage-write"))]
const FLUSH_TIMEOUT_US: u32 = 30_000_000;
const OP_COND_ATTEMPTS: u32 = 1000;
const STATUS_ATTEMPTS: u32 = 250;
const STATUS_INTERVAL_US: u32 = 1_000;

const OCR_READY: u32 = 1 << 31;
const OCR_SECTOR: u32 = 2 << 29;
const OCR_ACCESS: u32 = 3 << 29;
const OCR_VOLTAGES: u32 = 0x00ff_8080;
const R1_FATAL: u32 = 0xfff9_a080;
const R1_STATE: u32 = 0x1e00;
const R1_TRANSFER: u32 = 4 << 9;
const R1_READY: u32 = 1 << 8;
const RCA_ARG: u32 = 1 << 16;
// R32 CBoot sets RCA 2 on this soldered MMC, including its warm path.
// NVIDIA cboot_src_t19x.tbz2, drivers/sdmmc/tegrabl_sdmmc_protocol.c.
// https://developer.nvidia.com/embedded/linux-tegra-r3274
#[cfg(any(test, feature = "xavier-storage-write"))]
const CBOOT_RCA_ARG: u32 = 2 << 16;

#[cfg(any(test, feature = "xavier-storage-write"))]
const EXT_CMDQ_MODE_EN: usize = 15;
#[cfg(any(test, feature = "xavier-storage-write"))]
const EXT_FLUSH_CACHE: u8 = 32;
#[cfg(any(test, feature = "xavier-storage-write"))]
const EXT_CACHE_CTRL: usize = 33;
const EXT_DATA_SECTOR: usize = 61;
const EXT_PART_CONFIG: usize = 179;
const EXT_BUS_WIDTH: usize = 183;
const EXT_HS_TIMING: usize = 185;
const EXT_REVISION: usize = 192;
const EXT_SECTORS: usize = 212;
#[cfg(any(test, feature = "xavier-storage-write"))]
const EXT_CACHE_SIZE: usize = 249;

/// Offsets are relative to [BASE]. Use matching MMIO widths, volatile
/// accessors, and Device memory mappings. A relaxed write must still reach
/// the controller in program order. `delay_us` must measure real time.
pub trait Io {
    fn read8(&mut self, offset: usize) -> u8;
    fn read16(&mut self, offset: usize) -> u16;
    fn read32(&mut self, offset: usize) -> u32;
    fn write8(&mut self, offset: usize, value: u8);
    fn write16(&mut self, offset: usize, value: u16);
    fn write32(&mut self, offset: usize, value: u32);
    fn delay_us(&mut self, us: u32);

    fn trace(&mut self, _event: Event) {}
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Wait {
    Reset,
    Clock,
    Inhibit,
    Command,
    Busy,
    ReadBuffer,
    Transfer,
    OpCond,
    CardReady,
    #[cfg(any(test, feature = "xavier-storage-write"))]
    WriteBuffer,
    #[cfg(any(test, feature = "xavier-storage-write"))]
    Calibration,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    HostUnavailable,
    UnsupportedHost(u16),
    HostPowerOff,
    HostQueueActive,
    ClockRate,
    Timeout(Wait),
    #[cfg(any(test, feature = "xavier-storage-write"))]
    WriteTransferTimeout(WriteTimeout),
    #[cfg(any(test, feature = "xavier-storage-write"))]
    WriteSetupChanged,
    Interrupt(u32),
    CardStatus {
        command: u8,
        status: u32,
    },
    UnsupportedOcr(u32),
    NonUserPartition(u8),
    UnsupportedSectorSize(u8),
    UnexpectedTiming {
        bus_width: u8,
        hs_timing: u8,
    },
    InvalidCapacity,
    OutOfRange,
}

/// Sampled before the command/data reset clears the original evidence.
#[cfg(any(test, feature = "xavier-storage-write"))]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WriteTimeout {
    /// Cumulative requested poll delay. The caller logs wall-clock elapsed time.
    pub waited_us: u32,
    pub present: u32,
    pub interrupt_status: u32,
    pub interrupt_enable: u32,
    pub response: u32,
    pub clock: u16,
    pub timeout_control: u8,
    pub host_control: u8,
    pub transfer_mode: u16,
    /// Raw low half of the block register, including the DMA boundary field.
    pub block_size: u16,
    pub block_count: u16,
}

#[cfg(any(test, feature = "xavier-storage-write"))]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WriteError {
    /// There is no verified writable card state, or a prior operation failed.
    Unavailable,
    Io(Error),
}

#[cfg(any(test, feature = "xavier-storage-write"))]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WritePoint {
    Ready,
    Filled,
    Delayed,
    Complete,
}

/// First firmware-root PIO write only. Save the readings in RAM so slow
/// serial output cannot run between the data words or during the wait.
#[cfg(any(test, feature = "xavier-storage-write"))]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WriteSample {
    pub point: WritePoint,
    pub waited_us: u32,
    pub present: u32,
    pub status: u32,
    pub blocks: u16,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Event {
    Clock(u32),
    Command(u8),
    Ready(u32),
    #[cfg(any(test, feature = "xavier-storage-write"))]
    WritePrepared(WriteSetup, u32),
    #[cfg(any(test, feature = "xavier-storage-write"))]
    WriteSample(WriteSample),
    Failure(Error),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Probe {
    pub version: u16,
    pub capabilities: u32,
    pub present: u32,
    pub power: u8,
    pub clock: u16,
    pub host_control: u8,
    pub host_control2: u16,
    pub cqe_config: Option<u32>,
}

/// Inspect host registers without issuing a command or writing MMIO.
/// MMIO must already be safe to access, even on a failed probe.
pub fn probe(io: &mut impl Io) -> Result<Probe, Error> {
    let version = io.read16(VERSION);
    let capabilities = io.read32(CAPABILITIES);
    if version == u16::MAX || capabilities == u32::MAX {
        return Err(Error::HostUnavailable);
    }
    let spec = version as u8;
    if spec < 2 {
        return Err(Error::UnsupportedHost(version));
    }
    let snapshot = Probe {
        version,
        capabilities,
        present: io.read32(PRESENT),
        power: io.read8(POWER),
        clock: io.read16(CLOCK),
        host_control: io.read8(HOST_CONTROL),
        host_control2: io.read16(HOST_CONTROL2),
        cqe_config: if spec >= 4 {
            Some(io.read32(CQE_CONFIG))
        } else {
            None
        },
    };
    if snapshot.present == u32::MAX {
        return Err(Error::HostUnavailable);
    }
    Ok(snapshot)
}

/// A sector-addressed eMMC card identified on this exclusive host.
#[derive(Debug, Eq, PartialEq)]
pub struct Card {
    sectors: u32,
    clock_hz: u32,
    #[cfg(any(test, feature = "xavier-storage-write"))]
    writable: Option<Writable>,
}

#[cfg(any(test, feature = "xavier-storage-write"))]
#[derive(Debug, Eq, PartialEq)]
struct Writable {
    rca: u32,
    cache_enabled: bool,
    calibrate_before_write: bool,
}

#[cfg(any(test, feature = "xavier-storage-write"))]
impl Writable {
    fn new(ext: &[u8; SECTOR_BYTES], rca: u32) -> Option<Self> {
        // A card still owned by a command queue cannot accept this PIO path.
        if ext[EXT_REVISION] >= 8 && ext[EXT_CMDQ_MODE_EN] != 0 {
            return None;
        }
        let cache_enabled = match ext[EXT_CACHE_CTRL] {
            0 => false,
            1 if ext[EXT_REVISION] >= 6
                && ext[EXT_CACHE_SIZE..][..4].iter().any(|&byte| byte != 0) =>
            {
                true
            }
            _ => return None,
        };
        Some(Self {
            rca,
            cache_enabled,
            calibrate_before_write: false,
        })
    }
}

impl Card {
    /// Take over an already selected, non-removable eMMC from CBoot.
    /// A successful EXT_CSD data transfer verifies the existing width and
    /// sampling clock. Do not change either side's timing or guess an RCA.
    /// Only cards above 2 GiB are unambiguously sector addressed without
    /// the earlier OCR exchange (JESD84-B51, SEC_COUNT).
    pub fn from_firmware(io: &mut impl Io, input_clock_hz: u32) -> Result<Self, Error> {
        Self::selected(io, input_clock_hz, &mut [0; SECTOR_BYTES])
    }

    /// CBoot has already trained SDMMC4 and selected its single soldered
    /// card. A reset to legacy mode can lose that working link. Only the
    /// disk-root owner can request writes. Require a successful EXT_CSD
    /// read on this link, an idle data line and a valid CMD13 response
    /// from RCA 2 in the ready transfer state before accepting that RCA.
    /// An unresponsive or differently addressed card is left untouched.
    #[cfg(any(test, feature = "xavier-storage-write"))]
    pub fn firmware_root(io: &mut impl Io, input_clock_hz: u32) -> Result<Self, Error> {
        let mut ext = [0; SECTOR_BYTES];
        let mut card = Self::selected(io, input_clock_hz, &mut ext)?;
        if let Some(mut state) = Writable::new(&ext, CBOOT_RCA_ARG) {
            wait_data_idle(io, DATA_TIMEOUT_US)?;
            wait_card_ready(io, state.rca)?;
            state.calibrate_before_write = true;
            card.writable = Some(state);
        }
        Ok(card)
    }

    fn selected(
        io: &mut impl Io,
        input_clock_hz: u32,
        ext: &mut [u8; SECTOR_BYTES],
    ) -> Result<Self, Error> {
        let host = powered_host(io)?;
        let needed = CLOCK_INT_ENABLE | CLOCK_INT_STABLE | CLOCK_CARD_ENABLE;
        if input_clock_hz == 0 || host.clock & (needed | 0x20) != needed {
            return Err(Error::ClockRate);
        }
        let divider = ((host.clock >> 8) | ((host.clock & 0xc0) << 2)) as u32;
        let clock_hz = input_clock_hz / (2 * divider).max(1);
        wait_lines(io, INHIBIT_CMD | INHIBIT_DAT | BUFFER_READ)?;
        io.write32(INT_SIGNAL, 0);
        io.write8(TIMEOUT, 0x0e);
        io.write32(INT_ENABLE, INT_EVENTS | INT_CMD_DAT_ERRORS);
        if let Err(e) = read_block(io, 8, 0, ext) {
            let _ = reset_lines(io);
            return Err(e);
        }
        let sectors = user_sectors(ext)?;
        if sectors <= (2u32 << 30) / SECTOR_BYTES as u32 || ext[EXT_REVISION] < 2 {
            return Err(Error::InvalidCapacity);
        }
        io.trace(Event::Ready(sectors));
        Ok(Self {
            sectors,
            clock_hz,
            #[cfg(any(test, feature = "xavier-storage-write"))]
            writable: None,
        })
    }

    /// Identify at up to 400 kHz and transfer at up to 20 MHz in legacy
    /// one-bit mode. This takes over clock division and interrupt masks.
    pub fn initialize(io: &mut impl Io, input_clock_hz: u32) -> Result<Self, Error> {
        Self::initialize_at(io, input_clock_hz, DEFAULT_TRANSFER_HZ)
    }

    /// Set a lower maximum transfer clock, for example 400 kHz for
    /// bring-up diagnostics. Input-clock and transfer-rate limits are in Hz.
    pub fn initialize_at(
        io: &mut impl Io,
        input_clock_hz: u32,
        max_transfer_hz: u32,
    ) -> Result<Self, Error> {
        let result = identify(io, input_clock_hz, max_transfer_hz);
        if let Err(error) = result {
            io.trace(Event::Failure(error));
        }
        result
    }

    /// Only a checked USER area with a confirmed address can accept writes.
    #[cfg(any(test, feature = "xavier-storage-write"))]
    pub fn writable(&self) -> bool {
        self.writable.is_some()
    }

    pub fn sectors(&self) -> u32 {
        self.sectors
    }

    pub fn clock_hz(&self) -> u32 {
        self.clock_hz
    }

    /// Read a single 512-byte USER-area sector. On failure, `out` is
    /// unchanged. Reinitialize the card if the command/data reset does
    /// not leave it ready for another command.
    pub fn read_sector(
        &self,
        io: &mut impl Io,
        lba: u64,
        out: &mut [u8; SECTOR_BYTES],
    ) -> Result<(), Error> {
        if lba >= u64::from(self.sectors) {
            return Err(Error::OutOfRange);
        }
        let mut block = [0; SECTOR_BYTES];
        if let Err(error) = read_block(io, 17, lba as u32, &mut block) {
            io.trace(Event::Failure(error));
            let _ = reset_lines(io);
            return Err(error);
        }
        *out = block;
        Ok(())
    }

    /// Write one 512-byte sector on this exclusive host after identification
    /// or a verified [Self::firmware_root] handoff. The LBA is
    /// checked against the 32-bit EXT_CSD sector count before issuing a
    /// command. SDMMC4 is non-removable and does not use the SD socket
    /// write-protect pin. Card write protection is reported in R1.
    ///
    /// An I/O error may leave the sector partially written. Reinitialize
    /// before any more writes. Call [Self::flush] for cache durability.
    #[cfg(any(test, feature = "xavier-storage-write"))]
    pub fn write_sector(
        &mut self,
        io: &mut impl Io,
        lba: u64,
        src: &[u8; SECTOR_BYTES],
    ) -> Result<(), WriteError> {
        if lba >= u64::from(self.sectors) {
            return Err(WriteError::Io(Error::OutOfRange));
        }
        // CBoot left the card running at its trained speed. Refresh
        // the drive calibration on the idle host when switching from
        // reads to the first transmit. A setup failure revokes writes
        // without issuing CMD24 or resetting a possibly busy controller.
        let mut first = false;
        if let Some(card) = &mut self.writable
            && card.calibrate_before_write
        {
            match prepare_write(io) {
                Ok((setup, status)) => io.trace(Event::WritePrepared(setup, status)),
                Err(error) => {
                    self.writable = None;
                    io.trace(Event::Failure(error));
                    return Err(WriteError::Io(error));
                }
            }
            card.calibrate_before_write = false;
            first = true;
        }
        self.modify(io, |io, card| {
            wait_card_ready(io, card.rca)?;
            command(io, 24, lba as u32, Response::Status, Data::Write)?;
            wait_interrupt(io, WRITE_READY, Wait::WriteBuffer, DATA_TIMEOUT_US)?;
            if first {
                sample_write(io, WritePoint::Ready, 0)?;
            }
            for word in src.as_chunks::<4>().0 {
                io.write32(DATA_PORT, u32::from_le_bytes(*word));
            }
            if first {
                sample_write(io, WritePoint::Filled, 0)?;
            }
            wait_write_transfer(io, first)?;
            wait_data_idle(io, DATA_TIMEOUT_US)?;
            wait_card_ready(io, card.rca)
        })
    }

    /// Wait until all successful USER-area writes are durable. When the
    /// card cache is enabled, issue the EXT_CSD flush command and wait for
    /// the card to leave the programming state. Cache and partition
    /// configuration are left to the card's current owner.
    #[cfg(any(test, feature = "xavier-storage-write"))]
    pub fn flush(&mut self, io: &mut impl Io) -> Result<(), WriteError> {
        self.modify(io, |io, card| {
            wait_data_idle(io, DATA_TIMEOUT_US)?;
            if card.cache_enabled {
                wait_card_ready(io, card.rca)?;
                const WRITE_BYTE: u32 = 3 << 24;
                const NORMAL_COMMAND_SET: u32 = 1;
                const FLUSH: u32 =
                    WRITE_BYTE | (EXT_FLUSH_CACHE as u32) << 16 | 1 << 8 | NORMAL_COMMAND_SET;
                // Avoid the host's shorter R1b data timeout. The card's
                // DAT0 busy signal and addressed status complete the flush.
                command(io, 6, FLUSH, Response::Status, Data::None)?;
                io.delay_us(STATUS_INTERVAL_US);
                wait_data_idle(io, FLUSH_TIMEOUT_US)?;
            }
            wait_card_ready(io, card.rca)
        })
    }

    #[cfg(any(test, feature = "xavier-storage-write"))]
    fn modify<I: Io>(
        &mut self,
        io: &mut I,
        operation: impl FnOnce(&mut I, &Writable) -> Result<(), Error>,
    ) -> Result<(), WriteError> {
        let card = self.writable.take().ok_or(WriteError::Unavailable)?;
        if let Err(error) = operation(io, &card) {
            io.trace(Event::Failure(error));
            let _ = reset_lines(io);
            return Err(WriteError::Io(error));
        }
        self.writable = Some(card);
        Ok(())
    }
}

fn powered_host(io: &mut impl Io) -> Result<Probe, Error> {
    let host = probe(io)?;
    if host.power & POWER_ON == 0 {
        return Err(Error::HostPowerOff);
    }
    // CQE, if implemented and enabled, belongs to the previous owner.
    if host
        .cqe_config
        .is_some_and(|cqe| cqe != u32::MAX && cqe & CQE_ENABLE != 0)
    {
        return Err(Error::HostQueueActive);
    }

    Ok(host)
}

fn identify(io: &mut impl Io, input_clock_hz: u32, max_transfer_hz: u32) -> Result<Card, Error> {
    if !(1..=DEFAULT_TRANSFER_HZ).contains(&max_transfer_hz) {
        return Err(Error::ClockRate);
    }
    let identify_clock = CardClock::new(input_clock_hz, IDENT_HZ)?;
    let transfer_clock = CardClock::new(input_clock_hz, max_transfer_hz)?;
    let host = powered_host(io)?;
    io.write32(INT_SIGNAL, 0);
    reset_lines(io)?;
    io.write16(CLOCK, host.clock & !CLOCK_CARD_ENABLE);
    // Keep signal voltage, pin detection preferences and board power.
    io.write8(HOST_CONTROL, host.host_control & !WIDTH_SPEED_DMA);
    io.write16(HOST_CONTROL2, host.host_control2 & !MODE_TUNING_PRESET_V4);
    io.write8(TIMEOUT, 0x0e);
    io.write32(INT_ENABLE, INT_EVENTS | INT_CMD_DAT_ERRORS);
    identify_clock.apply(io)?;

    // At least 80 clocks before CMD0, including a low input-clock setup.
    io.delay_us(80_000_000u32.div_ceil(identify_clock.hz).max(1000));
    let result = identify_card(io, transfer_clock);
    if result.is_err() {
        let _ = reset_lines(io);
    }
    result
}

fn user_sectors(ext: &[u8; SECTOR_BYTES]) -> Result<u32, Error> {
    let partition = ext[EXT_PART_CONFIG] & 7;
    if partition != 0 {
        return Err(Error::NonUserPartition(partition));
    }
    if ext[EXT_DATA_SECTOR] != 0 {
        return Err(Error::UnsupportedSectorSize(ext[EXT_DATA_SECTOR]));
    }
    let sectors = u32::from_le_bytes([
        ext[EXT_SECTORS],
        ext[EXT_SECTORS + 1],
        ext[EXT_SECTORS + 2],
        ext[EXT_SECTORS + 3],
    ]);
    if sectors == 0 {
        return Err(Error::InvalidCapacity);
    }
    Ok(sectors)
}

fn identify_card(io: &mut impl Io, transfer_clock: CardClock) -> Result<Card, Error> {
    command(io, 0, 0, Response::None, Data::None)?;
    io.delay_us(STATUS_INTERVAL_US);
    let offered = command(io, 1, 0, Response::Ocr, Data::None)?;
    let voltage = offered & OCR_VOLTAGES;
    if voltage == 0 {
        return Err(Error::UnsupportedOcr(offered));
    }
    let mut ready = None;
    for _ in 0..OP_COND_ATTEMPTS {
        let ocr = command(io, 1, OCR_SECTOR | voltage, Response::Ocr, Data::None)?;
        if ocr & OCR_READY != 0 {
            ready = Some(ocr);
            break;
        }
        io.delay_us(STATUS_INTERVAL_US);
    }
    let ocr = ready.ok_or(Error::Timeout(Wait::OpCond))?;
    if ocr & OCR_ACCESS != OCR_SECTOR || ocr & voltage == 0 {
        return Err(Error::UnsupportedOcr(ocr));
    }

    // CMD2 is required for the state transition. Its CID is not consumed.
    command(io, 2, 0, Response::Long, Data::None)?;
    command(io, 3, RCA_ARG, Response::Status, Data::None)?;
    command(io, 7, RCA_ARG, Response::Busy, Data::None)?;
    wait_card_ready(io, RCA_ARG)?;

    let mut ext = [0; SECTOR_BYTES];
    read_block(io, 8, 0, &mut ext)?;
    let sectors = user_sectors(&ext)?;
    let bus_width = ext[EXT_BUS_WIDTH];
    let hs_timing = ext[EXT_HS_TIMING] & 0xf;
    if bus_width != 0 || hs_timing != 0 {
        return Err(Error::UnexpectedTiming {
            bus_width,
            hs_timing,
        });
    }
    transfer_clock.apply(io)?;
    io.trace(Event::Ready(sectors));
    Ok(Card {
        sectors,
        clock_hz: transfer_clock.hz,
        #[cfg(any(test, feature = "xavier-storage-write"))]
        writable: Writable::new(&ext, RCA_ARG),
    })
}

fn wait_card_ready(io: &mut impl Io, rca: u32) -> Result<(), Error> {
    for _ in 0..STATUS_ATTEMPTS {
        let status = command(io, 13, rca, Response::Status, Data::None)?;
        if status & (R1_STATE | R1_READY) == (R1_TRANSFER | R1_READY) {
            return Ok(());
        }
        io.delay_us(STATUS_INTERVAL_US);
    }
    Err(Error::Timeout(Wait::CardReady))
}

#[cfg(any(test, feature = "xavier-storage-write"))]
fn wait_data_idle(io: &mut impl Io, timeout_us: u32) -> Result<(), Error> {
    for _ in 0..timeout_us / STATUS_INTERVAL_US {
        let status = io.read32(PRESENT);
        if status == u32::MAX {
            return Err(Error::HostUnavailable);
        }
        if status & (DAT0_HIGH | INHIBIT_DAT) == DAT0_HIGH {
            return Ok(());
        }
        io.delay_us(STATUS_INTERVAL_US);
    }
    Err(Error::Timeout(Wait::Busy))
}

#[derive(Clone, Copy)]
struct CardClock {
    divider: u16,
    hz: u32,
}

impl CardClock {
    fn new(input_hz: u32, ceiling_hz: u32) -> Result<Self, Error> {
        if input_hz < 100_000 {
            return Err(Error::ClockRate);
        }
        // SDHCI 3+ allows divide-by-one (encoded as zero) or an even
        // 2..=2046 divisor, encoded in units of two.
        let half = if input_hz <= ceiling_hz {
            0
        } else {
            input_hz.div_ceil(2 * ceiling_hz)
        };
        if half > 1023 {
            return Err(Error::ClockRate);
        }
        let divider = ((half & 0xff) << 8) | ((half & 0x300) >> 2);
        Ok(Self {
            divider: divider as u16,
            hz: input_hz / (2 * half).max(1),
        })
    }

    fn apply(self, io: &mut impl Io) -> Result<(), Error> {
        wait_lines(io, INHIBIT_CMD | INHIBIT_DAT)?;
        let old = io.read16(CLOCK);
        io.write16(CLOCK, old & !CLOCK_CARD_ENABLE);
        io.write16(CLOCK, 0);
        let clock = self.divider | CLOCK_INT_ENABLE;
        io.write16(CLOCK, clock);
        for _ in 0..HOST_TIMEOUT_US / POLL_US {
            let status = io.read16(CLOCK);
            if status == u16::MAX {
                return Err(Error::HostUnavailable);
            }
            if status & CLOCK_INT_STABLE != 0 {
                io.write16(CLOCK, clock | CLOCK_CARD_ENABLE);
                io.trace(Event::Clock(self.hz));
                return Ok(());
            }
            io.delay_us(POLL_US);
        }
        Err(Error::Timeout(Wait::Clock))
    }
}

#[derive(Clone, Copy)]
enum Response {
    None,
    Ocr,
    Long,
    Status,
    Busy,
}

impl Response {
    fn command_bits(self) -> u32 {
        const CRC: u32 = 1 << 3;
        const INDEX: u32 = 1 << 4;
        match self {
            Self::None => 0,
            Self::Ocr => 2,
            Self::Long => 1 | CRC,
            Self::Status => 2 | CRC | INDEX,
            Self::Busy => 3 | CRC | INDEX,
        }
    }
}

#[derive(Clone, Copy)]
enum Data {
    None,
    Read,
    #[cfg(any(test, feature = "xavier-storage-write"))]
    Write,
}

fn command(
    io: &mut impl Io,
    index: u8,
    arg: u32,
    response: Response,
    data: Data,
) -> Result<u32, Error> {
    let has_data = !matches!(data, Data::None);
    let uses_dat = has_data || matches!(response, Response::Busy);
    wait_lines(io, INHIBIT_CMD | if uses_dat { INHIBIT_DAT } else { 0 })?;
    clear_transfer_status(io)?;
    if has_data {
        io.write32(BLOCK_SIZE_COUNT, (1 << 16) | SECTOR_BYTES as u32);
    }
    io.write32(ARG, arg);
    let flags = (u32::from(index) << 8) | response.command_bits() | (u32::from(has_data) << 5);
    let transfer = match data {
        Data::Read => TRANSFER_READ,
        // CMD24 remains one block and PIO. Arm the programmed count as
        // Linux does for Tegra194. Leave DMA, auto-CMD and multi-block clear.
        #[cfg(any(test, feature = "xavier-storage-write"))]
        Data::Write => TRANSFER_BLOCK_COUNT_ENABLE,
        Data::None => 0,
    };
    io.trace(Event::Command(index));
    io.write32(TRANSFER_COMMAND, (flags << 16) | transfer);
    wait_interrupt(io, CMD_DONE, Wait::Command, HOST_TIMEOUT_US)?;

    let reply = match response {
        Response::None | Response::Long => 0,
        _ => io.read32(RESPONSE),
    };
    if matches!(response, Response::Status | Response::Busy) && reply & R1_FATAL != 0 {
        return Err(Error::CardStatus {
            command: index,
            status: reply,
        });
    }
    if matches!(response, Response::Busy) {
        wait_interrupt(io, TRANSFER_DONE, Wait::Busy, DATA_TIMEOUT_US)?;
    }
    Ok(reply)
}

fn read_block(
    io: &mut impl Io,
    index: u8,
    arg: u32,
    out: &mut [u8; SECTOR_BYTES],
) -> Result<(), Error> {
    command(io, index, arg, Response::Status, Data::Read)?;
    wait_interrupt(io, READ_READY, Wait::ReadBuffer, DATA_TIMEOUT_US)?;
    for word in out.chunks_exact_mut(4) {
        word.copy_from_slice(&io.read32(DATA_PORT).to_le_bytes());
    }
    wait_interrupt(io, TRANSFER_DONE, Wait::Transfer, DATA_TIMEOUT_US)
}

#[cfg(any(test, feature = "xavier-storage-write"))]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WriteSetup {
    pub control: u8,
    pub control2: u16,
    pub system: u32,
    pub clock: u16,
    power: u8,
    timeout: u8,
    enable: u32,
}

#[cfg(any(test, feature = "xavier-storage-write"))]
fn idle_write_setup(io: &mut impl Io) -> Result<WriteSetup, Error> {
    const DAT_ACTIVE: u32 = 1 << 2;
    const TX_ACTIVE: u32 = 1 << 8;
    const RX_ACTIVE: u32 = 1 << 9;
    const ACTIVE: u32 =
        INHIBIT_CMD | INHIBIT_DAT | DAT_ACTIVE | TX_ACTIVE | RX_ACTIVE | BUFFER_READ;
    for _ in 0..DATA_TIMEOUT_US / POLL_US {
        checked_interrupt_status(io)?;
        let present = io.read32(PRESENT);
        if present == u32::MAX {
            return Err(Error::HostUnavailable);
        }
        if present & (ACTIVE | DAT0_HIGH) == DAT0_HIGH {
            let host = powered_host(io)?;
            if host.present & (ACTIVE | DAT0_HIGH) != DAT0_HIGH {
                return Err(Error::Timeout(Wait::Busy));
            }
            let setup = WriteSetup {
                control: host.host_control,
                control2: host.host_control2,
                system: io.read32(VENDOR_SYS_SW_CTRL),
                clock: host.clock,
                power: host.power,
                timeout: io.read8(TIMEOUT),
                enable: io.read32(INT_ENABLE),
            };
            let clocks = CLOCK_INT_ENABLE | CLOCK_INT_STABLE | CLOCK_CARD_ENABLE;
            let interrupts = INT_EVENTS | INT_CMD_DAT_ERRORS;
            if setup.control == u8::MAX
                || setup.control2 == u16::MAX
                || setup.system == u32::MAX
                || setup.clock == u16::MAX
                || setup.clock & clocks != clocks
                || setup.timeout != 0x0e
                || setup.enable == u32::MAX
                || setup.enable & interrupts != interrupts
            {
                return Err(Error::WriteSetupChanged);
            }
            return Ok(setup);
        }
        io.delay_us(POLL_US);
    }
    Err(Error::Timeout(Wait::Busy))
}

#[cfg(any(test, feature = "xavier-storage-write"))]
fn prepare_write(io: &mut impl Io) -> Result<(WriteSetup, u32), Error> {
    // Tegra194 pad calibration sequence. Keep CBoot's pull-up/down
    // offsets, voltage, tap, trim, strobe mode and frequency unchanged.
    // See tegra_sdhci_pad_autocalib in the Tegra SDHCI reference above.
    const PAD_CTRL: usize = 0x1e0;
    const CAL_CONFIG: usize = 0x1e4;
    const CAL_STATUS: usize = 0x1ec;
    const PAD_POWER: u32 = 1 << 31;
    const START: u32 = 1 << 31;
    const ENABLE: u32 = 1 << 29;
    const ACTIVE: u32 = 1 << 31;

    let setup = idle_write_setup(io)?;
    let pad = io.read32(PAD_CTRL);
    let config = io.read32(CAL_CONFIG);
    if pad == u32::MAX || config == u32::MAX || io.read32(CAL_STATUS) & ACTIVE != 0 {
        return Err(Error::WriteSetupChanged);
    }
    let gated = setup.clock & !CLOCK_CARD_ENABLE;
    io.write16(CLOCK, gated);
    if io.read16(CLOCK) != gated {
        io.write16(CLOCK, setup.clock);
        return Err(Error::WriteSetupChanged);
    }
    io.write32(PAD_CTRL, pad | PAD_POWER);
    io.delay_us(2);
    io.write32(CAL_CONFIG, config | START | ENABLE);
    io.delay_us(2);
    let mut status = io.read32(CAL_STATUS);
    for _ in 0..10_000 / POLL_US {
        if status & ACTIVE == 0 || status == u32::MAX {
            break;
        }
        io.delay_us(POLL_US);
        status = io.read32(CAL_STATUS);
    }
    // Restore the pad and card clock on every exit, including timeout.
    // Do not guess fixed drive strengths or proceed with an uncertain link.
    if status & ACTIVE != 0 {
        io.write32(CAL_CONFIG, config & !(START | ENABLE));
    }
    io.write32(PAD_CTRL, pad);
    io.write16(CLOCK, setup.clock);
    if status == u32::MAX {
        return Err(Error::HostUnavailable);
    }
    if status & ACTIVE != 0 {
        return Err(Error::Timeout(Wait::Calibration));
    }
    if idle_write_setup(io)? != setup || io.read32(PAD_CTRL) != pad {
        return Err(Error::WriteSetupChanged);
    }
    Ok((setup, status))
}

fn reset_lines(io: &mut impl Io) -> Result<(), Error> {
    // Tegra194 inherits the quirk requiring these two resets together.
    // Resetting the whole host would discard firmware's vendor state.
    io.write8(RESET, RESET_CMD_DAT);
    for _ in 0..HOST_TIMEOUT_US / POLL_US {
        let status = io.read8(RESET);
        if status == u8::MAX {
            return Err(Error::HostUnavailable);
        }
        if status & RESET_CMD_DAT == 0 {
            clear_transfer_status(io)?;
            return Ok(());
        }
        io.delay_us(POLL_US);
    }
    Err(Error::Timeout(Wait::Reset))
}

fn clear_transfer_status(io: &mut impl Io) -> Result<(), Error> {
    let status = io.read32(INT_STATUS);
    if status == u32::MAX {
        return Err(Error::HostUnavailable);
    }
    io.write32(INT_STATUS, status & (INT_EVENTS | 0xffff_0000));
    Ok(())
}

fn wait_lines(io: &mut impl Io, mask: u32) -> Result<(), Error> {
    for _ in 0..HOST_TIMEOUT_US / POLL_US {
        let status = io.read32(PRESENT);
        if status == u32::MAX {
            return Err(Error::HostUnavailable);
        }
        if status & mask == 0 {
            return Ok(());
        }
        io.delay_us(POLL_US);
    }
    Err(Error::Timeout(Wait::Inhibit))
}

fn checked_interrupt_status(io: &mut impl Io) -> Result<u32, Error> {
    let status = io.read32(INT_STATUS);
    if status == u32::MAX {
        return Err(Error::HostUnavailable);
    }
    if status & INT_ERRORS != 0 {
        return Err(Error::Interrupt(status));
    }
    Ok(status)
}

#[cfg(any(test, feature = "xavier-storage-write"))]
fn sample_write(io: &mut impl Io, point: WritePoint, waited_us: u32) -> Result<(), Error> {
    let present = io.read32(PRESENT);
    if present == u32::MAX {
        return Err(Error::HostUnavailable);
    }
    let status = checked_interrupt_status(io)?;
    let blocks = (io.read32(BLOCK_SIZE_COUNT) >> 16) as u16;
    io.trace(Event::WriteSample(WriteSample {
        point,
        waited_us,
        present,
        status,
        blocks,
    }));
    Ok(())
}

#[cfg(any(test, feature = "xavier-storage-write"))]
fn wait_write_transfer(io: &mut impl Io, first: bool) -> Result<(), Error> {
    const _: () = assert!(
        DATA_TIMEOUT_US.is_multiple_of(POLL_US)
            && (WRITE_TRANSFER_MAX_US - DATA_TIMEOUT_US).is_multiple_of(STATUS_INTERVAL_US)
    );
    let mut waited_us = 0;
    loop {
        let mut terminal = None;
        let delay = if waited_us < DATA_TIMEOUT_US {
            POLL_US
        } else {
            let present = io.read32(PRESENT);
            if present == u32::MAX {
                return Err(Error::HostUnavailable);
            }
            let card_busy = present & (DAT0_HIGH | INHIBIT_DAT) == INHIBIT_DAT;
            // On Xavier a filled FIFO can still be sending CMD24 when
            // DAT0 samples high. This permits waiting only. Never feed the
            // FIFO again and never infer completion from PRESENT alone.
            let mask =
                INHIBIT_CMD | INHIBIT_DAT | DOING_READ | DOING_WRITE | BUFFER_READ | BUFFER_WRITE;
            let transmitting = present & mask == INHIBIT_DAT | DOING_WRITE;
            if waited_us >= WRITE_TRANSFER_MAX_US || !(card_busy || transmitting) {
                terminal = Some(present);
            }
            STATUS_INTERVAL_US
        };
        // Read INT_STATUS after PRESENT so a completion that arrived
        // as DAT0 rose can still win. An interrupt error takes precedence.
        let status = checked_interrupt_status(io)?;
        if status & TRANSFER_DONE != 0 {
            if first {
                sample_write(io, WritePoint::Complete, waited_us)?;
            }
            io.write32(INT_STATUS, TRANSFER_DONE);
            return Ok(());
        }
        if first && waited_us == DATA_TIMEOUT_US {
            sample_write(io, WritePoint::Delayed, waited_us)?;
        }
        if let Some(present) = terminal {
            let host_control = io.read8(HOST_CONTROL);
            let transfer_mode = io.read16(TRANSFER_COMMAND); // Low halfword.
            let block = io.read32(BLOCK_SIZE_COUNT);
            return Err(Error::WriteTransferTimeout(WriteTimeout {
                waited_us,
                present,
                interrupt_status: status,
                interrupt_enable: io.read32(INT_ENABLE),
                response: io.read32(RESPONSE),
                clock: io.read16(CLOCK),
                timeout_control: io.read8(TIMEOUT),
                host_control,
                transfer_mode,
                block_size: block as u16,
                block_count: (block >> 16) as u16,
            }));
        }
        io.delay_us(delay);
        waited_us += delay;
    }
}

fn wait_interrupt(io: &mut impl Io, wanted: u32, phase: Wait, limit_us: u32) -> Result<(), Error> {
    for _ in 0..limit_us / POLL_US {
        let status = checked_interrupt_status(io)?;
        let ready = status & wanted != 0;
        let buffer = match phase {
            Wait::ReadBuffer => BUFFER_READ,
            #[cfg(any(test, feature = "xavier-storage-write"))]
            Wait::WriteBuffer => BUFFER_WRITE,
            _ => 0,
        };
        if ready && buffer != 0 {
            let present = io.read32(PRESENT);
            if present == u32::MAX {
                return Err(Error::HostUnavailable);
            }
            if present & buffer == 0 {
                io.delay_us(POLL_US);
                continue;
            }
        }
        if !ready && phase == Wait::Busy {
            let present = io.read32(PRESENT);
            if present == u32::MAX {
                return Err(Error::HostUnavailable);
            }
            if present & (DAT0_HIGH | INHIBIT_DAT) == DAT0_HIGH {
                return Ok(());
            }
        }
        if ready {
            io.write32(INT_STATUS, wanted);
            return Ok(());
        }
        io.delay_us(POLL_US);
    }
    Err(Error::Timeout(phase))
}

#[cfg(test)]
#[path = "emmc/tests.rs"]
mod tests;
