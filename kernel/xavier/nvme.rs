//! Polled NVMe over PCIe for one controller and its first active namespace.
//! The caller owns PCI configuration, MMIO, and the coherent DMA window.
//! See the [NVM Express Base specification] for controller and queue setup,
//! and the [NVM Command Set specification] for Identify Namespace and Read.
//! Run the hosted and emulator tests with `python3 kernel/xavier/nvme_qtest.py`.
//! Pass `--write-test` to include an independent writable temporary disk.
//!
//! [NVM Express Base specification]: https://nvmexpress.org/wp-content/uploads/NVM-Express-Base-Specification-Revision-2.1-2024.08.05-Ratified.pdf
//! [NVM Command Set specification]: https://nvmexpress.org/wp-content/uploads/NVM-Express-NVM-Command-Set-Specification-Revision-1.1-2024.08.05-Ratified.pdf

pub const PAGE_SIZE: usize = 4096;
pub const DMA_PAGES: usize = 5;
pub const SECTOR_SIZE: usize = 512;

const CAP: usize = 0x00;
const INTMS: usize = 0x0c;
const CC: usize = 0x14;
const CSTS: usize = 0x1c;
const AQA: usize = 0x24;
const ASQ: usize = 0x28;
const ACQ: usize = 0x30;
const DOORBELL: usize = 0x1000;

const CC_ENABLE: u32 = 1;
const CC_SHUTDOWN: u32 = 1 << 14;
const CC_SHUTDOWN_MASK: u32 = 3 << 14;
const CC_ENTRY_SIZES: u32 = (6 << 16) | (4 << 20);
const CSTS_READY: u32 = 1;
const CSTS_FATAL: u32 = 2;
const CSTS_SHUTDOWN_COMPLETE: u32 = 2 << 2;
const CSTS_SHUTDOWN_MASK: u32 = 3 << 2;

const ADMIN_SQ: usize = 0;
const ADMIN_CQ: usize = 1;
const IO_SQ: usize = 2;
const IO_CQ: usize = 3;
const DATA: usize = 4;
const IO_ID: u16 = 1;
const SQ_WORDS: usize = 16;
const CQ_WORDS: usize = 4;
const MAX_DEPTH: u16 = 16;
const POLL_US: u32 = 50;
const TIMEOUT_UNIT_US: u32 = 500_000;
const COMMAND_TIMEOUT_US: u32 = 5_000_000;
const SHUTDOWN_TIMEOUT_US: u32 = 5_000_000;

const IDENTIFY: u8 = 0x06;
const IDENTIFY_NAMESPACE: u32 = 0;
const IDENTIFY_CONTROLLER: u32 = 1;
const IDENTIFY_ACTIVE_LIST: u32 = 2;
const SET_FEATURES: u8 = 0x09;
const NUMBER_OF_QUEUES: u32 = 7;
const CREATE_IO_SQ: u8 = 0x01;
const CREATE_IO_CQ: u8 = 0x05;
const READ: u8 = 0x02;
#[cfg(any(test, feature = "xavier-storage-write"))]
const WRITE: u8 = 0x01;
#[cfg(any(test, feature = "xavier-storage-write"))]
const FLUSH: u8 = 0x00;

/// Supply an exclusive controller BAR and five disjoint, coherent 4 KiB
/// pages. MMIO offsets are bytes and DMA indices are little-endian dwords.
/// DMA addresses are device-visible and stay pinned until disable succeeds.
/// Enable PCI memory decoding and bus mastering with MSI-X disabled.
/// The barrier orders CPU stores before doorbells and DMA reads after the
/// completion phase bit. The driver masks legacy/MSI delivery in INTMS.
pub trait Host {
    fn read32(&mut self, offset: usize) -> u32;
    fn write32(&mut self, offset: usize, value: u32);
    fn dma_address(&self, page: usize) -> u64;
    fn dma_read32(&mut self, page: usize, index: usize) -> u32;
    fn dma_write32(&mut self, page: usize, index: usize, value: u32);
    fn barrier(&mut self);
    fn delay_us(&mut self, us: u32);

    /// Number of mapped BAR bytes that the driver may access.
    fn mmio_bytes(&self) -> usize {
        0x2000
    }

