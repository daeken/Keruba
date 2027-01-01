use super::*;

const BASE: u64 = 0x10_0000_0000;
const TEST_NSID: u32 = 7;
const TEST_BLOCKS: u64 = (1 << 35) + 3;
const TEST_DEPTH: u16 = 2;

struct Mock {
    pages: [[u32; PAGE_SIZE / 4]; DMA_PAGES],
    registers: [u32; 16],
    addresses: [u64; DMA_PAGES],
    commands: Vec<(u16, [u32; SQ_WORDS])>,
    writes: Vec<(usize, u32)>,
    written_data: Vec<(u64, Vec<u32>)>,
    trace: Vec<Event>,
    tails: [u16; 2],
    heads: [u16; 2],
    phase: [bool; 2],
    now: u32,
    dirty: bool,
    completion: Option<(usize, usize)>,
    completion_seen: bool,
    acquired: bool,
    bad_cid: bool,
    command_status: u16,
    skip_completion: bool,
    stuck_enable: bool,
    stuck_shutdown: bool,
    ns_format: u32,
    active_namespace: u32,
    bar_bytes: usize,
}

impl Mock {
    fn new() -> Self {
        let mut registers = [0; 16];
        registers[CAP / 4] = u32::from(TEST_DEPTH - 1) | (1 << 24);
        // NVMe command set and a 16-byte doorbell stride.
        registers[CAP / 4 + 1] = (1 << 5) | 2;
        // Inherited controller state must be disabled before queue writes.
        registers[CC / 4] = CC_ENABLE;
        registers[CSTS / 4] = CSTS_READY;
        Self {
            pages: [[0xffff_ffff; PAGE_SIZE / 4]; DMA_PAGES],
            registers,
            addresses: core::array::from_fn(|page| BASE + (page * PAGE_SIZE) as u64),
            commands: Vec::new(),
            writes: Vec::new(),
            written_data: Vec::new(),
            trace: Vec::new(),
            tails: [0; 2],
            heads: [0; 2],
            phase: [true; 2],
            now: 0,
            dirty: false,
            completion: None,
            completion_seen: false,
            acquired: false,
            bad_cid: false,
            command_status: 0,
            skip_completion: false,
            stuck_enable: false,
            stuck_shutdown: false,
            ns_format: 9 << 16,
            active_namespace: TEST_NSID,
            bar_bytes: 0x2000,
        }
    }

