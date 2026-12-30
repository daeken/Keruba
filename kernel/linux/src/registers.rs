//! Layout shared with the EL0 trap vectors.
use core::mem::offset_of;

#[repr(C, align(16))]
#[derive(Clone, Copy, Default)]
pub struct Registers {
    pub x: [usize; 31],
    pub sp: usize,
    pub pc: usize,
    pub pstate: usize,
    pub tls: usize,
    pub fpcr: usize,
    pub fpsr: usize,
    pub esr: usize,
    pub far: usize,
    reserved: usize,
    pub simd: [u128; 32],
}
const _: () = {
    assert!(offset_of!(Registers, sp) == 248);
    assert!(offset_of!(Registers, pc) == 256);
    assert!(offset_of!(Registers, tls) == 272);
    assert!(offset_of!(Registers, esr) == 296);
    assert!(offset_of!(Registers, simd) == 320);
    assert!(size_of::<Registers>() == 832);
};
