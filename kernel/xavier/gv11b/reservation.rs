//! Observe the existing graphics firmware carveout reported by the
//! memory controller. Only the read-index field is selected. No memory
//! in the reservation is ever mapped, read, written or reconfigured.
//! R32.6.1 common/fb/fb_gm20b.c, gm20b_fb_read_wpr_info.
//! https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/common/fb/fb_gm20b.c#L276-L305
use super::{BASE, Io};

const INFO: usize = BASE + 0x100cd4;
const INDEX: u32 = 15;
const LO: u32 = 2;
const HI: u32 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bounds {
    pub base: u64,
    pub upper: u64,
}

impl Bounds {
    /// The R32 driver uses the raw difference. Do not infer extra
    /// capacity from another generation's interpretation of the end.
    pub fn usable_bytes(self) -> Option<u64> {
        (self.base != 0 && self.upper > self.base && self.upper <= 1 << 36)
            .then(|| self.upper - self.base)
    }
}

fn select(hw: &mut impl Io, index: u32) -> u32 {
    let word = hw.read(INFO);
    hw.write(INFO, word & !INDEX | index);
    hw.barrier();
    hw.read(INFO)
}

/// Only call after the normal register fabric and memory controllers
/// have come up, before any commands are in flight. Restore the cursor.
pub fn measure(hw: &mut impl Io) -> Option<Bounds> {
    let original = hw.read(INFO) & INDEX;
    let lo = select(hw, LO);
    let hi = select(hw, HI);
    let after = select(hw, original);
    if lo & INDEX != LO || hi & INDEX != HI || after & INDEX != original {
        return None;
    }
    let page = |word: u32| u64::from(word >> 4) << 12;
    Some(Bounds {
        base: page(lo),
        upper: page(hi),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Controller {
        index: u32,
        writes: Vec<u32>,
        supported: bool,
    }
    impl Io for Controller {
        fn read(&mut self, pa: usize) -> u32 {
            assert_eq!(pa, INFO);
            if !self.supported {
                return 0;
            }
            let field = match self.index {
                LO => 0x0820_0000,
                HI => 0x0820_4000,
                _ => 0x55a0,
            };
            field | self.index
        }
        fn write(&mut self, pa: usize, value: u32) {
            assert_eq!(pa, INFO);
            assert_eq!(value & !INDEX, self.read(pa) & !INDEX);
            self.index = value & INDEX;
            self.writes.push(self.index);
        }
        fn barrier(&mut self) {}
        fn delay_us(&mut self, _: u32) {
            panic!()
        }
    }

    #[test]
    fn observes_high_ram_and_restores_the_read_index() {
        let mut hw = Controller {
            index: 7,
            writes: vec![],
            supported: true,
        };
        let r = measure(&mut hw).unwrap();
        assert_eq!(hw.writes, [2, 3, 7]);
        assert_eq!(r.base, 0x8_2000_0000);
        assert_eq!(r.usable_bytes(), Some(0x40_0000));
        for (base, upper) in [(0, 1 << 20), (4096, 4096), (8192, 4096), (4096, 1 << 37)] {
            assert_eq!(Bounds { base, upper }.usable_bytes(), None);
        }
        hw.supported = false;
        assert_eq!(measure(&mut hw), None);
        assert_eq!(hw.writes[3..], [2, 3, 0]);
    }
}