    fn submit(&mut self, queue: usize, value: u32) {
        assert!(!self.dirty);
        assert!(self.completion.is_none());
        let sq = queue * 2;
        let cq = sq + 1;
        let start = usize::from(self.tails[queue]) * SQ_WORDS;
        let cmd: [u32; SQ_WORDS] = self.pages[sq][start..start + SQ_WORDS].try_into().unwrap();
        assert_eq!(value, u32::from((self.tails[queue] + 1) % TEST_DEPTH));
        self.tails[queue] = value as u16;
        let opcode = cmd[0] as u8;
        self.commands.push((queue as u16, cmd));
        if self.skip_completion {
            return;
        }

        match (queue, opcode, cmd[10]) {
            (0, IDENTIFY, IDENTIFY_CONTROLLER) => {
                assert_eq!(cmd[1], 0);
                assert_eq!(pointer(&cmd), self.addresses[DATA]);
                self.pages[DATA][512 / 4] = 0x4466;
                self.pages[DATA][516 / 4] = 1;
            }
            (0, IDENTIFY, IDENTIFY_ACTIVE_LIST) => {
                assert_eq!(cmd[1], 0);
                assert_eq!(pointer(&cmd), self.addresses[DATA]);
                self.pages[DATA][0] = self.active_namespace;
            }
            (0, IDENTIFY, IDENTIFY_NAMESPACE) => {
                assert_eq!(cmd[1], TEST_NSID);
                assert_eq!(pointer(&cmd), self.addresses[DATA]);
                self.pages[DATA][0] = TEST_BLOCKS as u32;
                self.pages[DATA][1] = (TEST_BLOCKS >> 32) as u32;
                self.pages[DATA][128 / 4] = self.ns_format;
            }
            (0, SET_FEATURES, NUMBER_OF_QUEUES) => assert_eq!(cmd[11], 0),
            (0, CREATE_IO_CQ, 0x0001_0001) => {
                assert_eq!(pointer(&cmd), self.addresses[IO_CQ]);
                assert_eq!(cmd[11], 1);
            }
            (0, CREATE_IO_SQ, 0x0001_0001) => {
                assert_eq!(pointer(&cmd), self.addresses[IO_SQ]);
                assert_eq!(cmd[11], 0x0001_0001);
            }
            (1, READ | WRITE, _) => {
                assert_eq!(cmd[1], TEST_NSID);
                assert_eq!(pointer(&cmd), self.addresses[DATA]);
                assert_eq!(&cmd[8..10], &[0; 2]);
                assert_eq!(&cmd[13..16], &[0; 3]);
                let lba = u64::from(cmd[10]) | (u64::from(cmd[11]) << 32);
                assert!(cmd[12] < (PAGE_SIZE / SECTOR_SIZE) as u32);
                let sectors = cmd[12] as usize + 1;
                assert!(lba + sectors as u64 <= TEST_BLOCKS);
                let words_per_sector = SECTOR_SIZE / 4;
                let words = &mut self.pages[DATA][..sectors * words_per_sector];
                if opcode == READ {
                    for (sector, payload) in words.chunks_exact_mut(words_per_sector).enumerate() {
                        for (word, dst) in payload.iter_mut().enumerate() {
                            *dst = content(lba + sector as u64, word);
                        }
                    }
                } else if self.command_status == 0 {
                    self.written_data.push((lba, words.to_vec()));
                }
            }
            (1, FLUSH, 0) => {
                assert_eq!(cmd[1], TEST_NSID);
                assert_eq!(&cmd[2..], &[0; SQ_WORDS - 2]);
            }
            _ => panic!("unexpected command"),
        }
        let start = usize::from(self.heads[queue]) * CQ_WORDS;
        let cid = ((cmd[0] >> 16) as u16).wrapping_add(u16::from(self.bad_cid));
        self.pages[cq][start + 2] = ((queue as u32) << 16) | value;
        self.pages[cq][start + 3] = u32::from(cid)
            | (u32::from(self.phase[queue]) << 16)
            | (u32::from(self.command_status) << 17);
        self.completion = Some((cq, start));
        self.completion_seen = false;
        self.acquired = false;
    }
}

impl Host for Mock {
    fn read32(&mut self, offset: usize) -> u32 {
        self.registers[offset / 4]
    }

    fn write32(&mut self, offset: usize, value: u32) {
        self.writes.push((offset, value));
        if offset < DOORBELL {
            self.registers[offset / 4] = value;
            if offset == CC {
                if value & CC_ENABLE == 0 {
                    self.registers[CSTS / 4] = 0;
                    self.tails = [0; 2];
                    self.heads = [0; 2];
                    self.phase = [true; 2];
                    self.completion = None;
                } else if !self.stuck_enable {
                    self.registers[CSTS / 4] = CSTS_READY;
                    if value & CC_SHUTDOWN != 0 && !self.stuck_shutdown {
                        self.registers[CSTS / 4] |= CSTS_SHUTDOWN_COMPLETE;
                    }
                }
            }
            return;
        }
        let doorbell = (offset - DOORBELL) / 16;
        let queue = doorbell / 2;
        if doorbell % 2 == 0 {
            self.submit(queue, value);
        } else {
            assert!(self.acquired);
            assert_eq!(self.completion.take().unwrap().0, doorbell);
            self.heads[queue] = (self.heads[queue] + 1) % TEST_DEPTH;
            assert_eq!(value, u32::from(self.heads[queue]));
            if self.heads[queue] == 0 {
                self.phase[queue] = !self.phase[queue];
            }
        }
    }

    fn dma_address(&self, page: usize) -> u64 {
        self.addresses[page]
    }

    fn dma_read32(&mut self, page: usize, index: usize) -> u32 {
        if let Some((cq, start)) = self.completion
            && page == cq
        {
            if index == start + 3 {
                self.completion_seen = true;
            } else {
                assert!(self.acquired);
            }
        }
        self.pages[page][index]
    }

    fn dma_write32(&mut self, page: usize, index: usize, value: u32) {
        if page == ADMIN_CQ || page == IO_CQ {
            assert_eq!(self.registers[CSTS / 4] & CSTS_READY, 0);
        }
        self.pages[page][index] = value;
        self.dirty = true;
    }

    fn barrier(&mut self) {
        self.dirty = false;
        self.acquired |= self.completion_seen;
    }

