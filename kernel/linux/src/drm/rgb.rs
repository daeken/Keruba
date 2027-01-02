//! Convert little-endian XRGB8888 to the R,G,B,A bytes of the inherited
//! display head. The boot LUT was measured with our looped-back C3B5 fills.
//! Quantize the inverse transfer once, without using FP in the kernel.
use super::{
    FramePage,
    gamma::{ENTRIES, Gamma},
};

#[path = "rgb_math.rs"]
mod math;

const LINEAR: [u8; 256] = [
    0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 2, 2, 2, 2, 2, 2, 2, 2, 3, 3, 3, 3, 3, 3,
    4, 4, 4, 4, 4, 5, 5, 5, 5, 6, 6, 6, 6, 7, 7, 7, 8, 8, 8, 8, 9, 9, 9, 10, 10, 10, 11, 11, 12,
    12, 12, 13, 13, 13, 14, 14, 15, 15, 16, 16, 17, 17, 17, 18, 18, 19, 19, 20, 20, 21, 22, 22, 23,
    23, 24, 24, 25, 25, 26, 27, 27, 28, 29, 29, 30, 30, 31, 32, 32, 33, 34, 35, 35, 36, 37, 37, 38,
    39, 40, 41, 41, 42, 43, 44, 45, 45, 46, 47, 48, 49, 50, 51, 51, 52, 53, 54, 55, 56, 57, 58, 59,
    60, 61, 62, 63, 64, 65, 66, 67, 68, 69, 70, 71, 72, 73, 74, 76, 77, 78, 79, 80, 81, 82, 84, 85,
    86, 87, 88, 90, 91, 92, 93, 95, 96, 97, 99, 100, 101, 103, 104, 105, 107, 108, 109, 111, 112,
    114, 115, 116, 118, 119, 121, 122, 124, 125, 127, 128, 130, 131, 133, 134, 136, 138, 139, 141,
    142, 144, 146, 147, 149, 151, 152, 154, 156, 157, 159, 161, 163, 164, 166, 168, 170, 171, 173,
    175, 177, 179, 181, 183, 184, 186, 188, 190, 192, 194, 196, 198, 200, 202, 204, 206, 208, 210,
    212, 214, 216, 218, 220, 222, 224, 226, 229, 231, 233, 235, 237, 239, 242, 244, 246, 248, 250,
    253, 255,
];

/// The CRTC ramp followed by the inverse boot LUT. Each table contributes
/// one byte at its final position in the little-endian output word.
pub struct Conversion {
    channels: [[u32; ENTRIES]; 3],
}

impl Conversion {
    /// Build once for the frame, then reuse the tables for every upload page.
    pub const fn from_gamma(gamma: &Gamma) -> Self {
        let ramps = gamma.ramps();
        let mut channels = [[0; ENTRIES]; 3];
        let mut channel = 0;
        while channel < channels.len() {
            let mut index = 0;
            while index < ENTRIES {
                channels[channel][index] =
                    math::packed_entry(&LINEAR, ramps[channel][index], channel);
                index += 1;
            }
            channel += 1;
        }
        Self { channels }
    }

    /// When the three packed lanes describe one byte transfer function,
    /// the KMS driver can evaluate them with a shared SIMD lookup table.
    pub fn shared_curve(&self) -> Option<[u8; ENTRIES]> {
        let [red, green, blue] = &self.channels;
        let mut curve = [0; ENTRIES];
        for (i, byte) in curve.iter_mut().enumerate() {
            if green[i] != red[i] << 8 || blue[i] != red[i] << 16 {
                return None;
            }
            *byte = red[i] as u8;
        }
        Some(curve)
    }

    /// Convert an aligned upload page with the same byte ordering as convert.
    pub fn apply_page(&self, page: &mut FramePage) {
        self.apply(&mut page.0);
    }

    // Inlining keeps FramePage's alignment visible on strict-alignment targets.
    // The slice entry point also accepts an unaligned or trailing partial pixel.
    #[inline(always)]
    fn apply(&self, pixels: &mut [u8]) {
        for pixel in pixels.as_chunks_mut::<4>().0 {
            let xrgb = u32::from_le_bytes(*pixel);
            *pixel = math::pixel_word(&self.channels, xrgb).to_le_bytes();
        }
    }
}

