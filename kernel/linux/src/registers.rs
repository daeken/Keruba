//! Context shared with the architecture's trap entries. On x86-64 the first
//! words contain RAX, RDI, RSI, RDX, R10, R8, R9, RBX, RCX, R11, RBP and
//! R12..R15, followed by user GS base and the exception error code. The
//! common TLS, status and SIMD slots hold FS base, RFLAGS and FXSAVE64.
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