    fn delay_us(&mut self, us: u32) {
        self.now += us;
    }

    fn trace(&mut self, event: Event) {
        self.trace.push(event);
    }

    fn mmio_bytes(&self) -> usize {
        self.bar_bytes
    }
}

fn pointer(cmd: &[u32; SQ_WORDS]) -> u64 {
    u64::from(cmd[6]) | (u64::from(cmd[7]) << 32)
}

fn content(lba: u64, word: usize) -> u32 {
    (lba as u32) ^ ((lba >> 32) as u32) ^ (word as u32)
}

#[test]
fn resets_identifies_reads_through_wrap_and_shuts_down() {
    let mut host = Mock::new();
    {
        let mut driver = Controller::new(&mut host);
        assert_eq!(
            driver.initialize(),
            Ok(Namespace {
                id: TEST_NSID,
                blocks: TEST_BLOCKS
            })
        );
        assert_eq!(driver.initialize(), Err(Error::AlreadyInitialized));
        let mut sector = [0; SECTOR_SIZE];
        assert_eq!(
            driver.read_sector(TEST_BLOCKS, &mut sector),
            Err(Error::LbaOutOfRange)
        );
        for lba in [0, 1, (1 << 35) + 2, 17, 512] {
            driver.read_sector(lba, &mut sector).unwrap();
            for (i, bytes) in sector.chunks_exact(4).enumerate() {
                assert_eq!(bytes, content(lba, i).to_le_bytes());
            }
        }
        driver.shutdown().unwrap();
        assert_eq!(driver.read_sector(0, &mut sector), Err(Error::NotReady));
    }
    assert_eq!(host.writes[0], (CC, 0));
    assert!(host.writes.contains(&(AQA, 0x0001_0001)));
    assert!(host.writes.contains(&(ASQ + 4, (BASE >> 32) as u32)));
    assert_eq!(
        host.commands
            .iter()
            .map(|(queue, cmd)| (*queue, cmd[0] as u8))
            .collect::<Vec<_>>(),
        [
            (0, IDENTIFY),
            (0, IDENTIFY),
            (0, IDENTIFY),
            (0, SET_FEATURES),
            (0, CREATE_IO_CQ),
            (0, CREATE_IO_SQ),
            (1, READ),
            (1, READ),
            (1, READ),
            (1, READ),
            (1, READ)
        ]
    );
    assert_eq!(host.registers[CSTS / 4], 0);
    assert!(host.trace.contains(&Event::ShutdownComplete));
}

#[test]
fn invalid_geometry_and_namespace_leave_no_live_queue() {
    let mut host = Mock::new();
    host.addresses[DATA] = host.addresses[ADMIN_SQ];
    assert_eq!(
        Controller::new(&mut host).initialize(),
        Err(Error::InvalidDma)
    );
    assert!(host.writes.is_empty());

    let mut host = Mock::new();
    host.bar_bytes = DOORBELL + 3 * 16;
    assert_eq!(
        Controller::new(&mut host).initialize(),
        Err(Error::MmioWindow)
    );
    assert!(host.writes.is_empty());

    let mut host = Mock::new();
    host.ns_format = 12 << 16;
    assert_eq!(
        Controller::new(&mut host).initialize(),
        Err(Error::UnsupportedNamespace)
    );
    assert_eq!(host.registers[CSTS / 4], 0);

    let mut host = Mock::new();
    host.active_namespace = 0;
    assert_eq!(
        Controller::new(&mut host).initialize(),
        Err(Error::NoNamespace)
    );
    assert_eq!(host.registers[CSTS / 4], 0);
}

#[test]
fn timeouts_are_bounded_and_do_not_leave_an_accessible_queue() {
    let mut host = Mock::new();
    host.stuck_enable = true;
    assert_eq!(
        Controller::new(&mut host).initialize(),
        Err(Error::Timeout(Wait::Enable))
    );
    assert_eq!(host.now, TIMEOUT_UNIT_US);
    assert_eq!(host.registers[CSTS / 4], 0);
    assert_eq!(host.registers[CC / 4] & CC_ENABLE, CC_ENABLE);

    let mut host = Mock::new();
    host.stuck_shutdown = true;
    let mut driver = Controller::new(&mut host);
    driver.initialize().unwrap();
    assert_eq!(driver.shutdown(), Err(Error::Timeout(Wait::Shutdown)));
    assert_eq!(host.now, SHUTDOWN_TIMEOUT_US);
    assert_eq!(host.registers[CSTS / 4], 0);
}