pub fn convert(pixels: &mut [u8]) {
    static IDENTITY: Conversion = Conversion::from_gamma(&Gamma::IDENTITY);
    IDENTITY.apply(pixels);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_ramp_value_uses_only_its_high_byte_in_the_requested_lane() {
        let transfer = core::array::from_fn(|i| (i as u8).wrapping_mul(191).wrapping_add(85));
        for ramp in 0..=u16::MAX {
            for channel in 0..3 {
                let mut expected = [0u8; 4];
                expected[channel] = transfer[usize::from(ramp.to_be_bytes()[0])];
                assert_eq!(
                    math::packed_entry(&transfer, ramp, channel).to_le_bytes(),
                    expected
                );
            }
        }
    }

    #[test]
    fn fused_ramps_match_the_two_pass_conversion_with_partial_pixels() {
        let custom = Gamma::from_ramps(core::array::from_fn(|channel| {
            core::array::from_fn(|index| {
                let value = index as u8;
                let high = [!value, value.wrapping_add(87), value.rotate_left(5)][channel];
                u16::from_be_bytes([high, value ^ 0xa7])
            })
        }));
        for gamma in [Gamma::IDENTITY, custom] {
            let conversion = Conversion::from_gamma(&gamma);
            let mut original = [0x9b; 1 + ENTRIES * 4 + 4];
            for (index, pixel) in original[1..1 + ENTRIES * 4]
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .enumerate()
            {
                let sample = index as u8;
                *pixel = [sample, !sample, sample.rotate_right(3), sample ^ 0x5a];
            }
            for remainder in 0..4 {
                let end = 1 + ENTRIES * 4 + remainder;
                let mut expected = original;
                gamma.apply(&mut expected[1..end]);
                for [b, g, r, x] in expected[1..end].as_chunks_mut::<4>().0 {
                    (*b, *g, *r, *x) = (
                        LINEAR[usize::from(*r)],
                        LINEAR[usize::from(*g)],
                        LINEAR[usize::from(*b)],
                        255,
                    );
                }
                let mut actual = original;
                conversion.apply(&mut actual[1..end]);
                assert_eq!(actual, expected);
            }
            let mut partial = [0x73, 0xe9, 0xa5];
            conversion.apply(&mut []);
            conversion.apply(&mut partial);
            assert_eq!(partial, [0x73, 0xe9, 0xa5]);
        }
    }

    #[test]
    fn shared_lookup_requires_the_same_effective_curve_in_all_lanes() {
        let uniform = core::array::from_fn(|channel| {
            core::array::from_fn(|i| u16::from_be_bytes([255 - i as u8, channel as u8]))
        });
        let color = Conversion::from_gamma(&Gamma::from_ramps(uniform));
        assert_eq!(
            color.shared_curve(),
            Some(core::array::from_fn(|i| LINEAR[255 - i]))
        );
        for lane in 0..3 {
            for i in 0..ENTRIES {
                let mut ramps = uniform;
                ramps[lane][i] = if i < 128 { 0 } else { 0xffff };
                assert!(
                    Conversion::from_gamma(&Gamma::from_ramps(ramps))
                        .shared_curve()
                        .is_none()
                );
            }
        }
    }

    #[test]
    fn aligned_page_and_slice_use_the_same_conversion() {
        let gamma = Gamma::from_ramps(core::array::from_fn(|c| {
            core::array::from_fn(|i| (i as u16).wrapping_mul(0x123) ^ [0x5a0d, 0xb4fe, 0x316b][c])
        }));
        let color = Conversion::from_gamma(&gamma);
        let mut actual = FramePage([0; core::mem::size_of::<FramePage>()]);
        for (i, byte) in actual.0.iter_mut().enumerate() {
            *byte = (i ^ (i >> 4)) as u8;
        }
        let mut expected = actual.0;
        color.apply(&mut expected);
        color.apply_page(&mut actual);
        assert_eq!(actual.0, expected);
    }

    #[test]
    fn inverse_transfer_and_rgba_byte_order() {
        let mut pixels = [0, 128, 255, 0, 255, 0, 0, 7];
        super::convert(&mut pixels);
        assert_eq!(pixels, [255, 55, 0, 255, 0, 0, 255, 255]);
        for (i, &actual) in super::LINEAR.iter().enumerate() {
            let s = i as f64 / 255.0;
            let value = if s <= 0.04045 {
                s / 12.92
            } else {
                ((s + 0.055) / 1.055).powf(2.4)
            };
            assert_eq!(actual, (value * 255.0).round() as u8);
        }
    }
}
