//! R32.6.1 GV11B PMU bring-up for the factory production package.
//! The GPU is freshly reset. Keep host interrupts masked in MC and poll
//! boundedly. The firmware's own interrupt routing remains as in the BSP.
//!
//! OE4T/linux-nvgpu 2c441a83d44857b71a599acfe76395942ea936bf:
//! gv11b/acr_gv11b.c:gv11b_setup_apertures, gm20b/pmu_gm20b.c,
//! gk20a/flcn_gk20a.c:gk20a_falcon_bl_bootstrap,
//! common/pmu/{pmu,pmu_fw,pmu_ipc}.c and include/nvgpu/pmuif/gpmuif_pmu.h.
//! Only the signed stock loader runs. Hardware rejection terminates setup.
use super::{BASE, Io, acr};

const PMU: usize = BASE + 0x10a000;
const IRQ_CLEAR: usize = PMU + 0x004;
const IRQ: usize = PMU + 0x008;
const IRQ_ENABLE: usize = PMU + 0x010;
const IRQ_DISABLE: usize = PMU + 0x014;
const IRQ_DEST: usize = PMU + 0x01c;
const MAIL0: usize = PMU + 0x040;
const MAIL1: usize = PMU + 0x044;
const ITF: usize = PMU + 0x048;
const CPU: usize = PMU + 0x100;
const VECTOR: usize = PMU + 0x104;
const DMA: usize = PMU + 0x10c;
const START: usize = PMU + 0x130;
const IMEM_CTRL: usize = PMU + 0x180;
const IMEM_DATA: usize = PMU + 0x184;
const IMEM_TAG: usize = PMU + 0x188;
const DMEM_CTRL: usize = PMU + 0x1c0;
const DMEM_DATA: usize = PMU + 0x1c4;
const INST: usize = PMU + 0x480;
const MSG_HEAD: usize = PMU + 0x4c8;
const MSG_TAIL: usize = PMU + 0x4cc;
const HEAD: usize = PMU + 0x800;
const TAIL: usize = PMU + 0x820;
const FBIF: usize = PMU + 0xe00;
const WRITE_INC: u32 = 1 << 24;
const READ_INC: u32 = 1 << 25;
const HALT: u32 = 1 << 4;
const MAIL_PENDING: u32 = 0xdeada5a5;
const INIT: u8 = 7;
const UNIT_ACR: u8 = 10;
// Both memories report 96 blocks on the supported production silicon.
const RAM: u32 = 96 * 256;
const POLLS: u32 = 100_000;
const MESSAGE_WORDS: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Configuration,
    Start,
    LoaderTimeout,
    Loader(u32),
    Interrupt,
    MessageTimeout,
    Halted,
    Header(u32),
    Bounds,
    Queues,
    CommandBusy,
    Reply(u32, u32),
}

type Result<T> = core::result::Result<T, Error>;
type Report<'a> = dyn FnMut(&'static str, [u32; 4]) + 'a;

fn apertures(hw: &mut impl Io) {
    // Firmware physical, virtual, video physical, system coherent/noncoherent.
    // GV11B's local address space uses the coherent system aperture.
    for (i, value) in [5, 0, 5, 5, 6].into_iter().enumerate() {
        hw.write(FBIF + i * 4, value);
    }
    hw.barrier();
}

fn store(hw: &mut impl Io, address: u32, words: &[u32]) -> Result<()> {
    if address & 3 != 0 || address >= RAM || words.len() > (RAM - address) as usize / 4 {
        return Err(Error::Bounds);
    }
    hw.write(DMEM_CTRL, address | WRITE_INC);
    for word in words {
        hw.write(DMEM_DATA, *word)
    }
    hw.barrier();
    Ok(())
}

fn state(hw: &mut impl Io) -> [u32; 4] {
    [CPU, MAIL0, MAIL1, IRQ].map(|reg| hw.read(reg))
}