#[test]
fn disable_waits_for_an_inherited_enable_transition() {
    let mut host = Mock::new();
    host.registers[CSTS / 4] = 0;
    let mut driver = Controller::new(&mut host);
    assert_eq!(driver.disable(), Err(Error::Timeout(Wait::Disable)));
    assert_eq!(driver.host.registers[CC / 4] & CC_ENABLE, CC_ENABLE);
    assert!(driver.host.writes.is_empty());

    driver.host.registers[CSTS / 4] = CSTS_READY | CSTS_FATAL;
    driver.disable().unwrap();
    assert_eq!(driver.host.registers[CC / 4] & CC_ENABLE, 0);
}

#[test]
fn bad_completion_or_timeout_requires_reset_but_valid_error_consumes_the_entry() {
    let mut host = Mock::new();
    let mut driver = Controller::new(&mut host);
    driver.initialize().unwrap();
    let mut sector = [0x55; SECTOR_SIZE];

    driver.host.command_status = 2;
    assert_eq!(
        driver.read_sector(0, &mut sector),
        Err(Error::CommandStatus {
            queue: 1,
            opcode: READ,
            status: 2
        })
    );
    assert_eq!(sector, [0x55; SECTOR_SIZE]);
    driver.host.command_status = 0;
    driver.read_sector(1, &mut sector).unwrap();

    driver.host.bad_cid = true;
    assert!(matches!(
        driver.read_sector(0, &mut sector),
        Err(Error::UnexpectedCompletion { queue: 1, .. })
    ));
    assert_eq!(driver.read_sector(0, &mut sector), Err(Error::NotReady));
    driver.disable().unwrap();

    driver.host.bad_cid = false;
    driver.initialize().unwrap();
    driver.host.skip_completion = true;
    assert_eq!(
        driver.read_sector(0, &mut sector),
        Err(Error::Timeout(Wait::Command {
            queue: 1,
            opcode: READ
        }))
    );
    assert_eq!(driver.host.now, COMMAND_TIMEOUT_US);
    assert_eq!(driver.read_sector(0, &mut sector), Err(Error::NotReady));
    driver.disable().unwrap();
}

#[test]
fn read_sectors_bounds_and_data_for_two_through_eight_blocks() {
    let mut host = Mock::new();
    let mut driver = Controller::new(&mut host);
    assert_eq!(
        driver.read_sectors(0, &mut [0; PAGE_SIZE]),
        Err(Error::NotReady)
    );
    driver.initialize().unwrap();

    let mut data = [0xa5; PAGE_SIZE + SECTOR_SIZE];
    let before = driver.host.commands.len();
    for bytes in [0, SECTOR_SIZE - 1, SECTOR_SIZE + 1, PAGE_SIZE + SECTOR_SIZE] {
        assert_eq!(
            driver.read_sectors(0, &mut data[..bytes]),
            Err(Error::InvalidTransferSize)
        );
    }
    for start in [TEST_BLOCKS - 7, TEST_BLOCKS, u64::MAX - 1, u64::MAX] {
        assert_eq!(
            driver.read_sectors(start, &mut data[..PAGE_SIZE]),
            Err(Error::LbaOutOfRange)
        );
    }
    assert_eq!(driver.host.commands.len(), before);
    assert_eq!(data, [0xa5; PAGE_SIZE + SECTOR_SIZE]);

    for sectors in 2..=8 {
        let start = TEST_BLOCKS - sectors as u64;
        let bytes = sectors * SECTOR_SIZE;
        driver.read_sectors(start, &mut data[..bytes]).unwrap();
        for (i, sector) in data[..bytes].chunks_exact(SECTOR_SIZE).enumerate() {
            for (word, bytes) in sector.chunks_exact(4).enumerate() {
                assert_eq!(bytes, content(start + i as u64, word).to_le_bytes());
            }
        }
        assert_eq!(
            driver.host.commands.last().unwrap().1[12],
            sectors as u32 - 1
        );
    }
    assert_eq!(&data[PAGE_SIZE..], &[0xa5; SECTOR_SIZE]);

    data.fill(0xa5);
    driver.host.command_status = 2;
    assert_eq!(
        driver.read_sectors(0, &mut data[..PAGE_SIZE]),
        Err(Error::CommandStatus {
            queue: IO_ID,
            opcode: READ,
            status: 2
        })
    );
    assert_eq!(data, [0xa5; PAGE_SIZE + SECTOR_SIZE]);
}

