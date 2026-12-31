//! Linux x86-64 rt_sigframe and legacy FXSAVE64 context. The kernel enables
//! x87 and SSE and keeps the same user-mode code and stack selectors for
//! all tasks. FS and GS bases are independent of the signal context.

use super::{
    Action, EFAULT, EINVAL, Result, SA_ONSTACK, SA_RESTORER, SA_SIGINFO, SIG_IGN, SignalInfo,
    UNBLOCKABLE, get32, get64, put32, put64,
};

const USER_CS: u16 = 0x33;
const USER_SS: u16 = 0x2b;
const USER_TOP: usize = 1 << 47;
const UC_SIGCONTEXT_SS: u64 = 2;
const UC_STRICT_RESTORE_SS: u64 = 4;
const UCONTEXT: usize = 8;
const STACK: usize = 24;
const MCONTEXT: usize = 48;
const MASK: usize = 304;
const INFO: usize = 312;
pub const FRAME_BYTES: usize = INFO + 128;
pub const CONTEXT_BYTES: usize = INFO;
pub const FP_BYTES: usize = 512;
pub const STACK_BYTES: usize = 24;
const RED_ZONE: usize = 128;
const RFLAGS_FIXED: usize = (1 << 1) | (1 << 9);
// Linux FIX_EFLAGS: status flags, TF, DF, RF, AC.
const RFLAGS_RESTORABLE: usize = 0x50dd5;
const RFLAGS_CLEAR_HANDLER: usize = (1 << 8) | (1 << 10) | (1 << 16);
const SS_ONSTACK: u32 = 1;
const SS_DISABLE: u32 = 2;
const SS_AUTODISARM: u32 = 1 << 31;
const MINSIGSTKSZ: usize = 2048;
const MXCSR_DEFAULT: u32 = 0x1f80;
const MXCSR_FALLBACK_MASK: u32 = 0xffbf;
const EPERM: i32 = 1;
const ENOMEM: i32 = 12;

// Signal frame mcontext order: R8, R9, R10, R11, R12, R13, R14, R15,
// RDI, RSI, RBP, RBX, RDX, RAX, RCX. The trap frame puts RAX and syscall
// arguments first. The two arrays contain these same 15 registers.
const GPRS: [usize; 15] = [5, 6, 4, 9, 11, 12, 13, 14, 1, 2, 10, 7, 3, 0, 8];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SignalStack {
    pub sp: usize,
    pub flags: u32,
    pub size: usize,
}

impl SignalStack {
    pub const DISABLED: Self = Self {
        sp: 0,
        flags: SS_DISABLE,
        size: 0,
    };

    pub fn decode(bytes: &[u8; STACK_BYTES]) -> Self {
        Self {
            sp: get64(bytes, 0) as usize,
            flags: get32(bytes, 8),
            size: get64(bytes, 16) as usize,
        }
    }

    pub fn encode(self) -> [u8; STACK_BYTES] {
        let mut bytes = [0; STACK_BYTES];
        put64(&mut bytes, 0, self.sp as u64);
        put32(&mut bytes, 8, self.flags);
        put64(&mut bytes, 16, self.size as u64);
        bytes
    }

    fn contains(self, sp: usize) -> bool {
        sp > self.sp && sp - self.sp <= self.size
    }

    pub(super) fn autodisarm(self) -> bool {
        self.flags & SS_AUTODISARM != 0
    }

    fn on_stack(self, sp: usize) -> bool {
        !self.autodisarm() && self.contains(sp)
    }

    pub fn status(self, sp: usize) -> Self {
        let mode = if self.size == 0 {
            SS_DISABLE
        } else if self.on_stack(sp) {
            SS_ONSTACK
        } else {
            0
        };
        Self {
            flags: mode | (self.flags & SS_AUTODISARM),
            ..self
        }
    }

