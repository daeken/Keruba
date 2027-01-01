//! Linux signal state and bounded rt signal-frame codecs.
//! User memory validation, actual delivery, and default actions belong to the caller.

mod stack;
#[cfg(keruba_x86)]
pub mod x86;
pub use stack::{STACK_BYTES, SignalStack};

pub type Result<T> = core::result::Result<T, i32>;
const EINVAL: i32 = 22;
const EAGAIN: i32 = 11;
const EFAULT: i32 = 14;
pub const SIG_DFL: usize = 0;
pub const SIG_IGN: usize = 1;
pub const SIGKILL: u8 = 9;
pub const SIGSTOP: u8 = 19;
pub const SA_NOCLDSTOP: u64 = 0x00000001;
pub const SA_NOCLDWAIT: u64 = 0x00000002;
pub const SA_SIGINFO: u64 = 0x00000004;
pub const SA_RESTORER: u64 = 0x04000000;
pub const SA_ONSTACK: u64 = 0x08000000;
pub const SA_RESTART: u64 = 0x10000000;
pub const SA_NODEFER: u64 = 0x40000000;
pub const SA_RESETHAND: u64 = 0x80000000;
pub const SIG_BLOCK: i32 = 0;
pub const SIG_UNBLOCK: i32 = 1;
pub const SIG_SETMASK: i32 = 2;
const UNBLOCKABLE: u64 = (1u64 << (SIGKILL - 1)) | (1u64 << (SIGSTOP - 1));
const QUEUE: usize = 64;
pub const SIGNALFD_RECORD: usize = 128;

