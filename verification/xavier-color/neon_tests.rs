//! Run the actual assembly against the independent byte and Rust paths.
use super::{FramePage, gamma::Gamma, neon::Table, rgb::Conversion};

#[test]
fn every_lane_handles_every_byte_in_all_four_banks() {
    #[repr(C, align(64))]
    struct Guarded {
        leading: [u8; 64],
        data: [u8; 4096],
        trailing: [u8; 64],
    }
    // One-to-one mapping so any wrong table or index changes the result.
    let lut = Table(core::array::from_fn(|i| {
        (i as u8).wrapping_mul(197).rotate_left(3)
    }));
    for offset in 0..256 {
        let mut page = Guarded {
            leading: [0x7b; 64],
            data: [0; 4096],
            trailing: [0x9d; 64],
        };
        let mut expected = [0; 4096];
        for (i, (src, dst)) in page
            .data
            .chunks_exact_mut(4)
            .zip(expected.chunks_exact_mut(4))
            .enumerate()
        {
            let blue = (offset + i) as u8;
            let green = blue.wrapping_mul(23);
            let red = !blue;
            src.copy_from_slice(&[blue, green, red, 3 ^ blue]);
            dst.copy_from_slice(&[
                lut.0[red as usize],
                lut.0[green as usize],
                lut.0[blue as usize],
                255,
            ]);
        }
        let mut separate = Guarded {
            leading: [0xac; 64],
            data: [0xca; 4096],
            trailing: [0x31; 64],
        };
        let original = page.data;
        lut.copy_page(&page.data, &mut separate.data);
        assert_eq!(page.data, original);
        assert_eq!(separate.leading, [0xac; 64]);
        assert_eq!(separate.data, expected);
        assert_eq!(separate.trailing, [0x31; 64]);
        lut.apply(&mut page.data);
        assert_eq!(page.data, expected);
        assert_eq!(page.leading, [0x7b; 64]);
        assert_eq!(page.trailing, [0x9d; 64]);
    }
}

#[test]
fn page_agrees_with_scalar_for_identity_and_reordered_ramps() {
    let ramp = core::array::from_fn(|i| (i as u16).wrapping_mul(0x5915));
    for gamma in [Gamma::IDENTITY, Gamma::from_ramps([ramp; 3])] {
        let color = Conversion::from_gamma(&gamma);
        let lut = Table(color.shared_curve().unwrap());
        let mut hardware = FramePage(core::array::from_fn(|i| (i ^ (i >> 4)) as u8));
        let mut reference = FramePage(hardware.0);
        color.apply_page(&mut reference);
        let mut separate = FramePage([0; 4096]);
        lut.copy_page(&hardware.0, &mut separate.0);
        assert_eq!(separate.0, reference.0);
        lut.apply(&mut hardware.0);
        assert_eq!(hardware.0, reference.0);
    }
}