    pub(super) fn replace(self, new: Self, sp: usize) -> Result<Self> {
        if self.on_stack(sp) {
            return Err(EPERM);
        }
        match new.flags & !SS_AUTODISARM {
            SS_DISABLE => Ok(Self {
                sp: 0,
                size: 0,
                ..new
            }),
            0 | SS_ONSTACK if new.size < MINSIGSTKSZ => Err(ENOMEM),
            0 | SS_ONSTACK => Ok(new),
            _ => Err(EINVAL),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UserState {
    pub gprs: [usize; 15],
    pub sp: usize,
    pub pc: usize,
    pub flags: usize,
    pub fpu: [u128; FP_BYTES / 16],
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FaultContext {
    pub vector: usize,
    pub error: usize,
    pub cr2: usize,
}

pub fn trap_info(
    vector: usize,
    fault_address_mapped: bool,
    ip: usize,
    cr2: usize,
    fpu: &[u128; FP_BYTES / 16],
) -> Option<SignalInfo> {
    const SI_KERNEL: i32 = 128;
    let info = match vector {
        0 => SignalInfo::fault(8, 1, ip),   // #DE, FPE_INTDIV
        1 => SignalInfo::fault(5, 2, ip),   // #DB, TRAP_TRACE for user single-step
        3 => SignalInfo::new(5, SI_KERNEL), // #BP (RIP already past int3)
        6 => SignalInfo::fault(4, 2, ip),   // #UD, ILL_ILLOPN
        9 => SignalInfo::new(8, SI_KERNEL),
        11 | 12 => SignalInfo::new(7, SI_KERNEL), // #NP and #SS
        14 => SignalInfo::fault(11, if fault_address_mapped { 2 } else { 1 }, cr2),
        16 | 19 => {
            let active = if vector == 16 {
                (fpu[0] >> 16) as u32 & !(fpu[0] as u32)
            } else {
                let mxcsr = (fpu[1] >> 64) as u32;
                mxcsr & !(mxcsr >> 7)
            };
            let code = if active & 0x01 != 0 {
                7 // FPE_FLTINV
            } else if active & 0x04 != 0 {
                3 // FPE_FLTDIV
            } else if active & 0x08 != 0 {
                4 // FPE_FLTOVF
            } else if active & 0x12 != 0 {
                5 // FPE_FLTUND
            } else if active & 0x20 != 0 {
                6 // FPE_FLTRES
            } else {
                return None;
            };
            SignalInfo::fault(8, code, ip)
        }
        17 => SignalInfo::fault(7, 1, 0), // #AC, BUS_ADRALN
        _ => SignalInfo::new(11, SI_KERNEL),
    };
    Some(info)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameAddresses {
    pub base: usize,
    pub fp: usize,
}

impl FrameAddresses {
    pub fn new(sp: usize, alt: SignalStack, action: Action) -> Result<Self> {
        let mut top = sp.wrapping_sub(RED_ZONE);
        let entering_alt = action.flags & SA_ONSTACK != 0 && alt.status(top).flags & 3 == 0;
        if entering_alt {
            top = alt.sp.checked_add(alt.size).ok_or(EFAULT)?;
        }
        if top > USER_TOP {
            return Err(EFAULT);
        }
        let fp = top.checked_sub(FP_BYTES).ok_or(EFAULT)? & !63;
        // Entry has the same stack alignment as a call through the SysV ABI.
        let base = (fp.checked_sub(FRAME_BYTES).ok_or(EFAULT)? & !15)
            .checked_sub(8)
            .ok_or(EFAULT)?;
        if (entering_alt || alt.on_stack(sp)) && !alt.contains(base) {
            return Err(EFAULT);
        }
        Ok(Self { base, fp })
    }
}

pub fn restorer(action: Action) -> Result<usize> {
    if action.flags & SA_RESTORER == 0 {
        return Err(EFAULT);
    }
    Ok(action.restorer)
}

pub fn encode_frame(
    frame: &mut [u8; FRAME_BYTES],
    action: Action,
    info: SignalInfo,
    saved: &SavedContext,
    fault: FaultContext,
) -> Result<()> {
    let state = &saved.state;
    frame.fill(0);
    put64(frame, 0, restorer(action)? as u64);
    put64(frame, UCONTEXT, UC_SIGCONTEXT_SS | UC_STRICT_RESTORE_SS);
    frame[STACK..STACK + STACK_BYTES].copy_from_slice(&saved.alt.encode());
    for (word, reg) in GPRS.into_iter().enumerate() {
        put64(frame, MCONTEXT + word * 8, state.gprs[reg] as u64);
    }
    put64(frame, MCONTEXT + 120, state.sp as u64);
    put64(frame, MCONTEXT + 128, state.pc as u64);
    put64(frame, MCONTEXT + 136, state.flags as u64);
    frame[MCONTEXT + 144..MCONTEXT + 146].copy_from_slice(&USER_CS.to_le_bytes());
    frame[MCONTEXT + 150..MCONTEXT + 152].copy_from_slice(&USER_SS.to_le_bytes());
    let mask = saved.mask & !UNBLOCKABLE;
    put64(frame, MCONTEXT + 152, fault.error as u64);
    put64(frame, MCONTEXT + 160, fault.vector as u64);
    put64(frame, MCONTEXT + 168, mask);
    put64(frame, MCONTEXT + 176, fault.cr2 as u64);
    put64(frame, MCONTEXT + 184, saved.fp as u64);
    put64(frame, MASK, mask);
    if action.flags & SA_SIGINFO != 0 {
        frame[INFO..].copy_from_slice(&info.encode());
    }
    Ok(())
}

pub fn handler_state(
    old: &UserState,
    base: usize,
    action: Action,
    info: SignalInfo,
) -> Result<UserState> {
    if action.handler <= SIG_IGN || action.handler >= USER_TOP {
        return Err(EINVAL);
    }
    let mut handler = *old;
    handler.gprs[0] = 0; // SysV variadic calling convention: no vector arguments.
    handler.gprs[1] = info.signal as usize;
    handler.gprs[2] = base.checked_add(INFO).ok_or(EFAULT)?;
    handler.gprs[3] = base.checked_add(UCONTEXT).ok_or(EFAULT)?;
    handler.sp = base;
    handler.pc = action.handler;
    handler.flags &= !RFLAGS_CLEAR_HANDLER;
    handler.fpu = initial_fpu(mxcsr_mask(&old.fpu));
    Ok(handler)
}

pub struct SavedContext {
    pub state: UserState,
    pub alt: SignalStack,
    pub mask: u64,
    pub fp: usize,
}

pub fn decode_context(frame: &[u8; CONTEXT_BYTES]) -> Result<SavedContext> {
    let uc_flags = get64(frame, UCONTEXT);
    let cs = u16::from_le_bytes(frame[MCONTEXT + 144..MCONTEXT + 146].try_into().unwrap());
    let ss = u16::from_le_bytes(frame[MCONTEXT + 150..MCONTEXT + 152].try_into().unwrap());
    if cs | 3 != USER_CS || (uc_flags & UC_STRICT_RESTORE_SS != 0 && ss | 3 != USER_SS) {
        return Err(EINVAL);
    }
    let mut state = UserState::default();
    for (word, reg) in GPRS.into_iter().enumerate() {
        state.gprs[reg] = get64(frame, MCONTEXT + word * 8) as usize;
    }
    state.sp = get64(frame, MCONTEXT + 120) as usize;
    state.pc = get64(frame, MCONTEXT + 128) as usize;
    if state.sp >= USER_TOP || state.pc >= USER_TOP {
        return Err(EINVAL);
    }
    state.flags = (get64(frame, MCONTEXT + 136) as usize & RFLAGS_RESTORABLE) | RFLAGS_FIXED;
    Ok(SavedContext {
        state,
        alt: SignalStack::decode(frame[STACK..STACK + STACK_BYTES].try_into().unwrap()),
        mask: get64(frame, MASK) & !UNBLOCKABLE,
        fp: get64(frame, MCONTEXT + 184) as usize,
    })
}

pub fn mxcsr_mask(fpu: &[u128; FP_BYTES / 16]) -> u32 {
    let mask = (fpu[1] >> 96) as u32;
    if mask == 0 { MXCSR_FALLBACK_MASK } else { mask }
}

pub fn initial_fpu(mxcsr_mask: u32) -> [u128; FP_BYTES / 16] {
    let mut fpu = [0; FP_BYTES / 16];
    fpu[0] = 0x037f; // Mask x87 exceptions, extended precision, round to nearest.
    fpu[1] = (MXCSR_DEFAULT as u128) << 64 | (mxcsr_mask as u128) << 96;
    fpu
}

pub fn encode_fpu(fpu: &[u128; FP_BYTES / 16]) -> [u8; FP_BYTES] {
    let mut bytes = [0; FP_BYTES];
    // The hardware stores through XMM15 at offset 415. Clear bytes reserved
    // for software and extended context in the userspace structure.
    for (word, dst) in fpu[..26].iter().zip(bytes.as_chunks_mut::<16>().0) {
        *dst = word.to_le_bytes();
    }
    bytes
}

pub fn decode_fpu(mut bytes: [u8; FP_BYTES], mxcsr_mask: u32) -> Result<[u128; FP_BYTES / 16]> {
    // Reject reserved bits before the kernel uses FXRSTOR. The frame's
    // writable MXCSR_MASK field cannot authorize additional MXCSR bits.
    if get32(&bytes, 24) & !mxcsr_mask != 0 {
        return Err(EINVAL);
    }
    put32(&mut bytes, 28, mxcsr_mask);
    let mut fpu = [0; FP_BYTES / 16];
    for (word, chunk) in fpu[..26].iter_mut().zip(bytes.as_chunks::<16>().0) {
        *word = u128::from_le_bytes(*chunk);
    }
    Ok(fpu)
}

pub fn restart_after_handler(syscall: usize, action: Action) -> bool {
    use super::SA_RESTART;
    // Blocking I/O, socket calls without timeouts, child waits and file locks
    // restart with SA_RESTART. Multiplexers, pauses and sleeps return EINTR
    // even when the handler requests restart.
    action.flags & SA_RESTART != 0
        && matches!(syscall, 0 | 1 | 17..=20 | 40 | 42..=47 | 61 | 72 | 73 | 247 | 288 | 295 | 296)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::signal::{SA_RESTART, Signals};

    const ACTION: Action = Action {
        handler: 0x401013,
        flags: SA_RESTORER | SA_SIGINFO,
        restorer: 0x401107,
        mask: 0,
    };

    #[test]
    fn rt_frame_matches_native_call_and_sigcontext_offsets() {
        let mut old = UserState {
            sp: 0x20020,
            pc: 0x400025,
            flags: 0x10705,
            fpu: initial_fpu(0xffff),
            ..UserState::default()
        };
        for (i, value) in old.gprs.iter_mut().enumerate() {
            *value = 0xdead_0000 + i;
        }
        old.fpu[10] = u128::MAX;
        let addresses = FrameAddresses::new(old.sp, SignalStack::DISABLED, ACTION).unwrap();
        assert_eq!(addresses.fp, 0x1fd80);
        assert_eq!(addresses.base, 0x1fbb8);
        assert_eq!(addresses.base & 15, 8);
        assert!(addresses.fp + 512 <= old.sp - 128);

        let info = SignalInfo::fault(11, 2, 0x12345);
        let fault = FaultContext {
            vector: 14,
            error: 7,
            cr2: 0x12345,
        };
        let mask = 1 << 13;
        let mut frame = [0; FRAME_BYTES];
        let saved = SavedContext {
            state: old,
            alt: SignalStack::DISABLED,
            mask,
            fp: addresses.fp,
        };
        encode_frame(&mut frame, ACTION, info, &saved, fault).unwrap();
        assert_eq!(get64(&frame, 0), 0x401107);
        assert_eq!(get64(&frame, 8), 6);
        assert_eq!(get32(&frame, 32), 2);
        assert_eq!(get64(&frame, 48), 0xdead_0005); // r8
        assert_eq!(get64(&frame, 112), 0xdead_0001); // rdi
        assert_eq!(get64(&frame, 152), 0xdead_0000); // rax
        assert_eq!(get64(&frame, 168), 0x20020); // rsp
        assert_eq!(get64(&frame, 176), 0x400025); // rip
        assert_eq!(get64(&frame, 192), 0x002b_0000_0000_0033); // cs/gs/fs/ss
        assert_eq!(get64(&frame, 200), 7); // err
        assert_eq!(get64(&frame, 208), 14); // trapno
        assert_eq!(get64(&frame, 216), mask); // oldmask
        assert_eq!(get64(&frame, 224), 0x12345); // cr2
        assert_eq!(get64(&frame, 232), 0x1fd80); // fpstate
        assert_eq!(get64(&frame, 304), mask);
        assert_eq!(get32(&frame, 312), 11);
        assert_eq!(get32(&frame, 320), 2);
        assert_eq!(get64(&frame, 328), 0x12345);

        let live = handler_state(&old, addresses.base, ACTION, info).unwrap();
        assert_eq!(
            &live.gprs[..4],
            &[0, 11, addresses.base + 312, addresses.base + 8]
        );
        assert_eq!(
            (live.sp, live.pc, live.flags),
            (addresses.base, ACTION.handler, 0x205)
        );
        assert_eq!(live.fpu, initial_fpu(0xffff));

        let mut saved = decode_context(frame[..312].try_into().unwrap()).unwrap();
        assert_eq!(saved.alt, SignalStack::DISABLED);
        assert_eq!(saved.mask, mask);
        assert_eq!(saved.fp, addresses.fp);
        saved.state.fpu = decode_fpu(encode_fpu(&old.fpu), 0xffff).unwrap();
        assert_eq!(
            saved.state,
            UserState {
                flags: old.flags | 2,
                ..old
            }
        );
    }

    #[test]
    fn sigreturn_accepts_edits_without_restoring_privileged_flags_or_mxcsr_bits() {
        let mut frame = [0; FRAME_BYTES];
        let saved = SavedContext {
            state: UserState::default(),
            alt: SignalStack::DISABLED,
            mask: 0,
            fp: 0,
        };
        encode_frame(
            &mut frame,
            ACTION,
            SignalInfo::new(10, 0),
            &saved,
            FaultContext::default(),
        )
        .unwrap();
        put64(&mut frame, 152, 42); // rax
        put64(&mut frame, 176, 0x400077); // rip
        put64(&mut frame, 184, u64::MAX); // eflags
        put64(&mut frame, 304, u64::MAX); // uc_sigmask
        let context = |f: &[u8; FRAME_BYTES]| decode_context(f[..312].try_into().unwrap());
        let saved = context(&frame).unwrap();
        assert_eq!(saved.state.gprs[0], 42);
        assert_eq!(saved.state.pc, 0x400077);
        assert_eq!(saved.state.flags, RFLAGS_RESTORABLE | RFLAGS_FIXED);
        assert_eq!(saved.mask, !UNBLOCKABLE);

        frame[198] = 0x10; // invalid SS with strict return enabled
        assert_eq!(context(&frame).err(), Some(EINVAL));
        put64(&mut frame, 8, 0); // old ucontext can omit SS
        assert!(context(&frame).is_ok());
        put64(&mut frame, 176, 1 << 48);
        assert_eq!(context(&frame).err(), Some(EINVAL));

        let mut fp = encode_fpu(&initial_fpu(0xffbf));
        put32(&mut fp, 24, MXCSR_DEFAULT | (1 << 6));
        put32(&mut fp, 28, u32::MAX);
        assert_eq!(decode_fpu(fp, 0xffbf), Err(EINVAL));
        put32(&mut fp, 24, MXCSR_DEFAULT);
        assert_eq!(decode_fpu(fp, 0xffbf), Ok(initial_fpu(0xffbf)));
    }

    #[test]
    fn alternate_stack_accounts_for_nested_frames_and_autodisarm() {
        let alt = SignalStack {
            sp: 0x10000,
            flags: 0,
            size: 0x2000,
        };
        let action = Action {
            flags: ACTION.flags | SA_ONSTACK,
            ..ACTION
        };
        let first = FrameAddresses::new(0x20020, alt, action).unwrap();
        let next = FrameAddresses::new(first.base, alt, action).unwrap();
        assert_eq!(alt.status(first.base).flags, SS_ONSTACK);
        assert!(next.fp + FP_BYTES <= first.base - RED_ZONE);
        assert_eq!(alt.replace(SignalStack::DISABLED, first.base), Err(EPERM));
        assert_eq!(
            FrameAddresses::new(alt.sp + 512, alt, Action::default()),
            Err(EFAULT)
        );
        assert!(FrameAddresses::new(0, alt, action).is_ok());

        let autodisarm = SignalStack {
            flags: SS_AUTODISARM,
            ..alt
        };
        let mut signals = Signals::new();
        signals.set_alternate_stack(autodisarm, 0x20020).unwrap();
        assert_eq!(signals.fork().alternate_stack(), autodisarm);
        signals
            .begin_handler(&mut crate::signal::Dispositions::new(), 10, action)
            .unwrap();
        assert_eq!(signals.alternate_stack(), SignalStack::DISABLED);
        signals
            .set_alternate_stack(autodisarm, first.base + 8)
            .unwrap();
        signals.exec();
        assert_eq!(signals.alternate_stack(), SignalStack::DISABLED);
    }

    #[test]
    fn native_restart_policy_preserves_nonrestartable_waits() {
        let restart = Action {
            flags: ACTION.flags | SA_RESTART,
            ..ACTION
        };
        for n in [0, 1, 19, 20, 45, 61, 72, 73, 288] {
            assert!(restart_after_handler(n, restart));
            assert!(!restart_after_handler(n, ACTION));
        }
        for n in [7, 23, 34, 35, 128, 130, 230, 270, 271] {
            assert!(!restart_after_handler(n, restart));
        }
        assert_eq!(restorer(Action::default()), Err(EFAULT));
    }

    #[test]
    fn trap_info_reports_instruction_and_memory_faults_with_native_codes() {
        let mut fpu = initial_fpu(0xffbf);
        assert_eq!(
            trap_info(6, false, 0x400077, 0, &fpu),
            Some(SignalInfo::fault(4, 2, 0x400077))
        );
        assert_eq!(
            trap_info(3, false, 0x400078, 0, &fpu),
            Some(SignalInfo::new(5, 128))
        );
        assert_eq!(
            trap_info(14, false, 0, 0x4321, &fpu),
            Some(SignalInfo::fault(11, 1, 0x4321))
        );
        assert_eq!(
            trap_info(14, true, 0, 0x4321, &fpu),
            Some(SignalInfo::fault(11, 2, 0x4321))
        );

        assert_eq!(trap_info(19, false, 0x400077, 0, &fpu), None);
        fpu[1] &= !(1 << (64 + 9)); // Unmask SIMD division by zero.
        fpu[1] |= 1 << (64 + 2); // Active SIMD division by zero.
        assert_eq!(
            trap_info(19, false, 0x400077, 0, &fpu),
            Some(SignalInfo::fault(8, 3, 0x400077))
        );
    }
}