#[test]
fn opt_in_write_validates_before_dma_and_reports_write_and_flush_errors() {
    let mut host = Mock::new();
    let mut driver = Controller::new(&mut host);
    driver.initialize().unwrap();
    let before = driver.host.commands.len();
    let original = driver.host.pages[DATA];
    let data = [0x5a; PAGE_SIZE + SECTOR_SIZE];
    for bytes in [0, SECTOR_SIZE - 1, SECTOR_SIZE + 1, PAGE_SIZE + SECTOR_SIZE] {
        assert_eq!(
            driver.write_sectors(0, &data[..bytes]),
            Err(Error::InvalidTransferSize)
        );
    }
    for start in [TEST_BLOCKS - 7, TEST_BLOCKS, u64::MAX] {
        assert_eq!(
            driver.write_sectors(start, &data[..PAGE_SIZE]),
            Err(Error::LbaOutOfRange)
        );
    }
    assert_eq!(driver.host.commands.len(), before);
    assert_eq!(driver.host.pages[DATA], original);

    driver.host.command_status = 2;
    assert_eq!(
        driver.write_sectors(0, &data[..PAGE_SIZE]),
        Err(Error::CommandStatus {
            queue: IO_ID,
            opcode: WRITE,
            status: 2
        })
    );
    assert_eq!(
        driver.flush(),
        Err(Error::CommandStatus {
            queue: IO_ID,
            opcode: FLUSH,
            status: 2
        })
    );
    assert!(driver.host.written_data.is_empty());

    driver.host.command_status = 0;
    driver
        .write_sectors(TEST_BLOCKS - 8, &data[..PAGE_SIZE])
        .unwrap();
    assert_eq!(driver.host.commands.last().unwrap().1[12], 7);
    assert_eq!(
        driver.host.written_data[0],
        (TEST_BLOCKS - 8, vec![0x5a5a_5a5a; PAGE_SIZE / 4])
    );
    driver
        .write_sectors(TEST_BLOCKS - 1, &[0x11; SECTOR_SIZE])
        .unwrap();
    assert_eq!(
        driver.host.written_data[1],
        (TEST_BLOCKS - 1, vec![0x1111_1111; SECTOR_SIZE / 4])
    );
    driver.flush().unwrap();

    driver.host.skip_completion = true;
    assert_eq!(
        driver.write_sectors(0, &data[..PAGE_SIZE]),
        Err(Error::Timeout(Wait::Command {
            queue: IO_ID,
            opcode: WRITE
        }))
    );
    assert_eq!(driver.flush(), Err(Error::NotReady));
    driver.disable().unwrap();
}

#[cfg(unix)]
mod qemu {
    use super::*;

    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixStream;

    const BAR: usize = 0xfebf_0000;
    const QTEST_DMA: u64 = 0x0010_0000;
    struct QTest(BufReader<UnixStream>);

    impl QTest {
        fn request(&mut self, command: core::fmt::Arguments<'_>) -> u64 {
            writeln!(self.0.get_mut(), "{command}").unwrap();
            self.0.get_mut().flush().unwrap();
            let mut reply = String::new();
            assert_ne!(self.0.read_line(&mut reply).unwrap(), 0);
            let reply = reply.trim();
            if reply == "OK" {
                return 0;
            }
            u64::from_str_radix(reply.strip_prefix("OK 0x").expect(reply), 16).unwrap()
        }
    }

    impl Host for QTest {
        fn read32(&mut self, offset: usize) -> u32 {
            self.request(format_args!("readl {:#x}", BAR + offset)) as u32
        }

        fn write32(&mut self, offset: usize, value: u32) {
            self.request(format_args!("writel {:#x} {value:#x}", BAR + offset));
        }

        fn dma_address(&self, page: usize) -> u64 {
            QTEST_DMA + (page * PAGE_SIZE) as u64
        }

        fn dma_read32(&mut self, page: usize, index: usize) -> u32 {
            let address = self.dma_address(page) + (index * 4) as u64;
            self.request(format_args!("readl {address:#x}")) as u32
        }

        fn dma_write32(&mut self, page: usize, index: usize, value: u32) {
            let address = self.dma_address(page) + (index * 4) as u64;
            self.request(format_args!("writel {address:#x} {value:#x}"));
        }

