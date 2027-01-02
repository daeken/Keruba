//! First GV11B graphics channel. The boot owner holds this storage pinned
//! until power-down. Keep CPU access separate from FECS DMA. The caller
//! synchronizes before changing targets or reading the saved image.
//! R32.6.1 gk20a/gr_gk20a.c:gr_gk20a_init_golden_ctx_image and
//! include/nvgpu/hw/gv11b/hw_ctxsw_prog_gv11b.h.
use super::{arena, gr_buffers, gr_channel, gr_topology, gr_vm, render_vm, vm};
use core::mem::offset_of;

pub(super) const CAPACITY: usize = 0x40000;
const MAGIC: u32 = 0x600d_c0de;
const PAGE: usize = vm::PAGE_SIZE;
const WORDS: usize = PAGE / 4;
const TAIL: u8 = 0x6d;
pub const CHANNEL: u16 = 1;

#[repr(C, align(4096))]
pub struct Storage {
    pub memory: gr_vm::FirstGr<CAPACITY>,
    ramin: [u32; WORDS],
    pub userd: [u32; WORDS],
    runlist: [u32; WORDS],
}

pub struct Prepared {
    pub layout: gr_vm::Layout,
    pub ramin: u32,
    pub runlist: u32,
    pub buffers: gr_buffers::Program,
    channel: gr_channel::Prepared,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Dma,
    Mapping(gr_vm::Error),
    MethodBuffer,
    Timeslice,
    ComputePreemption,
    Channel(gr_channel::Error),
    Globals(gr_buffers::Error),
    Header(u32, u32),
    Tail,
    Empty,
}

type Result<T> = core::result::Result<T, Error>;

impl Storage {
    pub const ZERO: Self = Self {
        memory: gr_vm::FirstGr::ZERO,
        ramin: [0; WORDS],
        userd: [0; WORDS],
        runlist: [0; WORDS],
    };

    pub fn prepare(
        &mut self,
        dma: u64,
        image_bytes: usize,
        topology: &gr_topology::Topology,
        pce: u32,
    ) -> Result<Prepared> {
        self.prepare_inner(dma, image_bytes, topology, pce, 0, None)
    }

    /// Initialize a new channel backed by this pinned, low-DMA arena, with
    /// its private GPU mappings in the upper half of the 40-bit render VM.
    pub fn prepare_render(
        &mut self,
        dma: u64,
        image_bytes: usize,
        topology: &gr_topology::Topology,
        pce: u32,
        stream: usize,
        vm: &mut render_vm::RenderVm<'_>,
    ) -> Result<Prepared> {
        self.prepare_inner(dma, image_bytes, topology, pce, stream, Some(vm))
    }

    fn prepare_inner(
        &mut self,
        dma: u64,
        image_bytes: usize,
        topology: &gr_topology::Topology,
        pce: u32,
        stream: usize,
        render: Option<&mut render_vm::RenderVm<'_>>,
    ) -> Result<Prepared> {
        if dma < 0x8000_0000 || dma & 4095 != 0 || dma > (1u64 << 32) - size_of::<Self>() as u64 {
            return Err(Error::Dma);
        }
        if stream >= arena::GR_STREAMS || pce != 1 || gr_channel::method_buffer_bytes(pce) > PAGE {
            return Err(Error::MethodBuffer);
        }
        let write_map = if render.is_some() {
            gr_buffers::write_render_access_map
        } else {
            gr_buffers::write_priv_access_map
        };
        let layout = match render {
            Some(vm) => self.memory.prepare_render(dma, image_bytes, vm),
            None => self.memory.prepare(dma, image_bytes),
        }
        .map_err(Error::Mapping)?;
        let buffers =
            gr_buffers::Program::new(layout.context.globals, topology.pes_masks(), layout.va_end)
                .map_err(Error::Globals)?;
        write_map(&mut self.memory.priv_access_map).map_err(Error::Globals)?;
        self.memory.golden[image_bytes..].fill(TAIL);
        self.memory.main[image_bytes..].fill(TAIL);
        let ramin = (dma + offset_of!(Self, ramin) as u64) as u32;
        let runlist = (dma + offset_of!(Self, runlist) as u64) as u32;
        self.ramin.fill(0);
        self.userd.fill(0);
        self.runlist.fill(0);
        if !vm::program_gr_ramin(&mut self.ramin, layout.root_dma, layout.va_end - 1) {
            return Err(Error::Dma);
        }
        let config = gr_channel::Channel {
            chid: CHANNEL,
            tsgid: CHANNEL,
            ramin_dma: ramin.into(),
            userd_dma: dma + offset_of!(Self, userd) as u64,
            gpfifo_va: layout.gpfifo_va,
            method_bar2_va: u64::from(arena::GR_METHOD_VA) + (stream * PAGE) as u64,
            pce_mask: pce,
            acquire_timeout_ms: gr_channel::XAVIER_WATCHDOG_MS,
        };
        let channel = config
            .configure(
                layout.context,
                layout.va_end,
                &mut self.ramin,
                self.userd.first_chunk_mut().unwrap(),
                self.memory.veid_header.first_chunk_mut().unwrap(),
            )
            .map_err(Error::Channel)?;
        self.runlist[..channel.runlist().len()].copy_from_slice(channel.runlist());
        Ok(Prepared {
            layout,
            ramin,
            runlist,
            buffers,
            channel,
        })
    }

