//! Explicit real-artifact structural witness for the frozen M3 fixture.
//!
//! The Python wrapper owns custody and digest admission: it opens the supplied
//! path once, requires exactly 400 bytes then EOF, checks the pinned full-file
//! and copied-prefix SHA-256 values on that same snapshot, and pipes those exact
//! bytes here. This harness receives no path, digest or plan from the caller; it
//! reads at most 401 stdin bytes, requires exactly 400, re-inspects the same
//! bytes, and compares the plan and a two-page model against independent
//! literals copied from the reviewed design. The stack page is built from the
//! plan's own recipe fields and printed as hex, so the wrapper can bind it to
//! the pinned recipe digests without this harness owning a hash primitive.

#![forbid(unsafe_code)]

use std::io::Read;
use std::process::ExitCode;

use m3_fixture_plan::{Extent, Plan, inspect};
#[path = "witness/session.rs"]
mod session;

const FIXTURE_LEN: usize = 400;
const PAGE_LEN: usize = 4096;
const COPY_LEN: usize = 0xbb;
const STACK_SP: usize = 0xf70;
const SUFFIX_LEN: usize = 0x90;
const STACK_WORDS: [u64; 16] = [
    1, 0x402ff0, 0, 0, 3, 0x400040, 4, 0x38, 5, 1, 6, 0x1000, 9, 0x400078, 0, 0,
];

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("witness: FAIL: {message}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), String> {
    let data = read_snapshot()?;
    let plan = inspect(&data)
        .map_err(|reason| format!("inspection rejected the admitted snapshot: {reason:?}"))?;
    check_plan(&plan)?;
    check_raw_elf(&data)?;
    let (rx, stack) = page_model(&plan, &data)?;
    check_page_model(&plan, &data, &rx, &stack)?;
    check_referents(&rx, &stack)?;
    check_session(rx)?;
    println!("witness: structural plan matches literal geometry");
    println!("witness: page model matches frozen prefix and zero recipe");
    println!("witness: argv0, AT_PHDR and AT_ENTRY referents verified");
    // Emitted so the Python wrapper can bind the generated stack page to the
    // pinned recipe digests without this harness owning a hash primitive.
    println!("witness: stack-page-hex {}", to_hex(&stack));
    println!("witness: ok");
    Ok(())
}

fn read_snapshot() -> Result<Vec<u8>, String> {
    let stdin = std::io::stdin();
    let locked = stdin.lock();
    let mut data = Vec::with_capacity(FIXTURE_LEN + 1);
    locked
        .take(401)
        .read_to_end(&mut data)
        .map_err(|error| format!("cannot read the piped snapshot: {error}"))?;
    if data.len() != FIXTURE_LEN {
        return Err(format!(
            "expected exactly {FIXTURE_LEN} piped bytes followed by EOF, read {}",
            data.len()
        ));
    }
    Ok(data)
}

fn ensure(condition: bool, message: impl Into<String>) -> Result<(), String> {
    if condition {
        Ok(())
    } else {
        Err(message.into())
    }
}

fn le_u16(bytes: &[u8], off: usize) -> Result<u16, String> {
    let word: [u8; 2] = bytes
        .get(off..off + 2)
        .ok_or_else(|| format!("snapshot too short for u16 at {off:#x}"))?
        .try_into()
        .map_err(|_| format!("short u16 slice at {off:#x}"))?;
    Ok(u16::from_le_bytes(word))
}

fn le_u32(bytes: &[u8], off: usize) -> Result<u32, String> {
    let word: [u8; 4] = bytes
        .get(off..off + 4)
        .ok_or_else(|| format!("snapshot too short for u32 at {off:#x}"))?
        .try_into()
        .map_err(|_| format!("short u32 slice at {off:#x}"))?;
    Ok(u32::from_le_bytes(word))
}

fn le_u64(bytes: &[u8], off: usize) -> Result<u64, String> {
    let word: [u8; 8] = bytes
        .get(off..off + 8)
        .ok_or_else(|| format!("snapshot too short for u64 at {off:#x}"))?
        .try_into()
        .map_err(|_| format!("short u64 slice at {off:#x}"))?;
    Ok(u64::from_le_bytes(word))
}

macro_rules! same {
    ($got:expr, $want:expr, $label:literal) => {
        if $got != $want {
            return Err(format!("{}: got {:?}, want {:?}", $label, $got, $want));
        }
    };
}

