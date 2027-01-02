//! Logical CPU capacity shared by the image and linked proofs.

macro_rules! cpu_capacity_source {
    ($data:ident) => {
        $data! {
            #[cfg(keruba_xavier)]
            pub(super) const CPUS: usize = 8;
            #[cfg(not(keruba_xavier))]
            pub(super) const CPUS: usize = 4;
        }
    };
}

pub(crate) use cpu_capacity_source;
