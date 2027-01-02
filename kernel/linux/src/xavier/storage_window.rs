//! Only the boot CPU's EL1 scratch table carries these register pages.
//! Slot zero is reserved for the temporary frame alias, 1..=4 for TCU
//! and GIC. Device addresses are never user addresses.
use super::{
    layout,
    storage_map::{APPL, ATU, DBI, MEM, MMC, P2U},
};
use crate::layout::PAGE;

#[cfg(feature = "xavier-gpu")]
#[path = "storage_window/prime.rs"]
pub mod prime;

pub const SLOT: usize = 5;
pub const BAR_BYTES: usize = 4 * PAGE;
#[cfg(feature = "xavier-ethernet")]
use super::storage_map::ethernet::{EQOS, GPIO, PADS};
#[cfg(feature = "xavier-ethernet")]
const EQOS_DMA: usize = EQOS + PAGE;
#[cfg(feature = "xavier-ethernet")]
const EQOS_PADS: usize = EQOS + 8 * PAGE;

const BASE: [usize; 19 + 6 * cfg!(feature = "xavier-ethernet") as usize] = [
    0x03c0_0000,
    0x03c9_0000, // HSP dimensions and BPMP doorbell
    0x4004_e000,
    0x4004_f000, // IVC
    MMC,
    MMC + 0xf000, // host and command queue config
    P2U,
    P2U + 0x10000,
    P2U + 0x20000,
    P2U + 0x30000,
    APPL,
    DBI,
    DBI + 0x20000,
    ATU,
    MEM,
    MEM + PAGE,
    MEM + 2 * PAGE,
    MEM + 3 * PAGE,
    #[cfg(feature = "xavier-ethernet")]
    GPIO,
    #[cfg(feature = "xavier-ethernet")]
    PADS,
    #[cfg(feature = "xavier-ethernet")]
    EQOS,
    #[cfg(feature = "xavier-ethernet")]
    EQOS_DMA,
    #[cfg(feature = "xavier-ethernet")]
    EQOS_PADS,
    #[cfg(feature = "xavier-ethernet")]
    super::storage_map::rng1::BASE,
    super::rtc::BASE, // seconds latch and milliseconds only
];
#[cfg(feature = "xavier-capture")]
const CAPTURE: &[usize] = &super::storage_map::c5::PAGES;
#[cfg(not(feature = "xavier-capture"))]
const CAPTURE: &[usize] = &[];
#[cfg(feature = "xavier-gpu")]
const GPU: &[usize] = &super::storage_map::gpu::PAGES;
#[cfg(not(feature = "xavier-gpu"))]
const GPU: &[usize] = &[];

#[cfg(feature = "xavier-kms")]
const DISPLAY: &[usize] = &super::loopback::head::PAGES;
#[cfg(not(feature = "xavier-kms"))]
const DISPLAY: &[usize] = &[];

const COUNT: usize = BASE.len() + CAPTURE.len() + GPU.len() + DISPLAY.len();
pub const PAGES: [usize; COUNT] = {
    let mut result = [0; COUNT];
    let mut i = 0;
    while i < COUNT {
        result[i] = if i < BASE.len() {
            BASE[i]
        } else if i < BASE.len() + CAPTURE.len() {
            CAPTURE[i - BASE.len()]
        } else if i < BASE.len() + CAPTURE.len() + GPU.len() {
            GPU[i - BASE.len() - CAPTURE.len()]
        } else {
            DISPLAY[i - BASE.len() - CAPTURE.len() - GPU.len()]
        };
        i += 1;
    }
    result
};
const _: () = assert!(SLOT + PAGES.len() <= 512);

pub fn alias(physical: usize) -> Option<usize> {
    let index = PAGES
        .iter()
        .position(|&base| base == physical & !(PAGE - 1))?;
    Some(layout::RAM.end + (SLOT + index) * PAGE + physical % PAGE)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_the_dedicated_peripheral_pages_resolve() {
        #[cfg(feature = "xavier-gpu")]
        {
            use super::super::storage_map::gpu;
            assert!(gpu::read_only(0x1702_2000));
            assert!(!gpu::read_only(gpu::BASE));
            assert!(!gpu::read_only(MMC));
            for pa in gpu::PAGES {
                assert!(alias(pa).is_some());
            }
        }
        for (i, pa) in PAGES.into_iter().enumerate() {
            assert!(pa.is_multiple_of(PAGE));
            assert_eq!(
                alias(pa + PAGE - 1),
                Some(layout::RAM.end + (SLOT + i + 1) * PAGE - 1)
            );
            assert!(!super::super::Board::Xavier.devices().contains(&pa));
        }
        for pa in [
            0,
            0x4004_d000,
            0x03c1_0000,
            0x1410_0000,
            #[cfg(not(feature = "xavier-capture"))]
            0x141a_0000,
            0x141a_1000,
            #[cfg(not(feature = "xavier-gpu"))]
            0x1700_0000,
            #[cfg(not(feature = "xavier-gpu"))]
            0x1700_1000,
            0x1700_4000,
            #[cfg(not(feature = "xavier-gpu"))]
            0x1700_2000,
            #[cfg(not(feature = "xavier-gpu"))]
            0x1702_2000,
            0x1702_3000,
            0x1800_0000,
            0x0382_0000,
            0x1f_4000_1000,
            0x1f_4010_1000,
            DBI + PAGE,
            0x0249_2000,
            0x03ad_0000,
            0x03ad_f000,
            0x03ae_1000,
            super::super::rtc::BASE + PAGE,
            0x0221_3000,
            0x0244_4000,
            MMC + PAGE,
            MEM + BAR_BYTES,
            layout::RAM.start,
        ] {
            assert_eq!(alias(pa), None);
        }
    }
}
