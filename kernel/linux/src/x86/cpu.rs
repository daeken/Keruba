//! q35 CPU state, COM1 and xAPIC. Ports and machine registers are
//! private to the kernel. CPU 0 owns all shared devices.
use super::Registers;
use core::{
    arch::asm,
    fmt::{self, Write},
    ptr::{addr_of_mut, read_volatile, write_volatile},
    sync::atomic::{
        AtomicU64,
        Ordering::{Acquire, Release},
    },
};

fn inb(port: u16) -> u8 {
    let v: u8;
    // SAFETY: reserved q35 port owned by the caller's CPU.
    unsafe { asm!("in al,dx",in("dx") port,out("al") v,options(nostack,preserves_flags)) }
    v
}
fn outb(port: u16, b: u8) {
    // SAFETY: as for inb.
    unsafe { asm!("out dx,al",in("dx") port,in("al") b,options(nostack,preserves_flags)) }
}
fn outw(port: u16, b: u16) {
    // SAFETY: fw_cfg selector or ACPI PM control.
    unsafe { asm!("out dx,ax",in("dx") port,in("ax") b,options(nostack,preserves_flags)) }
}
pub(super) fn count() -> usize {
    outw(0x510, 5);
    u16::from_le_bytes([inb(0x511), inb(0x511)]) as usize
}
const COM: u16 = 0x3f8;
pub struct Uart(());
pub(super) fn console() -> Uart {
    outb(COM + 1, 0);
    outb(COM + 3, 0x80);
    outb(COM, 1);
    outb(COM + 1, 0);
    outb(COM + 3, 3);
    outb(COM + 2, 7);
    outb(COM + 4, 3);
    Uart(())
}
impl Uart {
    pub fn receive(&self) -> Option<u8> {
        (inb(COM + 5) & 1 != 0).then(|| inb(COM))
    }
    pub fn transmit(&self, b: u8) {
        while inb(COM + 5) & 0x20 == 0 {
            core::hint::spin_loop()
        }
        outb(COM, b);
    }
    pub fn sync(&self) {
        while inb(COM + 5) & 0x40 == 0 {
            core::hint::spin_loop()
        }
    }
    pub fn write_args(&self, args: fmt::Arguments<'_>) {
        struct Serial<'a>(&'a Uart);
        impl Write for Serial<'_> {
            fn write_str(&mut self, s: &str) -> fmt::Result {
                for b in s.bytes() {
                    self.0.transmit(b)
                }
                Ok(())
            }
        }
        let _ = Serial(self).write_fmt(args);
    }
    pub fn write_line(&self, line: &str) {
        self.write_args(format_args!("{line}\n"))
    }
}

pub(super) fn park() -> ! {
    loop {
        // SAFETY: terminal CPU state.
        unsafe { asm!("cli", "hlt", options(nostack)) }
    }
}
pub fn poweroff() -> ! {
    Uart(()).sync();
    outw(0x604, 0x2000);
    park()
}
pub(super) fn emergency(args: fmt::Arguments<'_>) -> ! {
    Uart(()).write_args(args);
    poweroff()
}
#[unsafe(no_mangle)]
extern "C" fn kernel_trap(vector: usize, err: usize, rip: usize, cr2: usize) -> ! {
    emergency(format_args!(
        "Keruba kernel trap vector={vector} error={err:#x} rip={rip:#x} cr2={cr2:#x}\n"
    ))
}

const APIC: usize = 0xfee0_0000;
fn local(offset: usize) -> u32 {
    // SAFETY: aligned xAPIC register in the uncached supervisor window.
    unsafe { read_volatile((APIC + offset) as *const u32) }
}
fn write(offset: usize, value: u32) {
    // SAFETY: as for local, current CPU only.
    unsafe { write_volatile((APIC + offset) as *mut u32, value) }
}
fn msr(id: u32) -> u64 {
    let (lo, hi): (u32, u32);
    // SAFETY: fixed supported architectural CPU registers only.
    unsafe { asm!("rdmsr",in("ecx")id,out("eax")lo,out("edx")hi,options(nostack)) }
    (u64::from(hi) << 32) | u64::from(lo)
}
fn set_msr(id: u32, val: u64) {
    // SAFETY: fixed CPU configuration or canonical segment bases.
    unsafe {
        asm!("wrmsr",in("ecx")id,in("eax")val as u32,in("edx")(val>>32) as u32,options(nostack))
    }
}
static HZ: AtomicU64 = AtomicU64::new(0);
static APIC_TICK: AtomicU64 = AtomicU64::new(0);
static START: AtomicU64 = AtomicU64::new(0);
fn ticks() -> u64 {
    let (lo, hi): (u32, u32);
    // SAFETY: all guest CPUs share a synchronized TSC.
    unsafe { asm!("lfence","rdtsc",out("eax")lo,out("edx")hi,options(nostack)) }
    (u64::from(hi) << 32) | u64::from(lo)
}
pub fn counter_hz() -> u64 {
    HZ.load(Acquire)
}
pub fn nanos() -> u64 {
    let hz = counter_hz();
    let delta = ticks().saturating_sub(START.load(Acquire));
    delta / hz * 1_000_000_000 + delta % hz * 1_000_000_000 / hz
}
fn calibrate() {
    // PIT channel 2 in mode 0, gate under software control. Measure
    // approximately 10 ms of TSC and local timer at divide-by-16.
    let old = inb(0x61);
    outb(0x61, old & !3);
    outb(0x43, 0xb0);
    let n = 11932u16;
    outb(0x42, n as u8);
    outb(0x42, (n >> 8) as u8);
    write(0x380, u32::MAX);
    let begin = ticks();
    outb(0x61, (old & !2) | 1);
    while inb(0x61) & 0x20 == 0 {
        core::hint::spin_loop()
    }
    let stop = ticks();
    let apic = u32::MAX - local(0x390);
    write(0x380, 0);
    outb(0x61, old);
    let hz = (stop - begin) * 1_193_182 / u64::from(n);
    assert!((1_000_000..=16_000_000_000).contains(&hz) && apic > 100);
    HZ.store(hz, Release);
    START.store(begin, Release);
    APIC_TICK.store((apic / 5).into(), Release);
}
fn delay(ns: u64) {
    let start = nanos();
    while nanos().saturating_sub(start) < ns {
        core::hint::spin_loop()
    }
}

