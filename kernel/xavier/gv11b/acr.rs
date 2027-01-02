//! Host transport for the unmodified production R32.6.1 PMU bootloader and
//! authenticated code region (ACR) firmware. Only the fields specified by
//! NVIDIA's image transport are filled in the private DMA copy.
//!
//! OE4T/linux-nvgpu 2c441a83d44857b71a599acfe76395942ea936bf, drivers/gpu/nvgpu:
//! gm20b/acr_gm20b.c (gm20b_bootstrap_hs_acr, gm20b_acr_hs_bl_exec),
//! gv11b/acr_gv11b.c (gv11b_acr_patch_wpr_info_to_ucode),
//! gp106/acr_gp106.c (gp106_acr_fill_bl_dmem_desc),
//! include/nvgpu/acr/{nvgpu_acr,acr_flcnbl,acr_lsfm}.h.
use super::{
    firmware::{self, words},
    reservation::Bounds,
    vm,
};

pub const ACR_VA: u32 = 0x0010_0000;
const ACR_BYTES: usize = 20480;
pub const TRACE_VA: u32 = ACR_VA + ACR_BYTES as u32;
pub const TRACE_BYTES: usize = 0x4000;
const BL_BYTES: usize = 512;
const DATA: usize = 7936;
const DMEM_ARGUMENTS: usize = DATA + 512 + 16; // flcn_acr_desc_v1.wpr_region_id

#[repr(C, align(4096))]
pub struct Workspace {
    tables: vm::Tables,
    ramin: [u32; 1024],
    acr: [u8; ACR_BYTES],
    trace: [u8; TRACE_BYTES],
    staging: [u8; firmware::STAGING_BYTES],
    graphics_tables: vm::Tables,
    graphics_ramin: [u32; 1024],
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Address,
    Container,
    Staging(firmware::Error),
    Mapping,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Ready<'a> {
    pub inst: u32,
    pub graphics_inst: u32,
    pub layout: firmware::Layout,
    pub bl: &'a [u8],
    pub args: [u32; 21],
}

fn header<const N: usize>(bytes: &[u8], offset: usize, fields: [u32; N]) -> bool {
    fields
        .iter()
        .enumerate()
        .all(|(i, v)| bytes.get(offset + 4 * i..offset + 4 * i + 4) == Some(&v.to_le_bytes()[..]))
}

impl Workspace {
    pub const ZERO: Self = Self {
        tables: vm::Tables::ZERO,
        ramin: [0; 1024],
        acr: [0; ACR_BYTES],
        trace: [0; TRACE_BYTES],
        staging: [0; firmware::STAGING_BYTES],
        graphics_tables: vm::Tables::ZERO,
        graphics_ramin: [0; 1024],
    };

