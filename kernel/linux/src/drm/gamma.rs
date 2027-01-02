//! Legacy CRTC gamma ramps for little-endian XRGB8888 pixels.

pub const ENTRIES: usize = 256;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Gamma {
    ramps: [[u16; ENTRIES]; 3],
}

impl Gamma {
    pub const IDENTITY: Self = {
        let mut ramp = [0; ENTRIES];
        let mut index = 0;
        while index < ENTRIES {
            ramp[index] = (index as u16) * 0x0101;
            index += 1;
        }
        Self { ramps: [ramp; 3] }
    };

    /// Build from the red, green, and blue ramps, in that order.
    pub fn from_ramps(ramps: [[u16; ENTRIES]; 3]) -> Self {
        Self { ramps }
    }

    pub const fn ramps(&self) -> &[[u16; ENTRIES]; 3] {
        &self.ramps
    }

    /// Apply the high byte of each indexed sample to complete B, G, R, X
    /// pixels. Preserve X and any trailing partial pixel.
    pub fn apply(&self, pixels: &mut [u8]) {
        let [red_ramp, green_ramp, blue_ramp] = &self.ramps;
        for [blue, green, red, _] in pixels.as_chunks_mut::<4>().0 {
            *blue = (blue_ramp[usize::from(*blue)] >> 8) as u8;
            *green = (green_ramp[usize::from(*green)] >> 8) as u8;
            *red = (red_ramp[usize::from(*red)] >> 8) as u8;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_preserves_every_sample_and_the_unused_byte() {
        let ramp = core::array::from_fn(|index| u16::from_be_bytes([index as u8; 2]));
        assert_eq!(Gamma::IDENTITY.ramps(), &[ramp; 3]);

        let mut pixels = [0; ENTRIES * 4];
        for (index, pixel) in pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let value = index as u8;
            *pixel = [value, !value, value.rotate_left(3), value ^ 0x7b];
        }
        let original = pixels;
        Gamma::IDENTITY.apply(&mut pixels);
        assert_eq!(pixels, original);
    }

    #[test]
    fn uses_independent_rgb_ramps_and_only_the_high_byte() {
        let mut ramps = [[0; ENTRIES]; 3];
        ramps[0][1] = 0x00ff;
        ramps[0][4] = 0xc701;
        ramps[1][2] = 0x45fe;
        ramps[1][5] = 0x01a9;
        ramps[2][3] = 0xfedc;
        ramps[2][6] = 0xffff;
        let gamma = Gamma::from_ramps(ramps);
        assert_eq!(gamma.ramps(), &ramps);

        let mut pixels = [3, 2, 1, 0x10, 6, 5, 4, 0xa7, 0x91, 0x82, 0x73];
        gamma.apply(&mut pixels);
        assert_eq!(
            pixels,
            [0xfe, 0x45, 0, 0x10, 0xff, 1, 0xc7, 0xa7, 0x91, 0x82, 0x73]
        );
        gamma.apply(&mut []);
    }
}