fn check_plan(plan: &Plan) -> Result<(), String> {
    same!(plan.entry, 0x400078, "entry");
    same!(
        plan.entry_span,
        Extent::new(0x400078, 0x40007c),
        "entry span"
    );
    same!(plan.rx_page, Extent::new(0x400000, 0x401000), "RX page");
    same!(plan.copy_file, Extent::new(0, 0xbb), "copy file");
    same!(plan.copy_page_offset, 0, "copy page offset");
    same!(
        plan.initialized,
        Extent::new(0x400000, 0x4000bb),
        "initialized"
    );
    same!(
        plan.declared_load,
        Extent::new(0x400000, 0x4000bb),
        "declared load"
    );
    same!(
        plan.declared_zero,
        Extent::new(0x4000bb, 0x4000bb),
        "declared zero fill"
    );
    same!(plan.rx_zero, Extent::new(0x4000bb, 0x401000), "RX zero");
    same!(plan.rx_zero.len(), Some(3909), "RX zero length");
    same!(plan.ehdr_va, Extent::new(0x400000, 0x400040), "EHDR VA");
    same!(plan.phdr_va, Extent::new(0x400040, 0x400078), "PHDR VA");
    same!(plan.phdr_entsize, 56, "PHDR entry size");
    same!(plan.phdr_count, 1, "PHDR count");
    same!(plan.guard, Extent::new(0x401000, 0x402000), "guard");
    same!(
        plan.stack_page,
        Extent::new(0x402000, 0x403000),
        "stack page"
    );
    same!(plan.stack_sp, 0x402f70, "stack pointer");
    same!(
        plan.stack_zero,
        Extent::new(0x402000, 0x402f70),
        "stack zero"
    );
    same!(
        plan.stack_suffix,
        Extent::new(0x402f70, 0x403000),
        "stack suffix"
    );
    same!(plan.stack_suffix.len(), Some(0x90), "stack suffix length");
    same!(plan.argv0, Extent::new(0x402ff0, 0x402ff9), "argv0 span");
    same!(plan.stack_string, *b"/fixture\0", "argv0 bytes");
    same!(plan.stack_words, STACK_WORDS, "stack word vector");
    Ok(())
}

fn check_raw_elf(data: &[u8]) -> Result<(), String> {
    ensure(data.len() == FIXTURE_LEN, "snapshot length is not 400")?;
    ensure(
        data[..16]
            == [
                0x7f, 0x45, 0x4c, 0x46, 0x02, 0x01, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
                0x00, 0x00,
            ],
        "e_ident literal mismatch",
    )?;
    ensure(le_u16(data, 16)? == 2, "e_type is not ET_EXEC")?;
    ensure(le_u16(data, 18)? == 183, "e_machine is not EM_AARCH64")?;
    ensure(le_u32(data, 20)? == 1, "e_version is not 1")?;
    ensure(le_u64(data, 24)? == 0x400078, "e_entry literal mismatch")?;
    ensure(le_u64(data, 32)? == 0x40, "e_phoff literal mismatch")?;
    ensure(le_u16(data, 52)? == 64, "e_ehsize literal mismatch")?;
    ensure(le_u16(data, 54)? == 56, "e_phentsize literal mismatch")?;
    ensure(le_u16(data, 56)? == 1, "e_phnum literal mismatch")?;
    ensure(le_u32(data, 0x40)? == 1, "p_type is not PT_LOAD")?;
    ensure(le_u32(data, 0x44)? == 5, "p_flags literal mismatch")?;
    ensure(le_u64(data, 0x48)? == 0, "p_offset literal mismatch")?;
    ensure(le_u64(data, 0x50)? == 0x400000, "p_vaddr literal mismatch")?;
    ensure(
        le_u64(data, 0x58)? == 0x400000,
        "p_paddr observation changed",
    )?;
    ensure(le_u64(data, 0x60)? == 0xbb, "p_filesz literal mismatch")?;
    ensure(le_u64(data, 0x68)? == 0xbb, "p_memsz literal mismatch")?;
    ensure(le_u64(data, 0x70)? == 0x10000, "p_align literal mismatch")?;
    ensure(
        data[0x78..0x7c] == [0x20, 0x00, 0x80, 0xd2],
        "entry instruction literal mismatch",
    )?;
    ensure(
        data[0xb0..0xbb] == b"KERUBA M3\0\n"[..],
        "payload literal mismatch",
    )?;
    Ok(())
}

fn stack_suffix() -> [u8; SUFFIX_LEN] {
    let mut suffix = [0u8; SUFFIX_LEN];
    for (index, word) in STACK_WORDS.iter().enumerate() {
        let start = index * 8;
        suffix[start..start + 8].copy_from_slice(&word.to_le_bytes());
    }
    suffix[0x80..0x89].copy_from_slice(b"/fixture\0");
    suffix
}

/// Build the two prospective pages from the *plan's own* recipe fields, so the
/// emitted bytes are what the plan describes rather than a restatement of the
/// reviewed literals (which `check_plan` has already compared one by one).
fn page_model(plan: &Plan, data: &[u8]) -> Result<([u8; PAGE_LEN], [u8; PAGE_LEN]), String> {
    let copy_len = usize::try_from(plan.copy_file.len().ok_or("plan copy length overflows")?)
        .map_err(|_| "plan copy length does not fit the host")?;
    let source = data
        .get(..copy_len)
        .ok_or("snapshot is shorter than the planned copy")?;
    let mut rx = [0u8; PAGE_LEN];
    rx.get_mut(..copy_len)
        .ok_or("planned copy overruns the RX page")?
        .copy_from_slice(source);

    let mut stack = [0u8; PAGE_LEN];
    let sp = usize::try_from(
        plan.stack_sp
            .checked_sub(plan.stack_page.lo)
            .ok_or("stack pointer lies below its page")?,
    )
    .map_err(|_| "stack pointer offset does not fit the host")?;
    for (index, word) in plan.stack_words.iter().enumerate() {
        let at = sp + index * 8;
        stack
            .get_mut(at..at + 8)
            .ok_or("planned stack word overruns the page")?
            .copy_from_slice(&word.to_le_bytes());
    }
    let string_at = usize::try_from(
        plan.argv0
            .lo
            .checked_sub(plan.stack_page.lo)
            .ok_or("argv[0] lies below its page")?,
    )
    .map_err(|_| "argv[0] offset does not fit the host")?;
    stack
        .get_mut(string_at..string_at + plan.stack_string.len())
        .ok_or("planned argv[0] overruns the page")?
        .copy_from_slice(&plan.stack_string);
    Ok((rx, stack))
}