fn send_ipi(id: usize, command: u32) {
    write(0x310, (id as u32) << 24);
    write(0x300, command);
    while local(0x300) & 0x1000 != 0 {
        core::hint::spin_loop()
    }
}

const WAKE: usize = 33;

pub(super) fn wake_ap(id: usize) {
    // Fixed delivery, physical destination, edge-triggered.
    send_ipi(id, 0x4000 | WAKE as u32);
}

pub(super) fn wait_for_interrupt() {
    // SAFETY: IDT installed and local interrupts masked on entry. STI's
    // interrupt shadow extends through HLT, including an already pending
    // wakeup. The in-kernel gate acknowledges the IRQ and returns here.
    unsafe { asm!("sti", "hlt", "cli", options(nostack)) }
}

pub(super) fn start_ap(id: usize) {
    for (cmd, ns) in [(0xc500, 10_000_000), (0x8500, 200_000), (0x4608, 200_000)] {
        send_ipi(id, cmd);
        delay(ns);
    }
}
pub struct Tick(());
impl Tick {
    pub fn arm_quantum(&mut self) {
        write(0x380, APIC_TICK.load(Acquire) as u32);
    }
    pub fn idle(&mut self) {
        self.arm_quantum();
        wait_for_interrupt();
        self.arm_quantum();
    }
    pub fn wait_for_worker(&mut self) {
        core::hint::spin_loop()
    }
    pub fn acknowledge(&mut self) {
        write(0xb0, 0);
        self.arm_quantum();
    }
    pub(crate) fn stop(&mut self) {
        write(0x380, 0)
    }
}