    /// Update the TSG scheduling record on a withdrawn runlist.
    pub(super) fn set_timeslice(&mut self, us: u32) -> Result<()> {
        self.runlist[0] = gr_channel::timeslice(us).ok_or(Error::Timeslice)?.to_le();
        Ok(())
    }

    /// The caller has withdrawn this GR queue and synchronized the main
    /// FECS save image. R32 changes its main-header control word, distinct
    /// from RAMIN's acquire timeout at the same numerical byte offset.
    /// https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/gv11b/gr_gv11b.c#L1725-L1738
    /// https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/include/nvgpu/hw/gv11b/hw_ctxsw_prog_gv11b.h#L447-L462
    pub(super) fn set_compute(&mut self, control: u32) -> Result<()> {
        if control > 2 {
            return Err(Error::ComputePreemption);
        }
        self.memory.main[0x84..0x88].copy_from_slice(&control.to_le_bytes());
        Ok(())
    }

    /// Select CHID/TSG 0 on the CE2 runlist for a pristine render lane.
    /// Both engines use the same 128-slot RAMFC, 40-bit PDB, USERD and
    /// hidden method-page layout. CE2 has no FECS save target. Preserve the
    /// high eight GPFIFO address bits (the console arena uses a 32-bit VA).
    /// The caller holds the inactive lane until the CE2 queue is withdrawn.
    pub(super) fn select_copy(&mut self, dma: u64) -> Result<super::fifo::Queue> {
        if dma < 0x8000_0000 || dma & 4095 != 0 || dma > (1u64 << 32) - size_of::<Self>() as u64 {
            return Err(Error::Dma);
        }
        let ramin = (dma + offset_of!(Self, ramin) as u64) as u32;
        let runlist = (dma + offset_of!(Self, runlist) as u64) as u32;
        if self.runlist[6] != (ramin | u32::from(CHANNEL)).to_le()
            || self.runlist[2] != u32::from(CHANNEL).to_le()
            || self.ramin[0xe8 / 4] != u32::from(CHANNEL).to_le()
            || self.userd.iter().any(|&x| x != 0)
        {
            return Err(Error::Dma);
        }
        self.ramin[0xac / 4] = super::channel::CE_CTX_VALID.to_le();
        self.ramin[0xe8 / 4] = 0;
        self.ramin[0x210 / 4..=0x218 / 4].fill(0);
        self.runlist[2] = 0;
        self.runlist[6] = ramin.to_le();
        Ok(super::fifo::Queue {
            pbdma: 2,
            ramin,
            runlist,
        })
    }

    pub fn seed(&mut self, p: &Prepared) -> Result<()> {
        p.channel
            .seed_golden(&self.memory.main, &mut self.memory.golden)
            .map_err(Error::Channel)?;
        p.channel.set_target(
            self.memory.veid_header.first_chunk_mut().unwrap(),
            gr_channel::Target::Golden,
        );
        Ok(())
    }

    pub fn inventory(&self, p: &Prepared) -> [u32; 4] {
        let contents = &self.memory.golden[..p.layout.context.image_bytes];
        let word = |i| u32::from_le_bytes(contents[i..i + 4].try_into().unwrap());
        let written = contents[0x100..]
            .chunks_exact(4)
            .filter(|bytes| bytes.iter().any(|&v| v != 0))
            .count();
        [word(0xfc), word(8), contents.len() as u32, written as u32]
    }

