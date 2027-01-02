//! R32.6.1 GV11B firmware transport. The CPU owns only a staging area in
//! ordinary RAM. NVIDIA's authenticated loader owns the reserved destination.
//! No firmware is distributed here. Only the pinned production set is admitted.
//!
//! ABI references at OE4T/linux-nvgpu 2c441a83d44857b71a599acfe76395942ea936bf:
//! gp106/acr_gp106.c (lsf_gen_wpr_requirements, gp106_pmu_populate_loader_cfg),
//! gk20a/gr_gk20a.c (gr_gk20a_init_ctxsw_ucode_segments), gv11b/pmu_gv11b.c,
//! include/nvgpu/{acr/acr_lsfm.h,acr/acr_flcnbl.h,pmuif/gpmuif_pmu.h}.
use super::{netlist::Firmware, reservation::Bounds};

pub const PMU: u32 = 0;
const FECS: u32 = 2;
const GPCCS: u32 = 3;
const SIGNED_DESCRIPTOR: usize = 192;
const HEADER: usize = 24;
const BLOCK: usize = 256;
pub const CMDLINE_BYTES: u32 = 60; // pmu_cmdline_args_v6
pub const STAGING_BYTES: usize = 0x23a00;
const IMAGE_ALIGN: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Reservation,
    Capacity,
    Signature(u32),
    Boot(u32),
    Netlist,
    Pmu,
    Size,
}

#[derive(Clone, Copy)]
pub struct Package<'a> {
    pub net: Firmware<'a>,
    pub fecs: &'a [u8],
    pub gpccs: &'a [u8],
    pub desc: &'a [u8],
    pub image: &'a [u8],
    // Opaque vendor descriptors in bootstrap list order.
    pub signatures: [&'a [u8]; 3],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Layout {
    pub bytes: u32,
    pub argv: u32,
    pub images: [u32; 3],
}

struct Component<'a> {
    id: u32,
    boot: &'a [u8],
    imem: u32,
    code: &'a [u8],
    data: &'a [u8],
    code_resident: u32,
    data_resident: u32,
}

fn field(data: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(data[offset..offset + 4].try_into().unwrap())
}

pub(super) fn words(dst: &mut [u8], offset: usize, values: &[u32]) {
    for (i, v) in values.iter().enumerate() {
        dst[offset + 4 * i..offset + 4 * i + 4].copy_from_slice(&v.to_le_bytes());
    }
}

fn gr<'a>(id: u32, boot: &'a [u8], code: &'a [u8], data: &'a [u8]) -> Result<Component<'a>, Error> {
    let (imem, text, initialized) = if id == FECS {
        (0x7e00, 22725, 4496)
    } else {
        (0x3400, 11382, 2308)
    };
    if boot.len() != 528 || [0, 4, 8, 12].map(|i| field(boot, i)) != [0, 256, imem, imem] {
        return Err(Error::Boot(id));
    }
    if code.len() != text || data.len() != initialized {
        return Err(Error::Netlist);
    }
    // The netlist is read as zero-padded u32 lists. GPCCS's loader
    // requests whole 256-byte blocks, FECS's requests the word counts.
    let unit = if id == FECS { 4 } else { BLOCK };
    Ok(Component {
        id,
        boot: &boot[16..16 + BLOCK],
        imem,
        code,
        data,
        code_resident: text.next_multiple_of(unit) as u32,
        data_resident: initialized.next_multiple_of(unit) as u32,
    })
}