    /// Before the GPU sees this instance, assemble an isolated mapping of
    /// the ACR image and trace. The source blob is addressed by DMA, the signed
    /// bootloader is transferred via the PMU's instruction port.
    pub fn prepare<'a>(
        &mut self,
        pa: u64,
        bounds: Bounds,
        hwcfg: u32,
        package: firmware::Package<'_>,
        acr: &[u8],
        bl: &'a [u8],
    ) -> Result<Ready<'a>, Error> {
        if pa < 0x8000_0000
            || pa & 4095 != 0
            || pa > (1u64 << 32) - size_of::<Self>() as u64
            || (pa < bounds.upper && pa + size_of::<Self>() as u64 > bounds.base)
        {
            return Err(Error::Address);
        }
        // The production package is pinned in xavier_root.py. Also check
        // every ABI input we use. No variable offsets or fallback formats.
        if acr.len() != 20992
            || bl.len() != 1280
            || !header(bl, 0, [4318, 1, 1280, 256, 512, 768])
            || !header(bl, 256, [256, 0, 0, 512, 512, 256])
            || !header(acr, 0, [4318, 1, 20992, 256, 512, ACR_BYTES as u32])
            || !header(acr, 256, [288, 16, 304, 16, 320, 324, 328, 36])
            || !header(acr, 320, [12064, 0])
            || !header(acr, 328, [0, 256, DATA as u32, 4352, 1, 256, 7680])
        {
            return Err(Error::Container);
        }
        let layout = package
            .stage(&mut self.staging, bounds, hwcfg)
            .map_err(Error::Staging)?;
        let inst = pa + core::mem::offset_of!(Self, ramin) as u64;
        let image = pa + core::mem::offset_of!(Self, acr) as u64;
        let blob = pa + core::mem::offset_of!(Self, staging) as u64;
        self.acr.copy_from_slice(&acr[512..]);
        // The BSP supplies a detached production signature. Place that
        // exact opaque field in the transfer image for hardware verification.
        self.acr[12064..12080].copy_from_slice(&acr[304..320]);
        words(&mut self.acr, DMEM_ARGUMENTS + 4, &[0]); // wpr_offset
        words(&mut self.acr, DMEM_ARGUMENTS + 12, &[1]); // regions.no_regions
        words(&mut self.acr, DMEM_ARGUMENTS + 72, &[layout.bytes]);
        words(&mut self.acr, DMEM_ARGUMENTS + 80, &[blob as u32, 0]); // 8-byte alignment
        const {
            assert!(
                core::mem::offset_of!(Self, trace) == core::mem::offset_of!(Self, acr) + ACR_BYTES
            );
        }
        self.trace.fill(0);
        let pages: [_; (ACR_BYTES + TRACE_BYTES) / 4096] = core::array::from_fn(|i| vm::Mapping {
            va: ACR_VA as u64 + i as u64 * 4096,
            pa: image + i as u64 * 4096,
        });
        if !self.tables.program(pa, &pages) || !vm::program_ramin(&mut self.ramin, pa, 0x1f_ffff) {
            return Err(Error::Mapping);
        }
        // A separate, temporary FECS instance. Only expose the two
        // staged graphics images in this VM, never PMU or its trace.
        // The production PMU performs the authenticated bootstrap from
        // the protected region using physical addressing.
        let root = pa + core::mem::offset_of!(Self, graphics_tables) as u64;
        let graphics_inst = pa + core::mem::offset_of!(Self, graphics_ramin) as u64;
        let graphics_pages: [_; 11] = core::array::from_fn(|i| vm::Mapping {
            va: 0x10_0000 + i as u64 * 4096,
            pa: blob + 4096 + i as u64 * 4096,
        });
        if layout.images != [0x1000, 0x5000, 0xc000]
            || !self.graphics_tables.program(root, &graphics_pages)
            || !vm::program_ramin(&mut self.graphics_ramin, root, 0x1f_ffff)
        {
            return Err(Error::Mapping);
        }
        let mut args = [0; 21]; // flcn_bl_dmem_desc_v1, DMA index 1 uses this VM.
        args[8..19].copy_from_slice(&[
            1,
            ACR_VA,
            0,
            0,
            256,
            256,
            7680,
            0,
            ACR_VA + DATA as u32,
            0,
            4352,
        ]);
        Ok(Ready {
            inst: inst as u32,
            graphics_inst: graphics_inst as u32,
            layout,
            bl: &bl[512..512 + BL_BYTES],
            args,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::netlist::Netlist;
    use super::*;
    #[test]
    #[ignore = "requires the private production firmware directory"]
    fn stock_acr_transport() {
        let dir =
            std::path::PathBuf::from(std::env::var_os("KERUBA_GV11B_NETLIST_TEST_DIR").unwrap());
        let file = |name: &str| std::fs::read(dir.join(name)).unwrap();
        let net = file("NETD_img.bin");
        let package = firmware::Package {
            net: Netlist::parse(&net).unwrap().firmware(),
            fecs: &file("fecs.bin"),
            gpccs: &file("gpccs.bin"),
            desc: &file("gpmu_ucode_desc.bin"),
            image: &file("gpmu_ucode_image.bin"),
            signatures: [
                &file("gpccs_sig.bin"),
                &file("fecs_sig.bin"),
                &file("pmu_sig.bin"),
            ],
        };
        let acr = file("acr_ucode.bin");
        let bl = file("pmu_bl.bin");
        let mut work = Box::new(Workspace::ZERO);
        let bounds = Bounds {
            base: 0xf200_0000,
            upper: 0xf21e_0000,
        };
        for bad in [0, 123, 0x9000_0001, 0xf2000000, 0xfffff000, u64::MAX] {
            assert_eq!(
                work.prepare(bad, bounds, 0x8060, package, &acr, &bl),
                Err(Error::Address)
            );
        }
        assert_eq!(
            work.prepare(0x90000000, bounds, 0x8060, package, &acr[1..], &bl),
            Err(Error::Container)
        );
        let ready = work
            .prepare(0x90000000, bounds, 0x8060, package, &acr, &bl)
            .unwrap();
        assert_eq!(ready.inst, 0x90005000);
        assert_eq!(ready.graphics_inst, 0x90038000);
        assert_eq!(work.graphics_ramin[0x200 / 4] & !4095, 0x90033000);
        assert_eq!(work.graphics_ramin[0x208 / 4], 0x1fffff);
        assert_eq!(ready.bl, &bl[512..1024]);
        assert_eq!(ready.args[16], 0x101f00);
        assert_eq!(&work.acr[12064..12080], &acr[304..320]);
        assert!(header(&work.acr, DATA + 600, [0x23a00]));
        assert!(header(&work.acr, DATA + 608, [0x9000f000, 0]));
        assert_eq!(&work.acr[..DATA], &acr[512..512 + DATA]);
    }
}