    pub fn install(&mut self, p: &Prepared) -> Result<()> {
        let [magic, gpcs, n, nonzero] = self.inventory(p);
        if magic != MAGIC || gpcs != 1 {
            return Err(Error::Header(magic, gpcs));
        }
        if nonzero == 0 {
            return Err(Error::Empty);
        }
        let buf = &mut self.memory;
        if buf.golden[n as usize..]
            .iter()
            .chain(&buf.main[n as usize..])
            .any(|v| *v != TAIL)
            || !buf.surface_guards_intact()
        {
            return Err(Error::Tail);
        }
        p.channel
            .load_golden(&buf.golden, &mut buf.main)
            .map_err(Error::Channel)?;
        p.buffers
            .write_access_map_header(&mut buf.main)
            .map_err(Error::Globals)?;
        p.buffers
            .write_patch(&mut buf.patch, &mut buf.main)
            .map_err(Error::Globals)?;
        p.channel.set_target(
            buf.veid_header.first_chunk_mut().unwrap(),
            gr_channel::Target::Main,
        );
        Ok(())
    }
}

impl Prepared {
    pub fn instance(&self) -> u32 {
        self.channel.instance_word()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn storage() -> Box<Storage> {
        let mut bytes = Box::<Storage>::new_uninit();
        // SAFETY: Storage consists solely of fixed arrays of integers.
        unsafe {
            bytes.as_mut_ptr().write_bytes(0, 1);
            bytes.assume_init()
        }
    }
    #[test]
    fn compute_preemption_writes_only_the_main_image_option() {
        let mut s = storage();
        s.memory.main.fill(0x5e);
        s.memory.golden.fill(0xab);
        s.ramin[0x84 / 4] = 0x20400000;
        for mode in [1u32, 2, 0] {
            s.set_compute(mode).unwrap();
            assert_eq!(s.set_compute(3), Err(Error::ComputePreemption));
            assert_eq!(s.set_compute(4), Err(Error::ComputePreemption));
            assert_eq!(&s.memory.main[0x84..0x88], &mode.to_le_bytes());
            assert!(
                s.memory.main[..0x84]
                    .iter()
                    .chain(&s.memory.main[0x88..])
                    .all(|&b| b == 0x5e)
            );
            assert!(s.memory.golden.iter().all(|&b| b == 0xab));
            assert_eq!(s.ramin[0x84 / 4], 0x20400000);
        }
    }

    #[test]
    fn render_channel_preserves_high_words_and_reinstalls_without_touching_storage() {
        const DMA: u64 = 0x9000_0000;
        const BYTES: usize = 0x37d00;
        let top = gr_topology::Topology::from_registers(0x40004, [5, 10], 2).unwrap();
        let mut storage = storage();
        let mut pages: Vec<_> = (0..8).map(|_| render_vm::TablePage::ZERO).collect();
        let dma: [u64; 8] = core::array::from_fn(|i| 0x24_abc0_0000 + 0x1000 * i as u64);
        let mut slots = [render_vm::Slot::EMPTY; 8];
        let mut vm = render_vm::RenderVm::new(&mut pages, &dma, &mut slots).unwrap();
        let p = storage
            .prepare_render(DMA, BYTES, &top, 1, arena::GR_STREAMS - 1, &mut vm)
            .unwrap();
        let bit = 0x419ea8 / 4;
        assert_ne!(
            storage.memory.priv_access_map[bit / 8] & (1 << (bit % 8)),
            0
        );
        let layout = p.layout;
        let word = |offset: usize| u32::from_le(storage.ramin[offset / 4]);
        for offset in [0x200, 0x2a0] {
            assert_eq!((word(offset + 4), word(offset)), (0x24, 0xabc0_0c06));
        }
        assert_eq!((word(0x20c), word(0x208)), (0xff, u32::MAX));
        assert_eq!(
            word(0x220),
            arena::GR_METHOD_VA + (arena::GR_STREAMS - 1) as u32 * PAGE as u32
        );
        assert_eq!(word(0x214), 0x80);
        assert_eq!(word(0x4c) & 0xff, 0x80);
        assert_eq!(word(0x48), layout.gpfifo_va as u32);
        storage.seed(&p).unwrap();
        storage.memory.golden[0xfc..0x100].copy_from_slice(&MAGIC.to_le_bytes());
        storage.memory.golden[8] = 1;
        storage.memory.golden[0x200] = 0xab;
        storage.install(&p).unwrap();
        let header = storage.memory.veid_header;
        storage.memory.fence[0] = 17;
        let new_roots = dma.map(|pa| pa + 0x100000);
        let mut new_vm = render_vm::RenderVm::new(&mut pages, &new_roots, &mut slots).unwrap();
        let new_layout = gr_vm::FirstGr::<CAPACITY>::map_render(DMA, BYTES, &mut new_vm).unwrap();
        assert_eq!(new_layout.root_dma, new_roots[0]);
        assert_eq!(new_layout.context.main_va, layout.context.main_va);
        assert_eq!(storage.memory.veid_header, header);
        assert_eq!(storage.memory.main[0x200], 0xab);
        assert_eq!(storage.memory.fence[0], 17);
        assert!(storage.memory.surface_guards_intact());
    }

    #[test]
    fn copy_selection_keeps_40_bit_vm_and_hidden_method_page_and_removes_gr() {
        const DMA: u64 = 0x9000_0000;
        let top = gr_topology::Topology::from_registers(0x40004, [5, 10], 2).unwrap();
        let mut s = storage();
        let mut pages: Vec<_> = (0..8).map(|_| render_vm::TablePage::ZERO).collect();
        let dma: [u64; 8] = core::array::from_fn(|i| 0x24_abc0_0000 + 0x1000 * i as u64);
        let mut slots = [render_vm::Slot::EMPTY; 8];
        let mut vm = render_vm::RenderVm::new(&mut pages, &dma, &mut slots).unwrap();
        let p = s.prepare_render(DMA, 0x37d00, &top, 1, 4, &mut vm).unwrap();
        let before = s.ramin;
        assert_eq!(s.select_copy(DMA + 4096), Err(Error::Dma));
        s.userd[super::super::channel::USERD_GP_GET] = 1;
        assert_eq!(s.select_copy(DMA), Err(Error::Dma));
        assert_eq!(s.ramin, before);
        s.userd.fill(0);
        let records = s.runlist;
        assert_eq!(s.set_timeslice(0), Err(Error::Timeslice));
        assert_eq!(s.runlist, records);
        s.set_timeslice(12345).unwrap();
        assert_eq!(&s.runlist[1..], &records[1..]);
        let ce = s.select_copy(DMA).unwrap();
        assert_eq!(s.runlist[0], 0xc006_0001u32.to_le());
        assert_eq!((ce.pbdma, ce.ramin, ce.runlist), (2, p.ramin, p.runlist));
        assert_eq!((s.runlist[2], s.runlist[6]), (0, p.ramin.to_le()));
        assert_eq!(s.ramin[0xac / 4], (1_u32 << 17).to_le());
        assert_eq!(s.ramin[0xe8 / 4], 0);
        assert_eq!(&s.ramin[0x210 / 4..=0x218 / 4], &[0; 3]);
        for (idx, old) in before.into_iter().enumerate() {
            if !matches!(4 * idx, 0xac | 0xe8 | 0x210..=0x218) {
                assert_eq!(s.ramin[idx], old);
            }
        }
        assert_eq!(s.select_copy(DMA), Err(Error::Dma));
    }

    #[test]
    fn channel_and_two_distinct_save_targets_require_a_complete_image() {
        let mut s = storage();
        let top = gr_topology::Topology::from_registers(0x40004, [5, 10], 2).unwrap();
        for addr in [1, 0x90000100, 0xfffff000, u64::MAX] {
            assert!(matches!(s.prepare(addr, 0x37d00, &top, 1), Err(Error::Dma)))
        }
        assert!(matches!(
            s.prepare(0x90000000, 0x37d00, &top, 3),
            Err(Error::MethodBuffer)
        ));
        let p = s.prepare(0x90000000, 0x37d00, &top, 1).unwrap();
        assert_eq!(p.instance(), 0xa0000000 | p.ramin >> 12);
        assert_eq!(s.runlist[2], 1);
        assert_eq!(s.ramin[0x220 / 4], arena::GR_METHOD_VA);
        assert!(s.userd.iter().all(|&v| v == 0));
        let normal = s.memory.veid_header;
        s.seed(&p).unwrap();
        assert_ne!(normal, s.memory.veid_header);
        assert_eq!(s.install(&p), Err(Error::Header(0, 0)));
        s.memory.golden[0xfc..0x100].copy_from_slice(&MAGIC.to_le_bytes());
        s.memory.golden[8] = 1;
        assert_eq!(s.install(&p), Err(Error::Empty));
        s.memory.golden[0x200] = 0xab;
        s.memory.golden[0x37d00] = 0;
        assert_eq!(s.install(&p), Err(Error::Tail));
        s.memory.golden[0x37d00] = TAIL;
        s.install(&p).unwrap();
        assert_eq!(s.memory.main[0x200], 0xab);
        assert_eq!(s.memory.veid_header, normal);
        assert!(s.memory.patch.iter().any(|&v| v != 0));
        assert!(s.memory.priv_access_map.iter().any(|&v| v != 0));
        let bit = 0x419ea8 / 4;
        assert_eq!(s.memory.priv_access_map[bit / 8] & (1 << (bit % 8)), 0);
    }
}