    fn trace(&mut self, _event: Event) {}
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Namespace {
    pub id: u32,
    pub blocks: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wait {
    Disable,
    Enable,
    Shutdown,
    Command { queue: u16, opcode: u8 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    ControllerAbsent,
    ControllerFatal,
    UnsupportedController,
    UnsupportedNamespace,
    NoNamespace,
    InvalidDma,
    MmioWindow,
    NotReady,
    AlreadyInitialized,
    InvalidTransferSize,
    LbaOutOfRange,
    Timeout(Wait),
    UnexpectedCompletion { queue: u16, cid: u16 },
    CommandStatus { queue: u16, opcode: u8, status: u16 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    Disabled,
    AdminReady { depth: u16, stride: usize },
    Ready(Namespace),
    ShutdownComplete,
    Error(Error),
}

struct Queue {
    id: u16,
    depth: u16,
    tail: u16,
    head: u16,
    phase: bool,
    cid: u16,
}

impl Queue {
    const fn new(id: u16, depth: u16) -> Self {
        Self {
            id,
            depth,
            tail: 0,
            head: 0,
            phase: true,
            cid: 0,
        }
    }

    fn submit(
        &mut self,
        host: &mut impl Host,
        stride: usize,
        mut cmd: [u32; SQ_WORDS],
    ) -> Result<(), Error> {
        let opcode = cmd[0] as u8;
        if status(host, true)? & CSTS_READY == 0 {
            return Err(Error::NotReady);
        }
        let sq = usize::from(self.id) * 2;
        let cq = sq + 1;
        let cid = self.cid;
        self.cid = self.cid.wrapping_add(1);
        cmd[0] |= u32::from(cid) << 16;
        let start = usize::from(self.tail) * SQ_WORDS;
        for (i, value) in cmd.into_iter().enumerate() {
            host.dma_write32(sq, start + i, value);
        }
        self.tail = (self.tail + 1) % self.depth;
        host.barrier();
        host.write32(DOORBELL + sq * stride, u32::from(self.tail));

        let start = usize::from(self.head) * CQ_WORDS;
        for poll in 0..=COMMAND_TIMEOUT_US / POLL_US {
            if status(host, true)? & CSTS_READY == 0 {
                return Err(Error::NotReady);
            }
            // The controller flips the phase after a traversal of the CQ.
            let phase = host.dma_read32(cq, start + 3) & (1 << 16) != 0;
            if phase == self.phase {
                host.barrier();
                let last = host.dma_read32(cq, start + 3);
                let source = host.dma_read32(cq, start + 2);
                if (source >> 16) as u16 != self.id
                    || source as u16 != self.tail
                    || last as u16 != cid
                {
                    return Err(Error::UnexpectedCompletion {
                        queue: self.id,
                        cid: last as u16,
                    });
                }
                self.head += 1;
                if self.head == self.depth {
                    self.head = 0;
                    self.phase = !self.phase;
                }
                host.write32(DOORBELL + cq * stride, u32::from(self.head));
                let completion = (last >> 17) as u16;
                if completion & 0x7ff != 0 {
                    return Err(Error::CommandStatus {
                        queue: self.id,
                        opcode,
                        status: completion,
                    });
                }
                return Ok(());
            }
            if poll != COMMAND_TIMEOUT_US / POLL_US {
                host.delay_us(POLL_US);
            }
        }
        Err(Error::Timeout(Wait::Command {
            queue: self.id,
            opcode,
        }))
    }
}

// The physical driver owns the mapping for the controller lifetime.
// The host tests borrow their emulator to inspect it after shutdown.
#[cfg(test)]
impl<T: Host> Host for &mut T {
    fn read32(&mut self, o: usize) -> u32 {
        (**self).read32(o)
    }
    fn write32(&mut self, o: usize, v: u32) {
        (**self).write32(o, v)
    }
    fn dma_address(&self, p: usize) -> u64 {
        (**self).dma_address(p)
    }
    fn dma_read32(&mut self, p: usize, i: usize) -> u32 {
        (**self).dma_read32(p, i)
    }
    fn dma_write32(&mut self, p: usize, i: usize, v: u32) {
        (**self).dma_write32(p, i, v)
    }
    fn delay_us(&mut self, t: u32) {
        (**self).delay_us(t)
    }
    fn barrier(&mut self) {
        (**self).barrier()
    }
    fn mmio_bytes(&self) -> usize {
        (**self).mmio_bytes()
    }
    fn trace(&mut self, e: Event) {
        (**self).trace(e)
    }
}

pub struct Controller<H: Host> {
    host: H,
    admin: Queue,
    io: Queue,
    stride: usize,
    ready_us: u32,
    dma: [u64; DMA_PAGES],
    namespace: Option<Namespace>,
}

impl<H: Host> Controller<H> {
    pub const fn new(host: H) -> Self {
        Self {
            host,
            admin: Queue::new(0, 0),
            io: Queue::new(IO_ID, 0),
            stride: 0,
            ready_us: TIMEOUT_UNIT_US,
            dma: [0; DMA_PAGES],
            namespace: None,
        }
    }

    /// Reset the controller, identify its first active namespace and create
    /// one I/O queue pair. If startup fails while the controller is ready,
    /// attempt to disable it. Keep DMA pinned until a disable or shutdown
    /// has reported success.
    pub fn initialize(&mut self) -> Result<Namespace, Error> {
        if self.namespace.is_some() {
            return Err(Error::AlreadyInitialized);
        }
        self.configure()?;
        match self.start() {
            Ok(namespace) => {
                self.namespace = Some(namespace);
                self.host.trace(Event::Ready(namespace));
                Ok(namespace)
            }
            Err(error) => {
                self.host.trace(Event::Error(error));
                if status(&mut self.host, false).is_ok_and(|value| value & CSTS_READY != 0)
                    && let Err(stop_error) = self.disable()
                {
                    self.host.trace(Event::Error(stop_error));
                }
                Err(error)
            }
        }
    }

    fn configure(&mut self) -> Result<(), Error> {
        if self.host.mmio_bytes() < ACQ + 8 {
            return Err(Error::MmioWindow);
        }
        let cap = u64::from(self.host.read32(CAP)) | (u64::from(self.host.read32(CAP + 4)) << 32);
        if cap == u64::MAX {
            return Err(Error::ControllerAbsent);
        }
        let depth = (u32::from(cap as u16) + 1).min(u32::from(MAX_DEPTH)) as u16;
        // Require 4 KiB pages, the NVM command set, and room for one
        // outstanding command in addition to the ring's empty slot.
        if (cap >> 48) & 15 != 0 || cap & (1 << 37) == 0 || depth < 2 {
            return Err(Error::UnsupportedController);
        }
        let stride = 4 << ((cap >> 32) & 15);
        if self.host.mmio_bytes() < DOORBELL + 3 * stride + 4 {
            return Err(Error::MmioWindow);
        }
        self.stride = stride;
        self.ready_us = ((cap >> 24) as u8 as u32).max(1) * TIMEOUT_UNIT_US;

        for i in 0..DMA_PAGES {
            let address = self.host.dma_address(i);
            if address == 0
                || !address.is_multiple_of(PAGE_SIZE as u64)
                || self.dma[..i].contains(&address)
            {
                return Err(Error::InvalidDma);
            }
            self.dma[i] = address;
        }

        // Only clear or publish queue storage once the old controller
        // configuration is disabled and can no longer fetch from it.
        self.disable()?;
        self.admin = Queue::new(0, depth);
        self.io = Queue::new(IO_ID, depth);
        for page in 0..DMA_PAGES {
            self.clear_page(page);
        }
        self.host.barrier();
        self.host.write32(INTMS, u32::MAX);
        let entries = u32::from(depth - 1);
        self.host.write32(AQA, (entries << 16) | entries);
        self.write_address(ASQ, self.dma[ADMIN_SQ]);
        self.write_address(ACQ, self.dma[ADMIN_CQ]);
        self.host.barrier();
        self.host.write32(CC, CC_ENTRY_SIZES | CC_ENABLE);
        Ok(())
    }

    fn start(&mut self) -> Result<Namespace, Error> {
        wait(
            &mut self.host,
            Wait::Enable,
            CSTS_READY,
            CSTS_READY,
            self.ready_us,
        )?;
        self.host.trace(Event::AdminReady {
            depth: self.admin.depth,
            stride: self.stride,
        });
        self.identify(0, IDENTIFY_CONTROLLER)?;
        let entries = self.host.dma_read32(DATA, 512 / 4);
        if !entry_size_supported(entries as u8, 6) || !entry_size_supported((entries >> 8) as u8, 4)
        {
            return Err(Error::UnsupportedController);
        }
        if self.host.dma_read32(DATA, 516 / 4) == 0 {
            return Err(Error::NoNamespace);
        }

        self.identify(0, IDENTIFY_ACTIVE_LIST)?;
        let id = self.host.dma_read32(DATA, 0);
        if id == 0 || id == u32::MAX {
            return Err(Error::NoNamespace);
        }

        self.identify(id, IDENTIFY_NAMESPACE)?;
        let blocks = u64::from(self.host.dma_read32(DATA, 0))
            | (u64::from(self.host.dma_read32(DATA, 1)) << 32);
        let formats = self.host.dma_read32(DATA, 24 / 4);
        let highest_format = (formats >> 8) as u8;
        let selected = (formats >> 16) as u8;
        let format = (selected & 0x0f) | ((selected & 0x60) >> 1);
        let protection = (self.host.dma_read32(DATA, 28 / 4) >> 8) & 7;
        if blocks == 0 || format > highest_format || protection != 0 {
            return Err(Error::UnsupportedNamespace);
        }
        let layout = self.host.dma_read32(DATA, 128 / 4 + usize::from(format));
        if layout & 0x00ff_ffff != 9 << 16 {
            return Err(Error::UnsupportedNamespace);
        }

        // Set Features requests one submission and completion queue. Both
        // counts are zero-based, as are the queue size and Read NLB fields.
        let mut request = command(SET_FEATURES, 0, 0);
        request[10] = NUMBER_OF_QUEUES;
        self.admin.submit(&mut self.host, self.stride, request)?;
        let id_and_size = u32::from(IO_ID) | (u32::from(self.io.depth - 1) << 16);
        let mut cq = command(CREATE_IO_CQ, 0, self.dma[IO_CQ]);
        cq[10] = id_and_size;
        cq[11] = 1; // Physically contiguous, interrupts disabled.
        self.admin.submit(&mut self.host, self.stride, cq)?;
        let mut sq = command(CREATE_IO_SQ, 0, self.dma[IO_SQ]);
        sq[10] = id_and_size;
        sq[11] = (u32::from(IO_ID) << 16) | 1;
        self.admin.submit(&mut self.host, self.stride, sq)?;
        Ok(Namespace { id, blocks })
    }

    /// Read exactly one 512-byte logical block.
    pub fn read_sector(&mut self, lba: u64, out: &mut [u8; SECTOR_SIZE]) -> Result<(), Error> {
        self.read_sectors(lba, out)
    }

    /// Read 1 to 8 contiguous sectors in one command.
    /// The output changes only after a successful completion.
    pub fn read_sectors(&mut self, lba: u64, out: &mut [u8]) -> Result<(), Error> {
        let read = self.data_command(READ, lba, out.len())?;
        self.submit_io(read)?;
        for (i, dst) in out.chunks_exact_mut(4).enumerate() {
            dst.copy_from_slice(&self.host.dma_read32(DATA, i).to_le_bytes());
        }
        Ok(())
    }

    /// Write 1 to 8 contiguous sectors using the single-page bounce buffer.
    /// Call [`Self::flush`] to wait for the controller to persist the data.
    #[cfg(any(test, feature = "xavier-storage-write"))]
    pub fn write_sectors(&mut self, lba: u64, data: &[u8]) -> Result<(), Error> {
        let write = self.data_command(WRITE, lba, data.len())?;
        for (i, word) in data.chunks_exact(4).enumerate() {
            self.host.dma_write32(
                DATA,
                i,
                u32::from_le_bytes(word.try_into().expect("DMA dword")),
            );
        }
        self.submit_io(write)
    }

    /// Flush preceding writes to the selected namespace.
    #[cfg(any(test, feature = "xavier-storage-write"))]
    pub fn flush(&mut self) -> Result<(), Error> {
        let ns = self.namespace.ok_or(Error::NotReady)?;
        self.submit_io(command(FLUSH, ns.id, 0))
    }

    fn data_command(&self, opcode: u8, lba: u64, bytes: usize) -> Result<[u32; SQ_WORDS], Error> {
        let ns = self.namespace.ok_or(Error::NotReady)?;
        if !(SECTOR_SIZE..=PAGE_SIZE).contains(&bytes) || !bytes.is_multiple_of(SECTOR_SIZE) {
            return Err(Error::InvalidTransferSize);
        }
        let sectors = (bytes / SECTOR_SIZE) as u32;
        if ns
            .blocks
            .checked_sub(lba)
            .is_none_or(|remaining| remaining < u64::from(sectors))
        {
            return Err(Error::LbaOutOfRange);
        }

        let mut request = command(opcode, ns.id, self.dma[DATA]);
        request[10] = lba as u32;
        request[11] = (lba >> 32) as u32;
        request[12] = sectors - 1;
        Ok(request)
    }

    fn submit_io(&mut self, request: [u32; SQ_WORDS]) -> Result<(), Error> {
        let result = self.io.submit(&mut self.host, self.stride, request);
        if let Err(error) = result {
            // A valid command failure consumes the CQ entry. A timeout,
            // missing controller, or mismatched CQ entry requires reset.
            if !matches!(error, Error::CommandStatus { .. }) {
                self.namespace = None;
            }
            self.host.trace(Event::Error(error));
        }
        result
    }

    /// Request normal shutdown and disable DMA before returning success.
    /// Use disable after a command timeout or other failed queue state.
    pub fn shutdown(&mut self) -> Result<(), Error> {
        self.namespace.take().ok_or(Error::NotReady)?;
        let result = (|| {
            let config = self.host.read32(CC);
            if config == u32::MAX {
                return Err(Error::ControllerAbsent);
            }
            if config & CC_ENABLE == 0 || status(&mut self.host, true)? & CSTS_READY == 0 {
                return Err(Error::NotReady);
            }
            self.host
                .write32(CC, (config & !CC_SHUTDOWN_MASK) | CC_SHUTDOWN);
            wait(
                &mut self.host,
                Wait::Shutdown,
                CSTS_SHUTDOWN_MASK,
                CSTS_SHUTDOWN_COMPLETE,
                SHUTDOWN_TIMEOUT_US,
            )?;
            self.host.trace(Event::ShutdownComplete);
            Ok(())
        })();
        let disabled = self.disable();
        result.and(disabled)
    }

    /// Stop DMA by clearing CC.EN and observing CSTS.RDY clear.
    /// A failure leaves DMA ownership with the controller.
    pub fn disable(&mut self) -> Result<(), Error> {
        self.namespace = None;
        if self.host.mmio_bytes() < ACQ + 8 {
            return Err(Error::MmioWindow);
        }
        let config = self.host.read32(CC);
        if config == u32::MAX {
            return Err(Error::ControllerAbsent);
        }
        if config & CC_ENABLE != 0 {
            // Changing CC.EN while the previous enable transition still
            // has CSTS.RDY clear is undefined. Allow it to settle first.
            wait(
                &mut self.host,
                Wait::Disable,
                CSTS_READY,
                CSTS_READY,
                self.ready_us,
            )?;
            self.host
                .write32(CC, config & !(CC_ENABLE | CC_SHUTDOWN_MASK));
        }
        wait(&mut self.host, Wait::Disable, CSTS_READY, 0, self.ready_us)?;
        self.host.barrier();
        self.host.trace(Event::Disabled);
        Ok(())
    }

    fn identify(&mut self, nsid: u32, selector: u32) -> Result<(), Error> {
        self.clear_page(DATA);
        let mut cmd = command(IDENTIFY, nsid, self.dma[DATA]);
        cmd[10] = selector;
        self.admin.submit(&mut self.host, self.stride, cmd)
    }

    fn clear_page(&mut self, page: usize) {
        for index in 0..PAGE_SIZE / 4 {
            self.host.dma_write32(page, index, 0);
        }
    }

    fn write_address(&mut self, reg: usize, address: u64) {
        self.host.write32(reg, address as u32);
        self.host.write32(reg + 4, (address >> 32) as u32);
    }
}

fn command(opcode: u8, namespace: u32, data: u64) -> [u32; SQ_WORDS] {
    let mut words = [0; SQ_WORDS];
    words[0] = u32::from(opcode);
    words[1] = namespace;
    words[6] = data as u32;
    words[7] = (data >> 32) as u32;
    words
}

fn entry_size_supported(encoded: u8, shift: u8) -> bool {
    encoded & 15 <= shift && shift <= encoded >> 4
}

fn status(host: &mut impl Host, check_fatal: bool) -> Result<u32, Error> {
    let value = host.read32(CSTS);
    if value == u32::MAX {
        return Err(Error::ControllerAbsent);
    }
    if check_fatal && value & CSTS_FATAL != 0 {
        return Err(Error::ControllerFatal);
    }
    Ok(value)
}

fn wait(
    host: &mut impl Host,
    state: Wait,
    mask: u32,
    expected: u32,
    limit_us: u32,
) -> Result<(), Error> {
    for poll in 0..=limit_us / POLL_US {
        if status(host, state != Wait::Disable)? & mask == expected {
            return Ok(());
        }
        if poll != limit_us / POLL_US {
            host.delay_us(POLL_US);
        }
    }
    Err(Error::Timeout(state))
}

#[cfg(test)]
#[path = "nvme_tests.rs"]
mod tests;
