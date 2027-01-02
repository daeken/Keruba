//! Linked arithmetic for one LUT entry and one little-endian pixel word.

macro_rules! rgb_math_source {
    ($step:ident, $facts:ident) => {
        $step! {
            pub(super) const fn packed_entry(linear: &[u8; 256], ramp: u16, channel: usize) -> (out: u32)
            [
                requires channel < 3,
                ensures out as int == packed_sample(linear@, ramp, channel as int),
            ]
            {
                let index = (ramp >> 8) as usize;
                $facts! { ramp_index(ramp); }
                let value = linear[index];
                $facts! { position_sample(value, channel); }
                (value as u32) << (channel * 8)
            }
        }

        $step! {
            pub(super) const fn pixel_word(channels: &[[u32; 256]; 3], xrgb: u32) -> (out: u32)
            [
                requires selected_lanes_are_valid(channels@, xrgb),
                ensures out as int == selected_lanes_sum(channels@, xrgb),
            ]
            {
                let b = (xrgb & 0xff) as usize;
                let g = (xrgb >> 8 & 0xff) as usize;
                let r = (xrgb >> 16 & 0xff) as usize;
                $facts! { input_indices(xrgb); }
                let red = channels[0][r];
                let green = channels[1][g];
                let blue = channels[2][b];
                $facts! { assemble_rgb(red, green, blue); }
                red | green | blue | 0xff00_0000
            }
        }
    };
}

macro_rules! step {
    ($vis:vis const fn $name:ident ($($args:tt)*) -> ($out:ident : $ret:ty)
        [$($contract:tt)*] $body:block) => {
        #[inline(always)]
        $vis const fn $name($($args)*) -> $ret $body
    };
}

macro_rules! facts {
    ($($body:tt)*) => {};
}

rgb_math_source!(step, facts);