impl<'a> Package<'a> {
    fn pmu(self) -> Result<Component<'a>, Error> {
        let d = self.desc;
        // The v1 descriptor's image_size excludes overlays. Use app_start
        // + app_size for the backing storage, just like the BSP.
        if d.len() != 656
            || self.image.len() != 96512
            || [0, 4, 8, 12].map(|o| field(d, o)) != [656, 50688, 2, 25005711]
            || core::array::from_fn(|i| field(d, 80 + i * 4))
                != [
                    0, 265, 24064, 24064, 512, 96000, 0, 0, 0, 0, 7324, 30208, 4388, 14, 20,
                ]
        {
            return Err(Error::Pmu);
        }
        let (boot, app) = self.image.split_at(512);
        let (code, data) = app.split_at(30208);
        Ok(Component {
            id: PMU,
            boot,
            imem: 24064,
            code,
            data,
            code_resident: 7324,
            data_resident: 4388,
        })
    }

    /// Complete all checks before modifying the staging buffer. The offsets,
    /// IDs and bounds are those of one exact package, never arbitrary addresses
    /// or code supplied by an application.
    pub fn stage(self, dst: &mut [u8], bounds: Bounds, pmu_hwcfg: u32) -> Result<Layout, Error> {
        if bounds.base & 4095 != 0
            || bounds.upper & 4095 != 0
            || bounds
                .usable_bytes()
                .is_none_or(|size| size < STAGING_BYTES as u64)
        {
            return Err(Error::Reservation);
        }
        let imem = (pmu_hwcfg & 511) * 256;
        let dmem = ((pmu_hwcfg >> 9) & 511) * 256;
        if imem < 24576 || dmem < 4388 + CMDLINE_BYTES || dmem > 65536 {
            return Err(Error::Capacity);
        }
        let argv = dmem - CMDLINE_BYTES;
        let components = [
            gr(
                GPCCS,
                self.gpccs,
                self.net.gpccs_instructions,
                self.net.gpccs_data,
            )?,
            gr(
                FECS,
                self.fecs,
                self.net.fecs_instructions,
                self.net.fecs_data,
            )?,
            self.pmu()?,
        ];
        let mut end = 4 * HEADER;
        let mut images = [0; 3];
        let mut slots = [(0, 0); 3];
        for (i, c) in components.iter().enumerate() {
            let sig = self.signatures[i];
            if sig.len() != 108 || [72, 76, 80].map(|o| field(sig, o)) != [c.id, 1, 1] {
                return Err(Error::Signature(c.id));
            }
            let lsb = end.next_multiple_of(BLOCK);
            let start = (lsb + SIGNED_DESCRIPTOR + 12 * 4).next_multiple_of(IMAGE_ALIGN);
            let loader = start
                + c.boot.len()
                + c.code.len().next_multiple_of(BLOCK)
                + c.data.len().next_multiple_of(BLOCK);
            end = loader + BLOCK;
            images[i] = start as u32;
            slots[i] = (lsb, loader);
        }
        if end != STAGING_BYTES || dst.len() < end {
            return Err(Error::Size);
        }
        dst[..end].fill(0);
        for (i, c) in components.iter().enumerate() {
            let (lsb, loader) = slots[i];
            let start = images[i] as usize;
            let code = start + c.boot.len();
            let data = code + c.code.len().next_multiple_of(BLOCK);
            let text_size = (data - start) as u32;
            let data_size = (loader - data) as u32;
            let boot_size = c.boot.len() as u32;
            let pmu = c.id == PMU;
            // Owner PMU, bootstrap FECS/GPCCS lazily, version 1, status COPY.
            words(
                dst,
                i * HEADER,
                &[c.id, lsb as u32, PMU, (!pmu) as u32, 1, 1],
            );
            let sig = self.signatures[i];
            dst[lsb..lsb + sig.len()].copy_from_slice(sig);
            let info = lsb + SIGNED_DESCRIPTOR;
            words(
                dst,
                info,
                &[
                    start as u32,
                    text_size,
                    data_size,
                    boot_size,
                    c.imem,
                    loader as u32,
                    BLOCK as u32,
                ],
            );
            if !pmu {
                words(
                    dst,
                    info + 28,
                    &[boot_size, text_size - boot_size, text_size, data_size],
                );
            }
            // R32 requires a DMA context for PMU and privileged loading
            // by the firmware for the two GR controllers.
            words(dst, info + 44, &[if pmu { 4 } else { 8 }]);
            for (off, src) in [(start, c.boot), (code, c.code), (data, c.data)] {
                dst[off..off + src.len()].copy_from_slice(src);
            }
            // flcn_bl_dmem_desc_v1. Full addresses, not shifted block
            // numbers. No CPU access to the destination is needed.
            let text = bounds.base + code as u64;
            let init = bounds.base + data as u64;
            words(
                dst,
                loader + 32,
                &[
                    0,
                    text as u32,
                    (text >> 32) as u32,
                    0,
                    c.code_resident,
                    0,
                    0,
                    0,
                    init as u32,
                    (init >> 32) as u32,
                    c.data_resident,
                    pmu as u32,
                    if pmu { argv } else { 0 },
                ],
            );
        }
        words(dst, 3 * HEADER, &[u32::MAX]);
        Ok(Layout {
            bytes: end as u32,
            argv,
            images,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BOARD: Bounds = Bounds {
        base: 0xf2000000,
        upper: 0xf21e0000,
    };
    const HWCFG: u32 = 96 | (64 << 9);

    fn synthetic() -> Package<'static> {
        let bytes = |len: usize, fill: u8| Box::leak(vec![fill; len].into_boxed_slice());
        let boot = |off| {
            let buf = bytes(528, 0x79);
            words(buf, 0, &[0, 256, off, off]);
            &*buf
        };
        let desc = bytes(656, 0);
        words(desc, 0, &[656, 50688, 2, 25005711]);
        words(
            desc,
            80,
            &[
                0, 265, 24064, 24064, 512, 96000, 0, 0, 0, 0, 7324, 30208, 4388, 14, 20,
            ],
        );
        Package {
            net: Firmware {
                fecs_instructions: bytes(22725, 0x92),
                fecs_data: bytes(4496, 0x93),
                gpccs_instructions: bytes(11382, 0x90),
                gpccs_data: bytes(2308, 0x91),
            },
            fecs: boot(0x7e00),
            gpccs: boot(0x3400),
            desc,
            image: bytes(96512, 0x94),
            signatures: [3, 2, 0].map(|id| {
                let buf = bytes(108, 0x55);
                words(buf, 72, &[id, 1, 1]);
                &*buf
            }),
        }
    }

    fn check(pkg: Package<'_>) {
        let mut blob = vec![0xa5; STAGING_BYTES + 16];
        let layout = pkg.stage(&mut blob, BOARD, HWCFG).unwrap();
        assert_eq!(
            layout,
            Layout {
                bytes: 0x23a00,
                images: [0x1000, 0x5000, 0xc000],
                argv: 0x3fc4
            }
        );
        assert_eq!(&blob[STAGING_BYTES..], &[0xa5; 16]);
        let at = |n| field(&blob, n);
        assert_eq!(at(72), u32::MAX);
        for (i, (id, lsb, loader)) in [
            (3, 0x100, 0x4800),
            (2, 0x4900, 0xbc00),
            (0, 0xbd00, 0x23900),
        ]
        .into_iter()
        .enumerate()
        {
            assert_eq!(at(i * 24), id);
            assert_eq!(at(i * 24 + 4), lsb as u32);
            assert_eq!(at(i * 24 + 12), u32::from(id != 0));
            assert_eq!(at(i * 24 + 20), 1);
            assert_eq!(&blob[lsb..lsb + 108], pkg.signatures[i]);
            assert_eq!(&blob[lsb + 108..lsb + 192], &[0; 84]);
            assert_eq!(at(lsb + 192), layout.images[i]);
            assert_eq!(at(lsb + 212), loader as u32);
            assert_eq!(at(lsb + 236), if id == 0 { 4 } else { 8 });
            assert_eq!(at(loader + 36), [0xf2001100, 0xf2005100, 0xf200c200][i]);
            assert_eq!(at(loader + 48), [11520, 22728, 7324][i]);
            assert_eq!(at(loader + 64), [0xf2003e00, 0xf200aa00, 0xf2013800][i]);
            assert_eq!(at(loader + 72), [2560, 4496, 4388][i]);
            assert_eq!(at(loader + 80), [0, 0, 0x3fc4][i]);
        }
        assert_eq!(&blob[0x1000..0x1100], &pkg.gpccs[16..272]);
        assert_eq!(&blob[0x5100..0x5100 + 22725], pkg.net.fecs_instructions);
        assert_eq!(&blob[0x5100 + 22725..0xaa00], &[0; 59]);
        assert_eq!(&blob[0xc000..0x23900], pkg.image);
    }

    #[test]
    fn zero_padded_images_and_physical_descriptors() {
        check(synthetic());
        let mut dst = vec![0; STAGING_BYTES];
        let high = Bounds {
            base: 0x1_0000_0000,
            upper: 0x1_0002_4000,
        };
        synthetic().stage(&mut dst, high, HWCFG).unwrap();
        assert_eq!(field(&dst, 0x23900 + 40), 1);
        assert_eq!(field(&dst, 0x23900 + 68), 1);
    }

    #[test]
    fn rejected_input_never_partially_publishes() {
        let good = synthetic();
        let mut dst = vec![0xd6; STAGING_BYTES];
        for bad in [
            Bounds {
                base: 0,
                upper: 0x24000,
            },
            Bounds {
                upper: BOARD.base + 0x23000,
                ..BOARD
            },
            Bounds {
                base: BOARD.base + 1,
                ..BOARD
            },
            Bounds {
                upper: u64::MAX,
                ..BOARD
            },
        ] {
            assert_eq!(good.stage(&mut dst, bad, HWCFG), Err(Error::Reservation));
        }
        for bad in [0, u32::MAX, HWCFG - 1, 96 | (17 << 9)] {
            assert_eq!(good.stage(&mut dst, BOARD, bad), Err(Error::Capacity));
        }
        assert_eq!(good.stage(&mut dst[1..], BOARD, HWCFG), Err(Error::Size));
        let mut p = good;
        p.signatures.swap(1, 2);
        assert_eq!(p.stage(&mut dst, BOARD, HWCFG), Err(Error::Signature(FECS)));
        for bad in [
            Package { desc: &[], ..good },
            Package {
                image: &good.image[1..],
                ..good
            },
            Package {
                gpccs: good.fecs,
                ..good
            },
            Package {
                net: Firmware {
                    fecs_data: &[],
                    ..good.net
                },
                ..good
            },
        ] {
            assert!(bad.stage(&mut dst, BOARD, HWCFG).is_err())
        }
        assert!(dst.iter().all(|&b| b == 0xd6));
    }

    #[test]
    #[ignore = "requires the private production firmware directory"]
    fn stock_management_package() {
        use super::super::netlist::Netlist;
        let dir =
            std::path::PathBuf::from(std::env::var_os("KERUBA_GV11B_NETLIST_TEST_DIR").unwrap());
        let file = |name: &str| std::fs::read(dir.join(name)).unwrap();
        let net = file("NETD_img.bin");
        check(Package {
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
        });
    }
}