        fn barrier(&mut self) {}

        fn delay_us(&mut self, us: u32) {
            std::thread::sleep(std::time::Duration::from_micros(u64::from(us)));
        }

        fn trace(&mut self, event: Event) {
            eprintln!("{event:?}");
        }
    }

    fn connect() -> QTest {
        let stream = UnixStream::connect(std::env::var_os("KERUBA_NVME_QTEST").unwrap()).unwrap();
        stream
            .set_read_timeout(Some(std::time::Duration::from_secs(2)))
            .unwrap();
        let mut qtest = QTest(BufReader::new(stream));
        qtest.request(format_args!("outl 0xcf8 0x80002000"));
        assert_eq!(qtest.request(format_args!("inl 0xcfc")), 0x0010_1b36);
        qtest.request(format_args!("outl 0xcf8 0x80002010"));
        qtest.request(format_args!("outl 0xcfc {BAR:#x}"));
        qtest.request(format_args!("outl 0xcf8 0x80002014"));
        qtest.request(format_args!("outl 0xcfc 0"));
        qtest.request(format_args!("outl 0xcf8 0x80002004"));
        qtest.request(format_args!("outw 0xcfc 0x406"));

        qtest
    }

    fn assert_original(lba: u64, sector: &[u8]) {
        for (offset, &byte) in sector.iter().enumerate() {
            assert_eq!(byte, ((lba * 17 + offset as u64 * 29) ^ (lba >> 8)) as u8);
        }
    }

    #[test]
    #[ignore = "requires the dedicated local QEMU fixture and a KERUBA_NVME_QTEST socket"]
    fn qemu_reads_fixture_through_pci_mmio() {
        let mut qtest = connect();
        let mut driver = Controller::new(&mut qtest);
        let ns = driver.initialize().unwrap();
        assert_eq!(
            ns,
            Namespace {
                id: 1,
                blocks: 4096
            }
        );
        let mut sector = [0; SECTOR_SIZE];
        for lba in (0..22).chain([4095, 1700]) {
            driver.read_sector(lba, &mut sector).unwrap();
            assert_original(lba, &sector);
        }
        let mut page = [0; PAGE_SIZE];
        for (lba, count) in [(0, 2), (125, 3), (4088, 8)] {
            let bytes = count * SECTOR_SIZE;
            driver.read_sectors(lba, &mut page[..bytes]).unwrap();
            for (index, block) in page[..bytes].chunks_exact(SECTOR_SIZE).enumerate() {
                assert_original(lba + index as u64, block);
            }
        }
        assert_eq!(
            driver.read_sector(4096, &mut sector),
            Err(Error::LbaOutOfRange)
        );
        driver.shutdown().unwrap();
    }

    #[test]
    #[ignore = "requires --write-test and its disposable QEMU disk"]
    fn qemu_writes_disposable_fixture_and_flushes() {
        assert_eq!(std::env::var("KERUBA_NVME_QTEST_WRITE").as_deref(), Ok("1"));
        let mut qtest = connect();
        let mut driver = Controller::new(&mut qtest);
        let namespace = driver.initialize().unwrap();
        assert_eq!(
            namespace,
            Namespace {
                id: 1,
                blocks: 4096
            }
        );

        let page: [u8; PAGE_SIZE] = core::array::from_fn(|i| (i as u8).wrapping_mul(13) ^ 0xa5);
        let short: [u8; 3 * SECTOR_SIZE] =
            core::array::from_fn(|i| (i as u8).wrapping_mul(7) ^ 0x6c);
        driver.write_sectors(37, &page).unwrap();
        driver.write_sectors(59, &short).unwrap();
        driver.flush().unwrap();
        driver.shutdown().unwrap();

        assert_eq!(driver.initialize(), Ok(namespace));
        let mut observed = [0; PAGE_SIZE];
        driver.read_sectors(37, &mut observed).unwrap();
        assert_eq!(observed, page);
        driver
            .read_sectors(59, &mut observed[..short.len()])
            .unwrap();
        assert_eq!(&observed[..short.len()], &short);
        let mut neighbor = [0; SECTOR_SIZE];
        for lba in [36, 45, 58, 62] {
            driver.read_sector(lba, &mut neighbor).unwrap();
            assert_original(lba, &neighbor);
        }
        driver.shutdown().unwrap();
    }
}