fn cmos(n: u8) -> u8 {
    outb(0x70, n);
    inb(0x71)
}
pub fn realtime_seconds() -> u64 {
    // q35 CMOS is UTC, 24-hour. Retry a sample spanning the update.
    let [s, m, h, d, mon, y] = loop {
        if cmos(0x0a) & 0x80 != 0 {
            continue;
        }
        let binary = cmos(0x0b) & 4 != 0;
        let raw = [0, 2, 4, 7, 8, 9].map(cmos);
        if cmos(0x0a) & 0x80 == 0 && raw[0] == cmos(0) {
            break raw.map(|b| u64::from(if binary { b } else { 10 * (b >> 4) + (b & 15) }));
        }
    };
    let year = if y >= 70 { 1900 + y } else { 2000 + y };
    let leap = |v: u64| v.is_multiple_of(4) && (!v.is_multiple_of(100) || v.is_multiple_of(400));
    let months = [
        31,
        28 + u64::from(leap(year)),
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    assert!((1..=12).contains(&mon) && (1..=31).contains(&d));
    let days = (1970..year).map(|v| 365 + u64::from(leap(v))).sum::<u64>()
        + months[..mon as usize - 1].iter().sum::<u64>()
        + d
        - 1;
    ((days * 24 + h) * 60 + m) * 60 + s
}

const FS: u32 = 0xc000_0100;
const GS: u32 = 0xc000_0101;
const ALT_GS: u32 = 0xc000_0102;
#[repr(C, align(16))]
struct Local {
    // First four words are shared with entry.S via kernel GS.
    saved_rsp: u64,
    context: u64,
    top: u64,
    user_rsp: u64,
    gdt: [u64; 9],
    tss: [u8; 104],
    idt: [u128; 256],
    stack: [u128; 2048],
    emergency: [u128; 1024],
}
const CPUS: usize = crate::memory::MAX_CPUS;
static mut LOCALS: [Local; CPUS] = [const {
    Local {
        saved_rsp: 0,
        context: 0,
        top: 0,
        user_rsp: 0,
        gdt: [0; 9],
        tss: [0; 104],
        idt: [0; 256],
        stack: [0; 2048],
        emergency: [0; 1024],
    }
}; CPUS];
#[repr(C, packed)]
struct Descriptor {
    limit: u16,
    base: u64,
}
unsafe extern "C" {
    fn enter_user(regs: &mut Registers);
    fn syscall_entry();
    fn exception_gates();
}

unsafe fn descriptors(cpu: usize) {
    // SAFETY: one initialization per CPU, dedicated stack and TSS. Neither
    // the kernel nor another processor accesses this local through Rust
    // when the assembly uses it.
    let p = unsafe { addr_of_mut!(LOCALS[cpu]) };
    let l = unsafe { &mut *p };
    let tss = l.tss.as_ptr() as u64;
    l.top = l.stack.as_slice().as_ptr_range().end as u64;
    let emergency = l.emergency.as_slice().as_ptr_range().end as u64;
    l.tss[4..12].copy_from_slice(&l.top.to_le_bytes());
    l.tss[36..44].copy_from_slice(&emergency.to_le_bytes());
    l.tss[102..].copy_from_slice(&104u16.to_le_bytes());
    l.gdt = [
        0,
        0,
        0x00af9b000000ffff,
        0x00cf93000000ffff,
        0,
        0x00cff3000000ffff,
        0x00affb000000ffff,
        103 | (tss & 0xffffff) << 16 | 0x8900 << 32 | ((tss >> 24) & 0xff) << 56,
        tss >> 32,
    ];
    for (n, gate) in l.idt.iter_mut().enumerate() {
        let ptr = exception_gates as *const () as u128 + 16 * n as u128;
        let flags = if n == 3 || n == 4 { 0xeeu128 } else { 0x8e };
        let ist = u128::from(n == 8);
        *gate = (ptr & 0xffff) | (0x10 << 16) | (ist << 32) | (flags << 40) | ((ptr >> 16) << 48);
    }
    let gdtr = Descriptor {
        limit: (size_of_val(&l.gdt) - 1) as u16,
        base: l.gdt.as_ptr() as u64,
    };
    let idtr = Descriptor {
        limit: (size_of_val(&l.idt) - 1) as u16,
        base: l.idt.as_ptr() as u64,
    };
    // SAFETY: GDT, IDT and 64-bit TSS remain mapped supervisor-only
    // in all roots. Current selectors are identical to the bootstrap GDT.
    unsafe {
        asm!("lgdt [{}]","lidt [{}]","ltr ax",in(reg)&gdtr,in(reg)&idtr,in("ax")0x38u16,options(nostack))
    }
    set_msr(GS, p as u64);
    set_msr(0xc000_0081, (0x23 << 48) | (0x10 << 32));
    set_msr(0xc000_0082, syscall_entry as *const () as u64);
    set_msr(0xc000_0084, 0x0004_7700);
}

pub(super) unsafe fn init(cpu: usize) -> Tick {
    // SAFETY: caller runs once on this masked processor.
    unsafe { descriptors(cpu) };
    if cpu == 0 {
        outb(0x21, 0xff);
        outb(0xa1, 0xff);
    }
    assert_eq!(msr(0x1b) & 0xffff_fc00, APIC as u64 | 0x800);
    assert_eq!((local(0x20) >> 24) as usize, cpu);
    write(0xf0, 0x1ff);
    write(0x80, 0);
    for reg in [0x320, 0x350, 0x360, 0x370] {
        write(reg, 0x10000);
    }
    write(0x3e0, 3);
    if cpu == 0 {
        calibrate();
    }
    write(0x320, 32);
    let mut timer = Tick(());
    timer.arm_quantum();
    timer
}

pub(super) unsafe fn run(regs: &mut Registers) -> bool {
    // Condition codes, TF, DF, RF, AC and ID only. Force IF and bit 1.
    regs.pstate = (regs.pstate & 0x25_0dd5) | 0x202;
    let canonical = |v: usize| ((v << 16) as isize >> 16) as usize == v;
    if !canonical(regs.pc) || !canonical(regs.sp) {
        regs.esr = 13;
        regs.x[16] = 0;
        return false;
    }
    assert!(canonical(regs.tls) && canonical(regs.x[15]));
    set_msr(FS, regs.tls as u64);
    set_msr(ALT_GS, regs.x[15] as u64);
    loop {
        // SAFETY: unique context, private CR3, matching local stack, IDT and
        // MSRs. Traps restore the kernel GS and stack with interrupts masked.
        unsafe { enter_user(regs) };
        if regs.esr != WAKE {
            break;
        }
        // The worker noticed a post before it halted. A delayed IPI is
        // neither the end of its quantum nor a userspace event.
        write(0xb0, 0);
    }
    regs.tls = msr(FS) as usize;
    regs.x[15] = msr(ALT_GS) as usize;
    matches!(regs.esr, 32 | 255)
}
