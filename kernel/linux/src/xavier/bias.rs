//! Physical displacement of the Xavier RAM bank from the virt layout.

macro_rules! xavier_bias_source {
    ($data:ident) => {
        $data! {
            pub const BIAS: usize = 0x4000_0000;
        }
    };
}

macro_rules! bias_data {
    ($($item:tt)*) => { $($item)* };
}

xavier_bias_source!(bias_data);