pub const fn signalfd_mask(mask: u64) -> u64 {
    mask & !UNBLOCKABLE
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Action {
    pub handler: usize,
    pub flags: u64,
    pub restorer: usize,
    pub mask: u64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SignalInfo {
    pub signal: u8,
    pub errno: i32,
    pub code: i32,
    pub payload: [u8; 112],
}
impl SignalInfo {
    pub const fn new(signal: u8, code: i32) -> Self {
        Self {
            signal,
            errno: 0,
            code,
            payload: [0; 112],
        }
    }
    pub fn user(signal: u8, code: i32, pid: i32, uid: u32) -> Self {
        let mut info = Self::new(signal, code);
        info.payload[..4].copy_from_slice(&pid.to_le_bytes());
        info.payload[4..8].copy_from_slice(&uid.to_le_bytes());
        info
    }
    pub fn child(code: i32, pid: i32, uid: u32, status: i32) -> Self {
        let mut info = Self::user(17, code, pid, uid);
        info.payload[8..12].copy_from_slice(&status.to_le_bytes());
        info
    }
    pub fn fault(signal: u8, code: i32, address: usize) -> Self {
        let mut info = Self::new(signal, code);
        info.payload[..8].copy_from_slice(&(address as u64).to_le_bytes());
        info
    }
    pub fn encode(&self) -> [u8; 128] {
        let mut bytes = [0; 128];
        put32(&mut bytes, 0, self.signal as u32);
        put32(&mut bytes, 4, self.errno as u32);
        put32(&mut bytes, 8, self.code as u32);
        bytes[16..].copy_from_slice(&self.payload);
        bytes
    }

    /// signalfd exposes a fixed layout on both native ABIs, distinct from siginfo_t.
    pub fn encode_signalfd(&self) -> [u8; SIGNALFD_RECORD] {
        let mut bytes = [0; SIGNALFD_RECORD];
        put32(&mut bytes, 0, self.signal as u32);
        put32(&mut bytes, 4, self.errno as u32);
        put32(&mut bytes, 8, self.code as u32);
        match (self.signal, self.code) {
            (17, 1..=6) => {
                bytes[12..20].copy_from_slice(&self.payload[..8]);
                bytes[40..44].copy_from_slice(&self.payload[8..12]);
                bytes[56..72].copy_from_slice(&self.payload[16..32]);
            }
            (_, -2) => {
                bytes[24..28].copy_from_slice(&self.payload[..4]);
                bytes[32..36].copy_from_slice(&self.payload[4..8]);
                bytes[44..48].copy_from_slice(&self.payload[8..12]);
                bytes[48..56].copy_from_slice(&self.payload[8..16]);
            }
            (_, -5) | (29, 1..=6) => {
                bytes[20..24].copy_from_slice(&self.payload[8..12]);
                bytes[28..32].copy_from_slice(&self.payload[..4]);
            }
            (31, 1..=2) => {
                bytes[84..88].copy_from_slice(&self.payload[8..12]);
                bytes[88..96].copy_from_slice(&self.payload[..8]);
                bytes[96..100].copy_from_slice(&self.payload[12..16]);
            }
            (4 | 5 | 7 | 8 | 11, 1..=127) => {
                bytes[72..80].copy_from_slice(&self.payload[..8]);
                if self.signal == 7 && matches!(self.code, 4 | 5) {
                    bytes[80..82].copy_from_slice(&self.payload[8..10]);
                }
            }
            (_, -6 | 0..=i32::MAX) => bytes[12..20].copy_from_slice(&self.payload[..8]),
            _ => {
                bytes[12..20].copy_from_slice(&self.payload[..8]);
                bytes[44..48].copy_from_slice(&self.payload[8..12]);
                bytes[48..56].copy_from_slice(&self.payload[8..16]);
            }
        }
        bytes
    }
}
pub fn default_ignored(sig: u8) -> bool {
    matches!(sig, 17 | 18 | 23 | 28)
}
fn bit(sig: u8) -> Result<u64> {
    if !(1..=64).contains(&sig) {
        Err(EINVAL)
    } else {
        Ok(1u64 << (sig - 1))
    }
}

/// Process-wide signal dispositions and process-directed pending signals.
/// A signal stays shared until one eligible thread actually consumes it.
pub struct Dispositions {
    actions: [Action; 64],
    pub shared: Pending,
}
impl Dispositions {
    pub const fn new() -> Self {
        Self {
            actions: [Action {
                handler: SIG_DFL,
                flags: 0,
                restorer: 0,
                mask: 0,
            }; 64],
            shared: Pending::new(),
        }
    }
    pub fn fork(&self) -> Self {
        Self {
            actions: self.actions,
            shared: Pending::new(),
        }
    }
    pub fn exec(&mut self) {
        for action in &mut self.actions {
            let handler = if action.handler == SIG_IGN {
                SIG_IGN
            } else {
                SIG_DFL
            };
            *action = Action {
                handler,
                ..Action::default()
            };
        }
    }
    pub fn action(&self, sig: u8) -> Result<Action> {
        bit(sig)?;
        Ok(self.actions[(sig - 1) as usize])
    }
    pub fn set_action(&mut self, sig: u8, mut action: Action) -> Result<Action> {
        bit(sig)?;
        if sig == SIGKILL || sig == SIGSTOP {
            return Err(EINVAL);
        }
        action.mask &= !UNBLOCKABLE;
        #[cfg(keruba_x86)]
        {
            action.flags &= SA_NOCLDSTOP
                | SA_NOCLDWAIT
                | SA_SIGINFO
                | SA_RESTORER
                | SA_ONSTACK
                | SA_RESTART
                | SA_NODEFER
                | SA_RESETHAND
                | 0x800; // SA_EXPOSE_TAGBITS, accepted across Linux architectures.
        }
        let old = core::mem::replace(&mut self.actions[(sig - 1) as usize], action);
        if self.ignored(sig)? {
            self.shared.discard(sig)?;
        }
        Ok(old)
    }
    pub fn ignored(&self, sig: u8) -> Result<bool> {
        let handler = self.action(sig)?.handler;
        Ok(handler == SIG_IGN || (handler == SIG_DFL && default_ignored(sig)))
    }
    pub fn queue(&mut self, info: SignalInfo, blocked: u64) -> Result<()> {
        if self.ignored(info.signal)? && blocked & bit(info.signal)? == 0 {
            return Ok(());
        }
        self.shared.push(info)
    }
}
impl Default for Dispositions {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Clone)]
pub struct Pending {
    queue: [Option<SignalInfo>; QUEUE],
    len: usize,
}
impl Pending {
    const fn new() -> Self {
        Self {
            queue: [None; QUEUE],
            len: 0,
        }
    }
    fn remove_signal(&mut self, sig: u8) {
        let mut dst = 0;
        for src in 0..self.len {
            let info = self.queue[src].take().unwrap();
            if info.signal != sig {
                self.queue[dst] = Some(info);
                dst += 1;
            }
        }
        self.len = dst;
    }
    pub fn pending(&self) -> u64 {
        self.queue[..self.len]
            .iter()
            .flatten()
            .fold(0, |m, i| m | (1u64 << (i.signal - 1)))
    }
    /// Standard signals coalesce; realtime signals retain arrival order per
    /// number. The bounded queue reports EAGAIN instead of discarding one.
    fn push(&mut self, info: SignalInfo) -> Result<()> {
        bit(info.signal)?;
        if info.signal < 32
            && self.queue[..self.len]
                .iter()
                .flatten()
                .any(|p| p.signal == info.signal)
        {
            return Ok(());
        }
        if self.len == QUEUE {
            return Err(EAGAIN);
        }
        self.queue[self.len] = Some(info);
        self.len += 1;
        Ok(())
    }
    /// Remove a signal from the specified set, irrespective of the blocked mask.
    /// Uncatchable signals are excluded from synchronous waiting.
    pub fn take_matching(&mut self, wanted: u64) -> Option<SignalInfo> {
        self.take_from(wanted & !UNBLOCKABLE)
    }
    fn count(&self, blocked: u64) -> u8 {
        self.queue[..self.len]
            .iter()
            .flatten()
            .filter(|info| blocked & (1u64 << (info.signal - 1)) != 0)
            .count() as u8
    }
    pub fn discard(&mut self, sig: u8) -> Result<()> {
        bit(sig)?;
        self.remove_signal(sig);
        Ok(())
    }
    /// Linux selects synchronous-fault signal numbers first, then the lowest
    /// unmasked number; realtime instances of one number remain FIFO.
    fn take_from(&mut self, eligible: u64) -> Option<SignalInfo> {
        let mut selected = None;
        let mut lowest = 65u8;
        let mut selected_sync = false;
        for (i, entry) in self.queue[..self.len].iter().enumerate() {
            let info = entry.unwrap();
            let sync = matches!(info.signal, 4 | 5 | 7 | 8 | 11 | 31);
            if eligible & (1u64 << (info.signal - 1)) != 0
                && (sync && !selected_sync || sync == selected_sync && info.signal < lowest)
            {
                selected = Some(i);
                lowest = info.signal;
                selected_sync = sync;
            }
        }
        let at = selected?;
        let info = self.queue[at].take().unwrap();
        for i in at..self.len - 1 {
            self.queue[i] = self.queue[i + 1].take();
        }
        self.len -= 1;
        self.queue[self.len] = None;
        Some(info)
    }
}

/// Mask, directed pending signals, and alternate stack belong to the thread.
pub struct Signals {
    mask: u64,
    pub local: Pending,
    alternate_stack: SignalStack,
}
impl Signals {
    pub const fn new() -> Self {
        Self {
            mask: 0,
            local: Pending::new(),
            alternate_stack: SignalStack::DISABLED,
        }
    }
    pub fn fork(&self) -> Self {
        Self {
            mask: self.mask,
            local: Pending::new(),
            alternate_stack: self.alternate_stack,
        }
    }
    /// CLONE_VM without CLONE_VFORK leaves the parent runnable. The new
    /// task inherits its mask and must register its own alternate stack.
    pub fn shared_vm_child(&self) -> Self {
        Self {
            mask: self.mask,
            ..Self::new()
        }
    }
    pub fn exec(&mut self) {
        self.alternate_stack = SignalStack::DISABLED;
    }
    pub fn mask(&self) -> u64 {
        self.mask
    }
    pub fn set_mask(&mut self, how: i32, mask: u64) -> Result<u64> {
        let old = self.mask;
        self.mask = match how {
            SIG_BLOCK => old | mask,
            SIG_UNBLOCK => old & !mask,
            SIG_SETMASK => mask,
            _ => return Err(EINVAL),
        } & !UNBLOCKABLE;
        Ok(old)
    }
    pub fn queue(&mut self, dispositions: &Dispositions, info: SignalInfo) -> Result<()> {
        if dispositions.ignored(info.signal)? && self.mask & bit(info.signal)? == 0 {
            return Ok(());
        }
        self.local.push(info)
    }
    pub fn pending(&self) -> u64 {
        self.local.pending()
    }
    pub fn signalfd_pending(&self, shared: &Pending, wanted: u64) -> u8 {
        let blocked = wanted & self.mask;
        self.local.count(blocked) + shared.count(blocked)
    }
    pub fn take_matching(&mut self, shared: &mut Pending, wanted: u64) -> Option<SignalInfo> {
        self.local
            .take_matching(wanted)
            .or_else(|| shared.take_matching(wanted))
    }
    pub fn take(&mut self, dispositions: &mut Dispositions) -> Option<(SignalInfo, Action)> {
        let info = self
            .local
            .take_from(!self.mask)
            .or_else(|| dispositions.shared.take_from(!self.mask))?;
        Some((info, dispositions.actions[(info.signal - 1) as usize]))
    }
    /// Called only for a handler, after the caller has committed a valid frame.
    pub fn begin_handler(
        &mut self,
        dispositions: &mut Dispositions,
        sig: u8,
        action: Action,
    ) -> Result<u64> {
        let sigbit = bit(sig)?;
        if action.handler <= SIG_IGN {
            return Err(EINVAL);
        }
        let old = self.mask;
        self.mask |= action.mask;
        if action.flags & SA_NODEFER == 0 {
            self.mask |= sigbit;
        }
        self.mask &= !UNBLOCKABLE;
        if action.flags & SA_RESETHAND != 0 {
            dispositions.actions[(sig - 1) as usize].handler = SIG_DFL;
        }
        if self.alternate_stack.autodisarm() {
            self.alternate_stack = SignalStack::DISABLED;
        }
        Ok(old)
    }
    pub fn alternate_stack(&self) -> SignalStack {
        self.alternate_stack
    }
    pub fn set_alternate_stack(&mut self, new: SignalStack, sp: usize) -> Result<()> {
        self.alternate_stack = self.alternate_stack.replace(new, sp)?;
        Ok(())
    }
}
impl Default for Signals {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct UserState {
    pub x: [usize; 31],
    pub sp: usize,
    pub pc: usize,
    pub pstate: usize,
    pub fpcr: usize,
    pub fpsr: usize,
    pub simd: [u128; 32],
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SavedContext {
    pub state: UserState,
    pub mask: u64,
    pub alt: SignalStack,
}
const STACK: usize = 144;
const MCONTEXT: usize = 304;
const RESERVED: usize = 592;
const FRAME: usize = 4688;
pub const FRAME_BYTES: usize = 4704;
const FPSIMD_MAGIC: u32 = 0x46508001;
const FPSIMD_SIZE: usize = 528;
fn put32(b: &mut [u8], off: usize, v: u32) {
    b[off..off + 4].copy_from_slice(&v.to_le_bytes());
}
fn put64(b: &mut [u8], off: usize, v: u64) {
    b[off..off + 8].copy_from_slice(&v.to_le_bytes());
}
fn get32(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes(b[off..off + 4].try_into().unwrap())
}
fn get64(b: &[u8], off: usize) -> u64 {
    u64::from_le_bytes(b[off..off + 8].try_into().unwrap())
}
fn host(v: u64) -> Result<usize> {
    usize::try_from(v).map_err(|_| EINVAL)
}
/// Address for the frame and following unwind record, both 16-byte aligned.
pub fn frame_address(sp: usize, alt: SignalStack, flags: u64) -> Result<usize> {
    let already_on_alt = alt.on_stack(sp);
    let entering_alt = flags & SA_ONSTACK != 0 && !already_on_alt && alt.size != 0;
    let top = if entering_alt {
        alt.sp.checked_add(alt.size).ok_or(EFAULT)?
    } else {
        sp
    };
    let base = (top.checked_sub(16).ok_or(EFAULT)? & !15)
        .checked_sub(FRAME)
        .ok_or(EFAULT)?;
    if (entering_alt || already_on_alt) && !alt.contains(base) {
        return Err(EFAULT);
    }
    Ok(base)
}
/// `out` starts at `base`; the caller must check the entire writable user range.
pub fn encode_frame(
    out: &mut [u8],
    base: usize,
    info: SignalInfo,
    saved: &SavedContext,
) -> Result<()> {
    bit(info.signal)?;
    if base & 15 != 0 || out.len() < FRAME_BYTES || base.checked_add(FRAME_BYTES).is_none() {
        return Err(EFAULT);
    }
    let out = &mut out[..FRAME_BYTES];
    out.fill(0);
    out[..128].copy_from_slice(&info.encode());
    out[STACK..STACK + STACK_BYTES].copy_from_slice(&saved.alt.encode());
    put64(out, 168, saved.mask & !UNBLOCKABLE);
    let state = &saved.state;
    if info.code > 0 && matches!(info.signal, 4 | 5 | 7 | 8 | 11) {
        out[MCONTEXT..MCONTEXT + 8].copy_from_slice(&info.payload[..8]);
    }
    for (i, &value) in state.x.iter().enumerate() {
        put64(out, MCONTEXT + 8 + i * 8, value as u64);
    }
    put64(out, MCONTEXT + 256, state.sp as u64);
    put64(out, MCONTEXT + 264, state.pc as u64);
    put64(out, MCONTEXT + 272, state.pstate as u64);
    put32(out, RESERVED, FPSIMD_MAGIC);
    put32(out, RESERVED + 4, FPSIMD_SIZE as u32);
    put32(out, RESERVED + 8, state.fpsr as u32);
    put32(out, RESERVED + 12, state.fpcr as u32);
    for i in 0..32 {
        out[RESERVED + 16 + i * 16..RESERVED + 32 + i * 16]
            .copy_from_slice(&state.simd[i].to_le_bytes());
    }
    put64(out, FRAME, state.x[29] as u64);
    put64(out, FRAME + 8, state.x[30] as u64);
    Ok(())
}
/// Build the handler-entry registers after the caller has saved the old state.
pub fn handler_state(
    old: &UserState,
    base: usize,
    info: SignalInfo,
    action: Action,
    trampoline: usize,
) -> Result<UserState> {
    bit(info.signal)?;
    if base & 15 != 0 || action.handler <= SIG_IGN {
        return Err(EINVAL);
    }
    let record = base.checked_add(FRAME).ok_or(EFAULT)?;
    let context = base.checked_add(128).ok_or(EFAULT)?;
    let restorer = if action.flags & SA_RESTORER != 0 {
        action.restorer
    } else {
        trampoline
    };
    if restorer == 0 || action.handler & 3 != 0 || restorer & 3 != 0 {
        return Err(EINVAL);
    }
    let mut next = *old;
    next.x[0] = info.signal as usize;
    if action.flags & SA_SIGINFO != 0 {
        next.x[1] = base;
        next.x[2] = context;
    }
    next.x[29] = record;
    next.x[30] = restorer;
    next.sp = base;
    next.pc = action.handler;
    Ok(next)
}
/// Decode only supported AArch64 contexts, requiring exactly one FPSIMD record
/// and a terminator. The mask is sanitized against SIGKILL and SIGSTOP.
pub fn decode_frame(bytes: &[u8], base: usize) -> Result<SavedContext> {
    if base & 15 != 0 || bytes.len() < FRAME_BYTES || base.checked_add(FRAME_BYTES).is_none() {
        return Err(EFAULT);
    }
    let b = &bytes[..FRAME_BYTES];
    let alt = SignalStack::decode(b[STACK..STACK + STACK_BYTES].try_into().unwrap());
    let mut state = UserState::default();
    for (i, value) in state.x.iter_mut().enumerate() {
        *value = host(get64(b, MCONTEXT + 8 + i * 8))?;
    }
    state.sp = host(get64(b, MCONTEXT + 256))?;
    state.pc = host(get64(b, MCONTEXT + 264))?;
    state.pstate = host(get64(b, MCONTEXT + 272))?;
    if state.pstate & 0x1f != 0 || state.pc & 3 != 0 {
        return Err(EINVAL);
    }
    let mut off = RESERVED;
    let end = RESERVED + 4096;
    let mut fpsimd = false;
    let mut terminated = false;
    while off + 8 <= end {
        let magic = get32(b, off);
        let size = get32(b, off + 4) as usize;
        if magic == 0 && size == 0 {
            terminated = true;
            break;
        }
        if size < 16 || size & 15 != 0 || off.checked_add(size).is_none_or(|n| n > end) {
            return Err(EINVAL);
        }
        if magic != FPSIMD_MAGIC || size != FPSIMD_SIZE || fpsimd {
            return Err(EINVAL);
        }
        fpsimd = true;
        state.fpsr = get32(b, off + 8) as usize;
        state.fpcr = get32(b, off + 12) as usize;
        for i in 0..32 {
            state.simd[i] =
                u128::from_le_bytes(b[off + 16 + i * 16..off + 32 + i * 16].try_into().unwrap());
        }
        off += size;
    }
    if !fpsimd || !terminated {
        return Err(EINVAL);
    }
    Ok(SavedContext {
        state,
        mask: get64(b, 168) & !UNBLOCKABLE,
        alt,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use stack::{SS_AUTODISARM, SS_ONSTACK};

    const ALT: SignalStack = SignalStack {
        sp: 0x40000,
        flags: 0,
        size: 0x4000,
    };

    #[test]
    fn frame_layout_handler_and_roundtrip() {
        let mut state = UserState {
            sp: 0x123450,
            pc: 0x400080,
            pstate: 0xa0000340,
            fpcr: 0x400000,
            fpsr: 0x1234,
            ..UserState::default()
        };
        for (i, value) in state.x.iter_mut().enumerate() {
            *value = 0x100 + i;
        }
        for (i, value) in state.simd.iter_mut().enumerate() {
            *value = (1u128 << 100) | i as u128;
        }
        let saved = SavedContext {
            state,
            mask: 0x40,
            alt: SignalStack {
                flags: SS_AUTODISARM,
                ..ALT
            },
        };
        let base = frame_address(state.sp, saved.alt, SA_ONSTACK).unwrap();
        assert_eq!(base & 15, 0);
        let info = SignalInfo::user(2, 0, 42, 1000);
        let mut frame = [0; FRAME_BYTES];
        encode_frame(&mut frame, base, info, &saved).unwrap();
        assert_eq!(get32(&frame, 0), 2);
        assert_eq!(get32(&frame, 16), 42);
        assert_eq!(get64(&frame, 144), ALT.sp as u64);
        assert_eq!(get32(&frame, 152), SS_AUTODISARM);
        assert_eq!(get32(&frame, 156), 0);
        assert_eq!(get64(&frame, 160), ALT.size as u64);
        assert_eq!(get64(&frame, 168), 0x40);
        assert_eq!(get64(&frame, 312), 0x100);
        assert_eq!(get64(&frame, 560), state.sp as u64);
        assert_eq!(get32(&frame, 592), FPSIMD_MAGIC);
        assert_eq!(get32(&frame, 596), 528);
        assert_eq!(get32(&frame, 1120), 0);
        assert_eq!(get64(&frame, FRAME), state.x[29] as u64);
        assert_eq!(decode_frame(&frame, base), Ok(saved));
        let action = Action {
            handler: 0x401000,
            flags: SA_SIGINFO,
            restorer: 0,
            mask: 0,
        };
        let next = handler_state(&state, base, info, action, 0x70000).unwrap();
        assert_eq!((next.x[0], next.x[1], next.x[2]), (2, base, base + 128));
        assert_eq!(
            (next.x[29], next.x[30], next.sp, next.pc),
            (base + FRAME, 0x70000, base, 0x401000)
        );
    }
    #[test]
    fn bad_context_and_privileged_return_rejected() {
        let state = UserState {
            sp: 0x20000,
            pc: 0x4000,
            ..UserState::default()
        };
        let saved = SavedContext {
            state,
            mask: 0,
            alt: SignalStack::DISABLED,
        };
        let base = frame_address(state.sp, saved.alt, 0).unwrap();
        let mut b = [0; FRAME_BYTES];
        encode_frame(&mut b, base, SignalInfo::new(2, 0), &saved).unwrap();
        assert_eq!(decode_frame(&b[..FRAME_BYTES - 1], base), Err(EFAULT));
        let mut x = b;
        put32(&mut x, 596, 16);
        assert_eq!(decode_frame(&x, base), Err(EINVAL));
        let mut x = b;
        put32(&mut x, 592, 0x1234);
        assert_eq!(decode_frame(&x, base), Err(EINVAL));
        let mut x = b;
        put64(&mut x, 576, 5);
        assert_eq!(decode_frame(&x, base), Err(EINVAL));
        let mut x = b;
        put64(&mut x, 568, 0x4001);
        assert_eq!(decode_frame(&x, base), Err(EINVAL));
        assert_eq!(decode_frame(&b, base + 1), Err(EFAULT));
    }

    #[test]
    fn alternate_frame_fits_below_the_current_or_initial_stack_pointer() {
        let normal_sp = 0x20000;
        let first = frame_address(normal_sp, ALT, SA_ONSTACK).unwrap();
        assert_eq!(first + FRAME_BYTES, ALT.sp + ALT.size);
        assert_eq!(ALT.status(first).flags, SS_ONSTACK);
        assert_eq!(
            frame_address(first, ALT, SA_ONSTACK),
            Ok(first - FRAME_BYTES)
        );
        assert_eq!(frame_address(first, ALT, 0), Ok(first - FRAME_BYTES));
        assert_eq!(frame_address(ALT.sp + 16, ALT, 0), Err(EFAULT));
        let unaligned = SignalStack {
            size: ALT.size + 7,
            ..ALT
        };
        assert_eq!(frame_address(normal_sp, unaligned, SA_ONSTACK), Ok(first));
        let overflowing = SignalStack {
            sp: usize::MAX - 0x1000,
            ..ALT
        };
        assert_eq!(
            frame_address(normal_sp, overflowing, SA_ONSTACK),
            Err(EFAULT)
        );
        assert_eq!(
            frame_address(normal_sp, SignalStack::DISABLED, SA_ONSTACK),
            Ok(normal_sp - FRAME_BYTES)
        );
    }

    #[test]
    fn alternate_stack_is_inherited_by_value_and_cleared_on_exec() {
        let mut parent = Signals::new();
        let mut dispositions = Dispositions::new();
        parent.set_alternate_stack(ALT, 0x20000).unwrap();
        parent.set_mask(SIG_BLOCK, 1 << 9).unwrap();
        parent.queue(&dispositions, SignalInfo::new(10, 0)).unwrap();
        let mut child = parent.fork();
        assert_eq!(child.alternate_stack(), ALT);
        assert_eq!(child.mask(), parent.mask());
        assert_eq!(child.pending(), 0);
        child.exec();
        assert_eq!(child.alternate_stack(), SignalStack::DISABLED);
        assert_eq!(parent.alternate_stack(), ALT);
        assert_eq!(parent.pending(), 1 << 9);

        let auto = SignalStack {
            flags: SS_AUTODISARM,
            ..ALT
        };
        parent.set_alternate_stack(auto, 0x20000).unwrap();
        parent
            .begin_handler(
                &mut dispositions,
                12,
                Action {
                    handler: 0x4000,
                    flags: SA_ONSTACK,
                    ..Action::default()
                },
            )
            .unwrap();
        assert_eq!(parent.alternate_stack(), SignalStack::DISABLED);
        assert_eq!(parent.pending(), 1 << 9);
    }
    #[test]
    fn masks_pending_priority_and_handler_state() {
        let mut s = Signals::new();
        let mut d = Dispositions::new();
        let act = Action {
            handler: 0x4000,
            flags: SA_RESETHAND,
            restorer: 0,
            mask: 1 << 2,
        };
        d.set_action(2, act).unwrap();
        assert_eq!(d.set_action(SIGKILL, act), Err(EINVAL));
        s.set_mask(SIG_SETMASK, (1 << 1) | UNBLOCKABLE).unwrap();
        assert_eq!(s.mask(), 1 << 1);
        s.queue(&d, SignalInfo::user(2, 0, 1, 0)).unwrap();
        s.queue(&d, SignalInfo::user(2, 0, 2, 0)).unwrap();
        s.queue(&d, SignalInfo::new(10, 0)).unwrap();
        assert_eq!(s.take(&mut d).unwrap().0.signal, 10);
        assert!(s.take(&mut d).is_none());
        s.set_mask(SIG_UNBLOCK, 1 << 1).unwrap();
        let (info, action) = s.take(&mut d).unwrap();
        assert_eq!(get32(&info.payload, 0), 1);
        assert_eq!(action, act);
        let old = s.begin_handler(&mut d, 2, action).unwrap();
        assert_eq!(old, 0);
        assert_eq!(s.mask(), (1 << 1) | (1 << 2));
        assert_eq!(d.action(2).unwrap().handler, SIG_DFL);
    }
    #[test]
    fn realtime_queue_fork_exec_and_ignored() {
        let mut s = Signals::new();
        let mut d = Dispositions::new();
        d.set_action(
            3,
            Action {
                handler: SIG_IGN,
                ..Action::default()
            },
        )
        .unwrap();
        s.queue(&d, SignalInfo::new(3, 0)).unwrap();
        assert_eq!(s.pending(), 0);
        s.queue(&d, SignalInfo::new(34, 1)).unwrap();
        s.queue(&d, SignalInfo::new(34, 2)).unwrap();
        let child = s.fork();
        assert_eq!(child.pending(), 0);
        assert_eq!(d.fork().action(3).unwrap().handler, SIG_IGN);
        assert_eq!(s.take(&mut d).unwrap().0.code, 1);
        assert_eq!(s.take(&mut d).unwrap().0.code, 2);
        d.set_action(
            2,
            Action {
                handler: 0x1000,
                ..Action::default()
            },
        )
        .unwrap();
        s.exec();
        d.exec();
        assert_eq!(d.action(2).unwrap().handler, SIG_DFL);
        assert_eq!(d.action(3).unwrap().handler, SIG_IGN);
        for i in 0..QUEUE {
            s.queue(&d, SignalInfo::new(32, i as i32)).unwrap();
        }
        assert_eq!(s.queue(&d, SignalInfo::new(32, 0)), Err(EAGAIN));
    }
    #[test]
    fn fault_signal_priority_and_fault_address() {
        let mut s = Signals::new();
        let mut d = Dispositions::new();
        s.queue(&d, SignalInfo::new(2, 0)).unwrap();
        s.queue(&d, SignalInfo::fault(11, 1, 0xabcdef)).unwrap();
        let (info, _) = s.take(&mut d).unwrap();
        assert_eq!(info.signal, 11);
        let state = UserState {
            sp: 0x20000,
            pc: 0x4000,
            ..UserState::default()
        };
        let saved = SavedContext {
            state,
            mask: 0,
            alt: SignalStack::DISABLED,
        };
        let base = frame_address(state.sp, saved.alt, 0).unwrap();
        let mut b = [0; FRAME_BYTES];
        encode_frame(&mut b, base, info, &saved).unwrap();
        assert_eq!(get64(&b, MCONTEXT), 0xabcdef);
        assert_eq!(get64(&b, 16), 0xabcdef);
        assert_eq!(s.take(&mut d).unwrap().0.signal, 2);
    }
    #[test]
    fn a_process_signal_waits_for_one_eligible_thread_and_a_directed_signal_stays_local() {
        let mut d = Dispositions::new();
        let mut leader = Signals::new();
        let mut worker = leader.fork();
        let mask = 1 << (10 - 1);
        leader.set_mask(SIG_BLOCK, mask).unwrap();
        d.queue(SignalInfo::new(10, 1), 0).unwrap();
        leader.queue(&d, SignalInfo::new(10, 2)).unwrap();
        assert!(leader.take(&mut d).is_none());
        assert_eq!(leader.signalfd_pending(&d.shared, mask), 2);
        assert_eq!(worker.take(&mut d).unwrap().0.code, 1);
        assert!(worker.take(&mut d).is_none());
        assert_eq!(leader.signalfd_pending(&d.shared, mask), 1);
        leader.set_mask(SIG_UNBLOCK, mask).unwrap();
        assert_eq!(leader.take(&mut d).unwrap().0.code, 2);
        assert!(leader.take(&mut d).is_none());
    }

    #[test]
    fn selective_wait_and_discard() {
        let mut s = Signals::new();
        let mut d = Dispositions::new();
        s.queue(&d, SignalInfo::new(2, 0)).unwrap();
        s.queue(&d, SignalInfo::new(10, 0)).unwrap();
        s.queue(&d, SignalInfo::new(SIGKILL, 0)).unwrap();
        assert_eq!(
            s.take_matching(&mut d.shared, (1 << 9) | (1 << 8))
                .unwrap()
                .signal,
            10
        );
        assert_eq!(s.take_matching(&mut d.shared, 1 << 8), None);
        s.local.discard(2).unwrap();
        assert_eq!(s.pending(), 1 << 8);
    }
    #[test]
    fn ignored_signal_can_be_waited_for_when_blocked() {
        let mut s = Signals::new();
        let mut d = Dispositions::new();
        d.set_action(
            3,
            Action {
                handler: SIG_IGN,
                ..Action::default()
            },
        )
        .unwrap();
        s.set_mask(SIG_BLOCK, 1 << 2).unwrap();
        s.queue(&d, SignalInfo::new(3, 0)).unwrap();
        assert_eq!(s.take_matching(&mut d.shared, 1 << 2).unwrap().signal, 3);
    }
}
