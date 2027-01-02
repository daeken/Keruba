//! Host tests for the standalone image. MMIO is supplied by the tests.
#![allow(dead_code)]
mod board;
mod bpmp;
#[path = "gv11b/channel.rs"]
mod channel;
#[path = "gv11b/copy.rs"]
mod copy;
mod emmc;
mod eqos;
mod eqos_ring;
mod gpt;
mod gv11b;
mod hd60;
mod nvme;
mod pcie;
mod rng1;
mod storage_map;
#[path = "gv11b/vm.rs"]
mod vm;