fn loader(hw: &mut impl Io, ready: &acr::Ready<'_>, log: &mut Report<'_>) -> Result<()> {
    if ready.inst & 0xfff != 0
        || ready.inst < 0x8000_0000
        || ready.bl.len() != 512
        || ready.layout.argv != RAM - super::firmware::CMDLINE_BYTES
        || hw.read(PMU + 0x108) & 0x3ffff != (96 << 9) | 96
    {
        return Err(Error::Configuration);
    }
    let initial = state(hw);
    log("ACR before CPU/mailboxes/IRQ", initial);
    // Xavier reports HALT in CPUCTL on a fresh reset, with IRQ clear.
    // It is not the completion of a request we have yet to submit.
    if !matches!(initial[0], 0 | HALT) || initial[3] & HALT != 0 || hw.read(DMA) & 6 != 0 {
        return Err(Error::Start);
    }
    hw.write(IRQ_DISABLE, !0);
    apertures(hw);
    hw.write(MAIL1, 0);
    let itf = hw.read(ITF);
    hw.write(ITF, itf | 1);
    // System-coherent instance pointer and valid bit. The instance maps
    // the transfer image and a separate firmware trace buffer.
    hw.barrier();
    hw.write(INST, 0x6000_0000 | ready.inst >> 12);
    hw.barrier();
    store(hw, 0, &ready.args)?;
    // Place the two manufacturer-supplied boot blocks at the end of IMEM.
    // Their virtual tags and entry point are from the checked BL descriptor.
    hw.write(IMEM_CTRL, WRITE_INC | (RAM - 512));
    for (i, block) in ready.bl.chunks_exact(256).enumerate() {
        hw.write(IMEM_TAG, 0x100 + i as u32);
        for w in block.chunks_exact(4) {
            hw.write(IMEM_DATA, u32::from_le_bytes(w.try_into().unwrap()));
        }
    }
    hw.write(MAIL0, MAIL_PENDING);
    hw.write(DMA, 0);
    hw.write(VECTOR, 0x10000);
    hw.barrier();
    if hw.read(MAIL0) != MAIL_PENDING {
        return Err(Error::Start);
    }
    hw.write(CPU, 2);
    hw.barrier();
    for _ in 0..POLLS {
        if hw.read(CPU) & HALT != 0 && hw.read(MAIL0) != MAIL_PENDING {
            let done = state(hw);
            log("ACR halted CPU/mailboxes/IRQ", done);
            return if done[0] != u32::MAX && done[1] == 0 {
                Ok(())
            } else {
                Err(Error::Loader(done[1]))
            };
        }
        hw.delay_us(10);
    }
    log("ACR timeout CPU/mailboxes/IRQ", state(hw));
    Err(Error::LoaderTimeout)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Packet {
    at: u32,
    next: u32,
    data: [u8; MESSAGE_WORDS * 4],
}

fn receive(hw: &mut impl Io, log: &mut Report<'_>) -> Result<Packet> {
    for _ in 0..POLLS {
        let at = hw.read(MSG_TAIL);
        let head = hw.read(MSG_HEAD);
        if head != at && at != 0 {
            hw.barrier();
            if (at | head) & 3 != 0 || head > RAM || head <= at {
                return Err(Error::Bounds);
            }
            hw.write(DMEM_CTRL, READ_INC | at);
            hw.barrier();
            let mut data = [0; MESSAGE_WORDS * 4];
            let header = hw.read(DMEM_DATA);
            data[..4].copy_from_slice(&header.to_le_bytes());
            let len = usize::from(data[1]);
            if !(4..=data.len()).contains(&len) {
                return Err(Error::Header(header));
            }
            let next = at + len.next_multiple_of(4) as u32;
            if next > head {
                return Err(Error::Bounds);
            }
            for dst in data[4..len.next_multiple_of(4)].chunks_exact_mut(4) {
                dst.copy_from_slice(&hw.read(DMEM_DATA).to_le_bytes());
            }
            log(
                "PMU message tail/head/header/type",
                [at, head, header, data[4].into()],
            );
            return Ok(Packet { at, next, data });
        }
        if hw.read(CPU) & HALT != 0 {
            return Err(Error::Halted);
        }
        hw.delay_us(10);
    }
    log(
        "PMU timeout pointers",
        [
            hw.read(MSG_TAIL),
            hw.read(MSG_HEAD),
            hw.read(HEAD),
            hw.read(TAIL),
        ],
    );
    Err(Error::MessageTimeout)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Queues {
    hp_index: usize,
    hp: u32,
    hp_end: u32,
    msg: u32,
    msg_end: u32,
}

impl Queues {
    fn from_init(packet: &Packet) -> Result<Self> {
        let b = &packet.data;
        // The pinned production firmware uses V4 slots 0/1/4, with
        // two empty slots between LPQ and MSG. Require room for INIT
        // and two replies before the firmware-managed area.
        if b[0] != INIT || b[4] != 0 || b[1] != 48 {
            return Err(Error::Queues);
        }
        let half = |pos| u32::from(u16::from_le_bytes([b[pos], b[pos + 1]]));
        let hp_index = usize::from(b[5]);
        let hp = half(20);
        let hp_end = hp + half(10);
        let msg = hp_end + half(12);
        let msg_end = msg + half(18);
        if hp_index != 0
            || half(14) != 0
            || half(16) != 0
            || half(22) != msg_end
            || hp == 0
            || (hp | hp_end | msg | msg_end) & 3 != 0
            || hp_end - hp < 64
            || msg != packet.at
            || msg_end > RAM
            || packet.next > msg_end
            || msg_end - msg < 72
        {
            return Err(Error::Queues);
        }
        Ok(Self {
            hp_index,
            hp,
            hp_end,
            msg,
            msg_end,
        })
    }

    fn consume(&self, hw: &mut impl Io, p: &Packet) -> Result<()> {
        if p.at < self.msg || p.next > self.msg_end || hw.read(MSG_TAIL) != p.at {
            return Err(Error::Bounds);
        }
        hw.write(MSG_TAIL, p.next);
        hw.barrier();
        // The host polls the queue, without enabling a global interrupt.
        hw.write(IRQ_CLEAR, 1 << 6);
        hw.barrier();
        Ok(())
    }

    fn request(&self, hw: &mut impl Io, log: &mut Report<'_>, command: Request) -> Result<()> {
        let (words, sequence, expected) = command.message();
        let bytes = words.len() as u32 * 4;
        let head = HEAD + self.hp_index * 4;
        let put = hw.read(head);
        let get = hw.read(TAIL + self.hp_index * 4);
        log(
            "PMU command queue offset/end/head/tail",
            [self.hp, self.hp_end, put, get],
        );
        if put != get || put & 3 != 0 || put < self.hp || put >= self.hp_end - bytes {
            return Err(Error::CommandBusy);
        }
        store(hw, put, words)?;
        hw.write(head, put + bytes);
        hw.barrier();
        let reply = receive(hw, log)?;
        let b = &reply.data;
        let value = u32::from_le_bytes(b[8..12].try_into().unwrap());
        if b[0] != UNIT_ACR
            || b[1] != 12
            || b[2] != 1
            || b[3] != sequence
            // GV11B echoes BOOTSTRAP_MULTIPLE_FALCONS (3), not the
            // single-falcon command (1). This field is independent of seq.
            || u32::from(b[4]) != words[1]
            || value != expected
        {
            return Err(Error::Reply(b[4].into(), value));
        }
        self.consume(hw, &reply)?;
        let label = match command {
            Request::Region => "PMU region acknowledged",
            Request::Graphics => "PMU FECS and GPCCS acknowledged",
        };
        log(label, [value, put, reply.at, reply.next]);
        Ok(())
    }

    pub fn start_graphics(self, hw: &mut impl Io, log: &mut Report<'_>) -> Result<()> {
        self.request(hw, log, Request::Graphics)
    }
}

// include/nvgpu/pmuif/gpmuif_acr.h, gp10b/pmu_gp10b.c.
// Both requests need a status reply and interrupt. Use a distinct sequence
// for each and require an exact match, including the returned controller mask.
#[derive(Clone, Copy)]
enum Request {
    Region,
    Graphics,
}

impl Request {
    fn message(self) -> (&'static [u32], u8, u32) {
        match self {
            Self::Region => (&[0x0003100a, 0, 1, 0], 0, 0),
            Self::Graphics => (&[0x01031c0a, 3, 0, 0xc, 0, 0, 0], 1, 0xc),
        }
    }
}

pub fn initialize(
    hw: &mut impl Io,
    ready: &acr::Ready<'_>,
    mut log: impl FnMut(&'static str, [u32; 4]),
) -> Result<Queues> {
    let result = (|| {
        loader(hw, ready, &mut log)?;
        hw.write(IRQ_CLEAR, HALT);
        hw.barrier();
        if hw.read(IRQ) & HALT != 0 {
            return Err(Error::Interrupt);
        }
        apertures(hw);
        let mut args = [0; super::firmware::CMDLINE_BYTES as usize / 4];
        args[..5].copy_from_slice(&[
            204_000_000,
            acr::TRACE_VA,
            0,
            0x0100_0000 | acr::TRACE_BYTES as u32,
            1,
        ]);
        store(hw, ready.layout.argv, &args)?;
        hw.write(IRQ_ENABLE, 0xf3);
        hw.write(IRQ_DEST, 0x10452);
        hw.barrier();
        hw.write(START, 2);
        hw.barrier();
        let init = receive(hw, &mut log)?;
        let field = |at: usize| u16::from_le_bytes([init.data[at], init.data[at + 1]]) as u32;
        log(
            "PMU INIT first queue index/base/head/tail",
            [init.data[5].into(), field(20), hw.read(HEAD), hw.read(TAIL)],
        );
        log(
            "PMU INIT HPQ/LPQ sizes and message offset",
            [field(10), field(12), init.at, init.next],
        );
        log(
            "PMU INIT trailing sizes and managed base",
            [field(14), field(16), field(18), field(22)],
        );
        let queues = Queues::from_init(&init)?;
        log(
            "PMU INIT command and message ranges",
            [queues.hp, queues.hp_end, queues.msg, queues.msg_end],
        );
        queues.consume(hw, &init)?;
        queues.request(hw, &mut log, Request::Region)?;
        Ok(queues)
    })();
    if result.is_err() {
        log("PMU stopped CPU/mailboxes/IRQ", state(hw))
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gv11b::firmware::Layout;
    use std::collections::BTreeMap;

    #[derive(Default)]
    struct Model {
        regs: BTreeMap<usize, u32>,
        dmem: BTreeMap<u32, u32>,
        at: u32,
        writes: Vec<(usize, u32)>,
        outcome: Option<u32>,
        reply: u32,
        graphics_reply: Option<(u32, u32, u32)>,
        waited: u32,
    }

    impl Io for Model {
        fn read(&mut self, pa: usize) -> u32 {
            if pa == PMU + 0x108 {
                return 0x400cc060;
            }
            if pa == DMEM_DATA {
                let v = self.dmem.get(&self.at).copied().unwrap_or(0);
                self.at += 4;
                return v;
            }
            *self.regs.get(&pa).unwrap_or(&0)
        }

        fn write(&mut self, pa: usize, value: u32) {
            self.writes.push((pa, value));
            self.regs.insert(pa, value);
            match pa {
                DMEM_CTRL => self.at = value & 65535,
                DMEM_DATA => {
                    self.dmem.insert(self.at, value);
                    self.at += 4;
                }
                CPU => {
                    if let Some(status) = self.outcome {
                        self.regs
                            .extend([(CPU, HALT), (MAIL0, status), (IRQ, HALT)]);
                    }
                }
                IRQ_CLEAR => {
                    *self.regs.entry(IRQ).or_default() &= !value;
                }
                START => {
                    self.regs.extend([
                        (CPU, 2),
                        (MSG_TAIL, 0x2800),
                        (MSG_HEAD, 0x2830),
                        (HEAD, 0x2000),
                        (TAIL, 0x2000),
                    ]);
                    self.dmem.extend([
                        (0x2800, 0x43007),
                        (0x2804, 0x02010000),
                        (0x2808, 0x04000000),
                        (0x280c, 0x400),
                        (0x2810, 0x04000000),
                        (0x2814, 0x2c002000),
                    ]);
                }
                HEAD if value == 0x202c => {
                    assert_eq!(self.regs[&MSG_TAIL], 0x283c);
                    assert_eq!(
                        (0..7)
                            .map(|i| self.dmem[&(0x2010 + 4 * i)])
                            .collect::<Vec<_>>(),
                        [0x01031c0a, 3, 0, 0xc, 0, 0, 0]
                    );
                    self.regs.extend([(MSG_HEAD, 0x2848), (TAIL, value)]);
                    let (hdr, kind, val) = self.graphics_reply.unwrap_or((0x01010c0a, 3, 12));
                    self.dmem
                        .extend([(0x283c, hdr), (0x2840, kind), (0x2844, val)]);
                }
                HEAD => {
                    self.regs.insert(TAIL, value);
                    assert_eq!(value, 0x2010);
                    assert_eq!(self.regs[&MSG_TAIL], 0x2830);
                    assert_eq!(self.dmem[&0x2000], 0x3100a);
                    self.regs.insert(MSG_HEAD, 0x283c);
                    self.dmem.extend([(0x2830, 0x10c0a), (0x2838, self.reply)]);
                }
                _ => (),
            }
        }
        fn barrier(&mut self) {}
        fn delay_us(&mut self, _: u32) {
            self.waited += 1;
        }
    }

    fn ready() -> acr::Ready<'static> {
        acr::Ready {
            inst: 0x82a3d000,
            graphics_inst: 0x82a70000,
            layout: Layout {
                argv: 0x5fc4,
                bytes: 0x23a00,
                images: [0x1000, 0x5000, 0xc000],
            },
            bl: &[0x12; 512],
            args: [0; 21],
        }
    }

    #[test]
    fn production_boot_order_and_init_v4() {
        let mut model = Model {
            outcome: Some(0),
            ..Model::default()
        };
        // Observed on the production board after engine reset.
        model.regs.insert(CPU, HALT);
        let queues = initialize(&mut model, &ready(), |_, _| {}).unwrap();
        assert_eq!(
            (queues.hp, queues.msg, queues.msg_end),
            (0x2000, 0x2800, 0x2c00)
        );
        assert_eq!(model.regs[&MSG_TAIL], 0x283c);
        assert_eq!(model.regs[&INST], 0x60082a3d);
        assert_eq!(model.regs[&IMEM_CTRL], 0x01005e00);
        let writes = |reg| {
            model
                .writes
                .iter()
                .filter(|(pa, _)| *pa == reg)
                .map(|(_, v)| *v)
                .collect::<Vec<_>>()
        };
        assert_eq!(writes(IMEM_TAG), [0x100, 0x101]);
        assert_eq!(writes(IMEM_DATA), vec![0x12121212; 128]);
        assert_eq!(model.dmem[&0x5fc4], 204_000_000);
        assert_eq!(model.dmem[&0x5fd4], 1);
    }

    #[test]
    fn graphics_needs_both_controllers_and_a_matching_fresh_reply() {
        for reply in [
            None,
            Some((0x10c0a, 0, 0)),
            Some((0x01010c0a, 0, 12)),
            Some((0x01010c0a, 1, 12)),
            Some((0x01010c0a, 3, 4)),
            Some((0x01000c0a, 3, 12)),
            Some((0x00010c0a, 3, 12)),
        ] {
            let mut hw = Model {
                outcome: Some(0),
                graphics_reply: reply,
                ..Model::default()
            };
            let queues = initialize(&mut hw, &ready(), |_, _| {}).unwrap();
            assert_eq!(
                queues.start_graphics(&mut hw, &mut |_, _| {}).is_ok(),
                reply.is_none()
            );
            assert_eq!(
                hw.regs[&MSG_TAIL],
                if reply.is_none() { 0x2848 } else { 0x283c }
            );
        }
    }

    #[test]
    fn failed_or_stale_loader_never_starts_pmu() {
        for status in [None, Some(MAIL_PENDING), Some(8)] {
            let mut model = Model {
                outcome: status,
                ..Model::default()
            };
            assert_eq!(
                initialize(&mut model, &ready(), |_, _| {}),
                Err(status
                    .filter(|v| *v != MAIL_PENDING)
                    .map_or(Error::LoaderTimeout, Error::Loader))
            );
            assert!(!model.regs.contains_key(&START));
            assert!(!model.regs.contains_key(&HEAD));
            if status.is_none() || status == Some(MAIL_PENDING) {
                assert_eq!(model.waited, POLLS)
            }
        }
    }

    #[test]
    fn xavier_init_uses_the_fifth_message_slot_at_the_hardware_tail() {
        let mut p = Packet {
            at: 0x4d2c,
            next: 0x4d5c,
            data: [0; 64],
        };
        p.data[0..4].copy_from_slice(&0x43007u32.to_le_bytes());
        p.data[10..14].copy_from_slice(&[128, 0, 128, 0]);
        p.data[20..22].copy_from_slice(&0x4c2cu16.to_le_bytes());
        assert_eq!(Queues::from_init(&p), Err(Error::Queues));
        p.data[22..24].copy_from_slice(&0x4dacu16.to_le_bytes());
        p.data[18] = 128;
        let q = Queues::from_init(&p).unwrap();
        assert_eq!((q.msg, q.msg_end), (0x4d2c, 0x4dac));
        for pos in [5, 14, 16, 18, 20, 22] {
            p.data[pos] ^= 4;
            assert_eq!(Queues::from_init(&p), Err(Error::Queues));
            p.data[pos] ^= 4;
        }
        p.at += 4;
        assert_eq!(Queues::from_init(&p), Err(Error::Queues));
    }

    #[test]
    fn declined_region_and_invalid_queues_stop_setup() {
        let mut model = Model {
            outcome: Some(0),
            reply: 1,
            ..Model::default()
        };
        assert_eq!(
            initialize(&mut model, &ready(), |_, _| {}),
            Err(Error::Reply(0, 1))
        );
        assert_eq!(model.regs[&MSG_TAIL], 0x2830);
        let p = Packet {
            at: 0x2800,
            next: 0x2830,
            data: [0; 64],
        };
        assert_eq!(Queues::from_init(&p), Err(Error::Queues));
        for (tail, head) in [(0x1201, 0x1220), (0x300, 0x200), (RAM - 4, RAM + 4)] {
            model.regs.extend([(MSG_TAIL, tail), (MSG_HEAD, head)]);
            assert_eq!(receive(&mut model, &mut |_, _| {}), Err(Error::Bounds));
        }
        assert_eq!(store(&mut model, RAM - 4, &[0; 2]), Err(Error::Bounds));
    }
}