fn to_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut text = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        text.push(HEX[usize::from(byte >> 4)] as char);
        text.push(HEX[usize::from(byte & 0xf)] as char);
    }
    text
}

fn check_page_model(
    plan: &Plan,
    data: &[u8],
    rx: &[u8; PAGE_LEN],
    stack: &[u8; PAGE_LEN],
) -> Result<(), String> {
    ensure(
        plan.declared_zero.len() == Some(0),
        "unexpected declared BSS",
    )?;
    ensure(
        rx[..COPY_LEN] == data[..COPY_LEN],
        "copied prefix differs from the frozen snapshot",
    )?;
    ensure(
        rx[COPY_LEN..].iter().all(|&byte| byte == 0),
        "RX page slack is not zero after the copy",
    )?;
    ensure(
        stack[..STACK_SP].iter().all(|&byte| byte == 0),
        "stack page prefix is not zero",
    )?;
    ensure(
        stack[STACK_SP..] == stack_suffix()[..],
        "stack suffix literal mismatch",
    )?;
    Ok(())
}

/// Drive the modeled write/exit seam over the same RX page the plan builds:
/// `write(1,0x4000b0,11)` must commit the fixture's record and return 11, and
/// `exit(42)` must stop without returning. This checks the host model silently;
/// it adds no harness output and no evidence about a real EL0 execution.
fn check_session(rx: [u8; PAGE_LEN]) -> Result<(), String> {
    let mut session = session::Session::provision(rx);
    // Bind each outcome once: dispatch advances the session, so it must not be
    // re-evaluated inside a comparison.
    let written = session.dispatch(64, 1, 0x4000b0, 11);
    same!(
        written,
        session::Outcome::Returned(11),
        "modeled write result"
    );
    ensure(
        session.committed()[..] == b"KERUBA M3\0\n"[..],
        "modeled stdout record differs",
    )?;
    let stopped = session.dispatch(93, 42, 0, 0);
    same!(stopped, session::Outcome::Exited(42), "modeled exit result");
    let after = session.dispatch(64, 1, 0x4000b0, 11);
    same!(after, session::Outcome::NotLive, "modeled call after stop");
    Ok(())
}

fn check_referents(rx: &[u8; PAGE_LEN], stack: &[u8; PAGE_LEN]) -> Result<(), String> {
    // argv[0] denotes the whole string, including its NUL, in the stack suffix.
    let stack_suffix = Extent::new(0x402f70, 0x403000);
    ensure(
        stack_suffix.contains(Extent::new(0x402ff0, 0x402ff9)),
        "argv0 span is outside the initialized stack suffix",
    )?;
    ensure(
        stack[0xff0..0xff9] == b"/fixture\0"[..],
        "argv0 bytes at its referent differ",
    )?;
    ensure(
        le_u64(stack, STACK_SP + 8)? == 0x402ff0,
        "argv[0] word does not point at the string",
    )?;

    // AT_PHDR denotes the whole 56-byte table in initialized ELF bytes.
    let initialized = Extent::new(0x400000, 0x4000bb);
    ensure(
        initialized.contains(Extent::new(0x400040, 0x400078)),
        "AT_PHDR span is outside initialized ELF bytes",
    )?;
    ensure(
        le_u32(rx, 0x40)? == 1 && le_u32(rx, 0x44)? == 5,
        "AT_PHDR table header fields differ",
    )?;
    ensure(
        le_u64(rx, 0x60)? == 0xbb && le_u64(rx, 0x68)? == 0xbb,
        "AT_PHDR table sizes differ",
    )?;
    ensure(
        le_u64(stack, STACK_SP + 40)? == 0x400040,
        "AT_PHDR word does not point at the table",
    )?;

    // AT_ENTRY denotes the full first instruction in initialized ELF bytes.
    ensure(
        initialized.contains(Extent::new(0x400078, 0x40007c)),
        "AT_ENTRY span is outside initialized ELF bytes",
    )?;
    ensure(
        rx[0x78..0x7c] == [0x20, 0x00, 0x80, 0xd2],
        "AT_ENTRY instruction bytes differ",
    )?;
    ensure(
        le_u64(stack, STACK_SP + 104)? == 0x400078,
        "AT_ENTRY word does not point at the entry",
    )?;
    Ok(())
}
