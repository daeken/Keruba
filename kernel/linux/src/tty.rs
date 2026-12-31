//! Fixed-buffer serial line discipline. No blocking or clock lives here.
/// Linux device identity for the platform's first serial port.
#[cfg(keruba_x86)]
pub const SERIAL: (u32, u32) = (4, 64);
#[cfg(not(keruba_x86))]
pub const SERIAL: (u32, u32) = (204, 64);

// The canonical record includes its delimiter. Limit a single unfinished
// line, but never truncate the next record behind a readable one.
pub(crate) const CAP: usize = 4096;
const END: u8 = 1;
const EOF: u8 = 2;
const IGNCR: u32 = 0x80;
const ICRNL: u32 = 0x100;
const INLCR: u32 = 0x40;
const ISTRIP: u32 = 0x20;
const IXOFF: u32 = 0x1000;
const FLOW_THRESHOLD: usize = 128;
const OPOST: u32 = 1;
const ONLCR: u32 = 4;
const OCRNL: u32 = 8;
const ISIG: u32 = 1;
const ICANON: u32 = 2;
const ECHO: u32 = 8;
const ECHOE: u32 = 0x10;
const ECHOK: u32 = 0x20;
const ECHONL: u32 = 0x40;
const NOFLSH: u32 = 0x80;
const ECHOCTL: u32 = 0x200;
const IEXTEN: u32 = 0x8000;
const VINTR: usize = 0;
const VQUIT: usize = 1;
const VERASE: usize = 2;
const VKILL: usize = 3;
const VEOF: usize = 4;
const VTIME: usize = 5;
const VMIN: usize = 6;
const VSTART: usize = 8;
const VSTOP: usize = 9;
const VSUSP: usize = 10;
const VEOL: usize = 11;
const VWERASE: usize = 14;
const VLNEXT: usize = 15;
const VEOL2: usize = 16;

#[derive(Clone)]
pub struct Tty {
    pub fg: i32,
    pub session: i32,
    pub winsize: [u8; 8],
    settings: [u8; 36],
    // BOTHER retains explicit termios2 speeds across legacy TCSETS.
    speeds: [u32; 2],
    data: [u8; CAP],
    marks: [u8; CAP],
    head: usize,
    len: usize,
    line_len: usize,
    literal: bool,
    resume_byte: Option<u8>,
}
impl Tty {
    /// Initial termios for the directly attached PL011 console, selected
    /// by the 115200n8 console argument. A new PTY retains its own default rate.
    pub fn serial() -> Self {
        const CFLAG: u32 = 0x1002 | 0x30 | 0x80 | 0x400 | 0x800; // B115200 CS8 CREAD HUPCL CLOCAL
        let mut tty = Self::new();
        tty.settings[8..12].copy_from_slice(&CFLAG.to_le_bytes());
        tty
    }
    pub fn new() -> Self {
        let mut settings = [0u8; 36];
        settings[0..4].copy_from_slice(&(ICRNL | 0x400u32).to_le_bytes());
        settings[4..8].copy_from_slice(&(OPOST | ONLCR).to_le_bytes());
        settings[8..12].copy_from_slice(&0xbfu32.to_le_bytes());
        settings[12..16].copy_from_slice(
            &(ISIG | ICANON | ECHO | ECHOE | ECHOK | ECHOCTL | 0x800 | IEXTEN).to_le_bytes(),
        );
        let cc = [
            3, 28, 127, 21, 4, 0, 1, 0, 17, 19, 26, 0, 18, 15, 23, 22, 0, 0, 0,
        ];
        settings[17..36].copy_from_slice(&cc);
        Self {
            fg: 0,
            session: 0,
            winsize: [0; 8],
            settings,
            speeds: [0; 2],
            data: [0; CAP],
            marks: [0; CAP],
            head: 0,
            len: 0,
            line_len: 0,
            literal: false,
            resume_byte: None,
        }
    }
    fn word(&self, p: usize) -> u32 {
        u32::from_le_bytes([
            self.settings[p],
            self.settings[p + 1],
            self.settings[p + 2],
            self.settings[p + 3],
        ])
    }
    fn cc(&self, n: usize) -> u8 {
        self.settings[17 + n]
    }
    fn matches(&self, n: usize, b: u8) -> bool {
        let c = self.cc(n);
        c != 0 && c == b
    }
    fn push(&mut self, b: u8, mark: u8) {
        let i = (self.head + self.len) % CAP;
        self.data[i] = b;
        self.marks[i] = mark;
        self.len += 1;
    }
    fn clear(&mut self) {
        self.head = 0;
        self.len = 0;
        self.line_len = 0;
        self.literal = false;
    }
    fn pop_back_line(&mut self) -> Option<u8> {
        if self.line_len == 0 {
            return None;
        }
        let i = (self.head + self.len - 1) % CAP;
        let b = self.data[i];
        self.len -= 1;
        self.line_len -= 1;
        Some(b)
    }
    fn out_byte(&self, b: u8, emit: &mut impl FnMut(u8)) {
        let flags = self.word(4);
        if flags & OPOST == 0 {
            emit(b);
            return;
        }
        let b = if b == b'\r' && flags & OCRNL != 0 {
            b'\n'
        } else {
            b
        };
        if b == b'\n' && flags & ONLCR != 0 {
            emit(b'\r');
        }
        emit(b);
    }
    fn echo(&self, b: u8, emit: &mut impl FnMut(u8)) {
        let flags = self.word(12);
        if flags & ECHO == 0 && !(flags & ECHONL != 0 && b == b'\n') {
            return;
        }
        if flags & ECHOCTL != 0 && (b < 32 && b != b'\n' && b != b'\t' || b == 127) {
            self.out_byte(b'^', emit);
            self.out_byte(if b == 127 { b'?' } else { b + 64 }, emit);
        } else {
            self.out_byte(b, emit);
        }
    }
    fn erase_echo(&self, b: u8, emit: &mut impl FnMut(u8)) {
        let flags = self.word(12);
        if flags & ECHO == 0 {
            return;
        }
        if flags & ECHOE == 0 {
            self.echo(self.cc(VERASE), emit);
            return;
        }
        let width = if flags & ECHOCTL != 0 && (b < 32 && b != b'\t' || b == 127) {
            2
        } else {
            1
        };
        for _ in 0..width {
            for c in [8, b' ', 8] {
                self.out_byte(c, emit);
            }
        }
    }
    /// The next serial byte is unknown until we dequeue it from the UART.
    /// With one slot left, give the reader a turn if a complete line is
    /// queued. Otherwise only an overlong, unfinished line can fill the
    /// canonical queue and we must keep looking for its delimiter.
    pub fn can_receive(&self) -> bool {
        !self.full()
            && (self.len != CAP - 1 || self.word(12) & ICANON == 0 || self.line_len == self.len)
    }

    /// PL011 input flow control. A single unfinished canonical line must
    /// still be able to receive its delimiter, even if the buffer is full
    /// of data. A PTY uses direct backpressure instead of serial bytes.
    pub fn throttle_serial(&mut self) -> Option<u8> {
        let stop = self.cc(VSTOP);
        let start = self.cc(VSTART);
        if self.word(0) & IXOFF != 0
            && self.resume_byte.is_none()
            && stop != 0
            && start != 0
            && CAP - self.len < FLOW_THRESHOLD
            && self.len != self.line_len
        {
            self.resume_byte = Some(start);
            return Some(stop);
        }
        None
    }
    /// Use the character paired with the original stop even if termios
    /// changed. In canonical mode only completed records are drainable.
    pub fn resume_serial(&mut self) -> Option<u8> {
        if self.word(0) & IXOFF == 0 || self.len - self.line_len <= FLOW_THRESHOLD {
            self.resume_byte.take()
        } else {
            None
        }
    }
    /// At most one full line can be erased by one control character. A
    /// two-column control echo can generate two backspace-space-backspace
    /// sequences per byte. Other input (including raw mode) needs less.
    pub(crate) fn max_echo(&self) -> usize {
        (self.line_len * 6).max(4)
    }
    /// A PTY can inspect the next byte before committing. At the limit of
    /// one unfinished record, process edits, signals and its delimiter and
    /// discard excess data exactly as for serial. Backpressure is required
    /// when an earlier record can still be read.
    pub fn can_input(&self, mut b: u8) -> bool {
        if self.can_receive() {
            return true;
        }
        let input = self.word(0);
        let local = self.word(12);
        if input & ISTRIP != 0 {
            b &= 0x7f;
        }
        if b == b'\r' {
            if input & IGNCR != 0 {
                return true;
            }
            if input & ICRNL != 0 {
                b = b'\n';
            }
        } else if b == b'\n' && input & INLCR != 0 {
            b = b'\r';
        }
        let literal = self.literal;
        if !literal
            && local & ISIG != 0
            && (self.matches(VINTR, b) || self.matches(VQUIT, b) || self.matches(VSUSP, b))
        {
            return true;
        }
        if local & ICANON != 0 {
            if !literal
                && (self.matches(VERASE, b)
                    || self.matches(VKILL, b)
                    || (local & IEXTEN != 0
                        && (self.matches(VLNEXT, b) || self.matches(VWERASE, b))))
            {
                return true;
            }
            if !literal && self.matches(VEOF, b) {
                return self.line_len != 0 || !self.full();
            }
            if self.full() {
                return false;
            }
            let end = !literal
                && (b == b'\n'
                    || self.matches(VEOL, b)
                    || (local & IEXTEN != 0 && self.matches(VEOL2, b)));
            return end || self.len != CAP - 1 || self.line_len == 0;
        }
        !self.full()
    }
    /// Process one received byte. Signal numbers are returned to the caller,
    /// which delivers them to `fg`. Check `can_receive` before dequeuing
    /// from a UART, or `can_input` for a known byte on a PTY.
    pub fn input(&mut self, mut b: u8, mut emit: impl FnMut(u8)) -> Option<u8> {
        let iflags = self.word(0);
        let local = self.word(12);
        if iflags & ISTRIP != 0 {
            b &= 0x7f;
        }
        if b == b'\r' {
            if iflags & IGNCR != 0 {
                return None;
            }
            if iflags & ICRNL != 0 {
                b = b'\n';
            }
        } else if b == b'\n' && iflags & INLCR != 0 {
            b = b'\r';
        }
        let literal = self.literal;
        self.literal = false;
        if !literal && local & ISIG != 0 {
            let signal = if self.matches(VINTR, b) {
                2
            } else if self.matches(VQUIT, b) {
                3
            } else if self.matches(VSUSP, b) {
                20
            } else {
                0
            };
            if signal != 0 {
                if local & NOFLSH == 0 {
                    self.clear();
                }
                self.echo(b, &mut emit);
                return Some(signal);
            }
        }
        if local & ICANON != 0 {
            if !literal && local & IEXTEN != 0 && self.matches(VLNEXT, b) {
                self.literal = true;
                if local & ECHO != 0 && local & ECHOCTL != 0 {
                    self.out_byte(b'^', &mut emit);
                    self.out_byte(8, &mut emit);
                }
                return None;
            }
            if !literal && local & IEXTEN != 0 && self.matches(VWERASE, b) {
                let mut skipping_space = true;
                while self.line_len > 0 {
                    let i = (self.head + self.len - 1) % CAP;
                    let space = self.data[i] == b' ' || self.data[i] == b'\t';
                    if !space {
                        skipping_space = false;
                    } else if !skipping_space {
                        break;
                    }
                    if let Some(old) = self.pop_back_line() {
                        self.erase_echo(old, &mut emit);
                    }
                }
                return None;
            }
            if !literal && self.matches(VERASE, b) {
                if let Some(old) = self.pop_back_line() {
                    self.erase_echo(old, &mut emit);
                }
                return None;
            }
            if !literal && self.matches(VKILL, b) {
                while let Some(old) = self.pop_back_line() {
                    if local & 0x800 != 0 {
                        self.erase_echo(old, &mut emit);
                    }
                }
                if local & 0x800 == 0 {
                    self.echo(b, &mut emit);
                    if local & ECHOK != 0 {
                        self.out_byte(b'\n', &mut emit);
                    }
                }
                return None;
            }
            if !literal && self.matches(VEOF, b) {
                if self.line_len == 0 {
                    if !self.full() {
                        self.push(0, END | EOF);
                    }
                } else {
                    let i = (self.head + self.len - 1) % CAP;
                    self.marks[i] |= END;
                    self.line_len = 0;
                }
                return None;
            }
            if self.full() {
                return None;
            }
            let end = !literal
                && (b == b'\n'
                    || self.matches(VEOL, b)
                    || (local & IEXTEN != 0 && self.matches(VEOL2, b)));
            // Preserve a slot for the line delimiter when a single edited line
            // fills the queue, so canonical input cannot deadlock forever.
            if !end && self.len == CAP - 1 && self.line_len != 0 {
                return None;
            }
            self.push(b, if end { END } else { 0 });
            self.line_len += 1;
            if end {
                self.line_len = 0;
            }
            self.echo(b, &mut emit);
        } else {
            if self.full() {
                return None;
            }
            self.push(b, 0);
            self.echo(b, &mut emit);
        }
        None
    }
    pub fn output(&self, bytes: &[u8], mut emit: impl FnMut(u8)) {
        for &b in bytes {
            self.out_byte(b, &mut emit);
        }
    }
    pub fn read(&mut self, out: &mut [u8]) -> Option<usize> {
        if out.is_empty() {
            return Some(0);
        }
        let canonical = self.word(12) & ICANON != 0;
        if canonical {
            if !self.readable() {
                return None;
            }
        } else {
            let min = usize::from(self.cc(VMIN)).min(out.len());
            if self.len < min {
                return None;
            }
            if self.len == 0 {
                return if self.cc(VTIME) == 0 { Some(0) } else { None };
            }
        }
        let mut n = 0;
        while self.len > 0 && n < out.len() {
            let i = self.head;
            let mark = self.marks[i];
            let b = self.data[i];
            self.head = (self.head + 1) % CAP;
            self.len -= 1;
            if mark & EOF == 0 {
                out[n] = b;
                n += 1;
            }
            if canonical && mark & END != 0 {
                break;
            }
        }
        Some(n)
    }
    pub fn readable(&self) -> bool {
        if self.word(12) & ICANON != 0 {
            (0..self.len).any(|n| self.marks[(self.head + n) % CAP] & END != 0)
        } else {
            self.len > 0 && self.len >= usize::from(self.cc(VMIN)).max(1)
        }
    }
    /// Bytes presently available to read, excluding zero-length EOF markers.
    /// Canonical mode excludes the incomplete trailing line.
    pub fn queued(&self) -> usize {
        let canonical = self.word(12) & ICANON != 0;
        let mut bytes = 0;
        let mut completed = 0;
        for n in 0..self.len {
            let mark = self.marks[(self.head + n) % CAP];
            if mark & EOF == 0 {
                bytes += 1;
            }
            if mark & END != 0 {
                completed = bytes;
            }
        }
        if canonical { completed } else { bytes }
    }
    pub fn full(&self) -> bool {
        self.len == CAP
    }
    pub fn termios(&self) -> [u8; 36] {
        self.settings
    }
    /// The asm-generic termios2 layout appends numeric input/output rates.
    /// Conventional speeds come from c_cflag. A zero input code follows
    /// the output speed. The serial backend is virtual and has no divider.
    pub fn termios2(&self) -> [u8; 44] {
        const MASK: u32 = 0x100f;
        fn baud(code: u32, explicit: u32) -> u32 {
            const STANDARD: [u32; 16] = [
                0, 50, 75, 110, 134, 150, 200, 300, 600, 1200, 1800, 2400, 4800, 9600, 19200, 38400,
            ];
            const EXTENDED: [u32; 15] = [
                57600, 115200, 230400, 460800, 500000, 576000, 921600, 1000000, 1152000, 1500000,
                2000000, 2500000, 3000000, 3500000, 4000000,
            ];
            match code {
                0x1000 => explicit,
                0x1001..=0x100f => EXTENDED[(code - 0x1001) as usize],
                _ => STANDARD[code as usize],
            }
        }
        let flags = self.word(8);
        let output = baud(flags & MASK, self.speeds[1]);
        let input = match (flags >> 16) & MASK {
            0 => output,
            code => baud(code, self.speeds[0]),
        };
        let mut bytes = [0; 44];
        bytes[..36].copy_from_slice(&self.settings);
        bytes[36..40].copy_from_slice(&input.to_le_bytes());
        bytes[40..].copy_from_slice(&output.to_le_bytes());
        bytes
    }
    pub fn set_termios2(&mut self, bytes: [u8; 44], flush: bool) {
        self.speeds = [
            u32::from_le_bytes(bytes[36..40].try_into().unwrap()),
            u32::from_le_bytes(bytes[40..].try_into().unwrap()),
        ];
        self.set_termios(bytes[..36].try_into().unwrap(), flush);
    }
    pub fn set_termios(&mut self, bytes: [u8; 36], flush: bool) {
        let was_canonical = self.word(12) & ICANON != 0;
        self.settings = bytes;
        if flush {
            self.clear();
        } else if was_canonical && self.word(12) & ICANON == 0 {
            // Canonical EOF markers are not bytes in raw input.
            let mut kept = 0;
            for n in 0..self.len {
                let i = (self.head + n) % CAP;
                if self.marks[i] & EOF == 0 {
                    let dest = (self.head + kept) % CAP;
                    self.data[dest] = self.data[i];
                    self.marks[dest] = 0;
                    kept += 1;
                }
            }
            self.len = kept;
            self.line_len = 0;
            self.literal = false;
        } else if !was_canonical && self.word(12) & ICANON != 0 && self.len != 0 {
            // Buffered raw input is made readable at the transition.
            let i = (self.head + self.len - 1) % CAP;
            self.marks[i] |= END;
            self.line_len = 0;
        }
    }
}

impl Default for Tty {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn termios2_round_trips_standard_and_explicit_rates() {
        let mut tty = Tty::serial();
        let mut settings = tty.termios2();
        assert_eq!(&settings[..36], &tty.termios());
        assert_eq!(&settings[36..40], &115200u32.to_le_bytes());
        assert_eq!(&settings[40..], &115200u32.to_le_bytes());
        assert_eq!(&Tty::new().termios2()[40..], &38400u32.to_le_bytes());
        settings[8..12].copy_from_slice(&0x1000_1000u32.to_le_bytes());
        settings[36..40].copy_from_slice(&33333u32.to_le_bytes());
        settings[40..].copy_from_slice(&44444u32.to_le_bytes());
        tty.set_termios2(settings, false);
        assert_eq!(tty.termios2(), settings);
        let mut old = tty.termios();
        old[8..12].copy_from_slice(&0x000d_1000u32.to_le_bytes());
        tty.set_termios(old, false);
        assert_eq!(&tty.termios2()[36..40], &9600u32.to_le_bytes());
        assert_eq!(&tty.termios2()[40..], &44444u32.to_le_bytes());
        old[8..12].copy_from_slice(&0x100fu32.to_le_bytes());
        tty.set_termios(old, false);
        assert_eq!(&tty.termios2()[36..40], &4000000u32.to_le_bytes());
    }
    #[test]
    fn serial_flow_waits_for_a_complete_record_and_resumes_once() {
        let mut tty = Tty::serial();
        let mut settings = tty.termios();
        settings[..4].copy_from_slice(&IXOFF.to_le_bytes());
        settings[17 + VSTOP] = 9;
        settings[17 + VSTART] = 7;
        tty.set_termios(settings, false);
        for _ in 0..CAP - 1 {
            tty.input(b'a', |_| {});
            assert_eq!(tty.throttle_serial(), None);
        }
        tty.input(b'\n', |_| {});
        assert_eq!(tty.throttle_serial(), Some(9));
        assert_eq!(tty.throttle_serial(), None);
        let mut out = [0; CAP - 129];
        assert_eq!(tty.read(&mut out), Some(CAP - 129));
        assert_eq!(tty.resume_serial(), None);
        assert_eq!(tty.read(&mut out[..1]), Some(1));
        assert_eq!(tty.resume_serial(), Some(7));
        assert_eq!(tty.resume_serial(), None);
    }

    #[test]
    fn serial_flow_honors_ixoff_and_flushes() {
        let mut tty = Tty::serial();
        for _ in 0..CAP - 128 {
            tty.input(b'\n', |_| {});
        }
        let mut settings = tty.termios();
        settings[..4].copy_from_slice(&IXOFF.to_le_bytes());
        tty.set_termios(settings, false);
        assert_eq!(tty.throttle_serial(), None);
        tty.input(b'\n', |_| {});
        assert_eq!(tty.throttle_serial(), Some(19));
        tty.set_termios(Tty::serial().termios(), false);
        assert_eq!(tty.resume_serial(), Some(17));
        assert_eq!(tty.throttle_serial(), None);
        tty.set_termios(settings, false);
        assert_eq!(tty.throttle_serial(), Some(19));
        tty.set_termios(settings, true);
        assert_eq!(tty.resume_serial(), Some(17));
    }
    #[test]
    fn canonical_edit_echo_and_partial_reads() {
        let mut t = Tty::new();
        let mut echo = Vec::new();
        for b in b"ab\x7fc\r" {
            assert_eq!(t.input(*b, |v| echo.push(v)), None);
        }
        assert_eq!(echo, b"ab\x08 \x08c\r\n");
        assert!(t.readable());
        let mut out = [0; 2];
        assert_eq!(t.read(&mut out), Some(2));
        assert_eq!(&out, b"ac");
        assert_eq!(t.read(&mut out), Some(1));
        assert_eq!(out[0], b'\n');
        assert_eq!(t.read(&mut out), None);
    }
    #[test]
    fn eof_and_signal() {
        let mut t = Tty::new();
        let mut echo = Vec::new();
        let mut out = [0; 8];
        t.input(4, |b| echo.push(b));
        assert_eq!(t.read(&mut out), Some(0));
        t.input(b'a', |b| echo.push(b));
        t.input(4, |b| echo.push(b));
        assert_eq!(t.read(&mut out), Some(1));
        assert_eq!(out[0], b'a');
        t.input(b'x', |b| echo.push(b));
        assert_eq!(t.input(3, |b| echo.push(b)), Some(2));
        assert!(!t.readable());
        t.input(b'\n', |b| echo.push(b));
        assert_eq!(t.read(&mut out), Some(1));
        assert_eq!(out[0], b'\n');
    }
    #[test]
    fn raw_mode_and_translations() {
        let mut t = Tty::new();
        let mut cfg = t.termios();
        cfg[0..4].copy_from_slice(&0u32.to_le_bytes());
        cfg[4..8].copy_from_slice(&0u32.to_le_bytes());
        cfg[12..16].copy_from_slice(&0u32.to_le_bytes());
        cfg[17 + VMIN] = 2;
        cfg[17 + VTIME] = 0;
        t.set_termios(cfg, true);
        let mut echo = Vec::new();
        let mut out = [0; 8];
        t.input(b'\r', |b| echo.push(b));
        assert_eq!(t.read(&mut out), None);
        t.input(3, |b| echo.push(b));
        assert_eq!(t.read(&mut out), Some(2));
        assert_eq!(&out[..2], b"\r\x03");
        assert!(echo.is_empty());
        t.output(b"a\n", |b| echo.push(b));
        assert_eq!(echo, b"a\n");
        cfg[17 + VMIN] = 0;
        t.set_termios(cfg, true);
        assert_eq!(t.read(&mut out), Some(0));
    }
    #[test]
    fn serial_bursts_preserve_partial_lines_across_wraps() {
        let mut t = Tty::serial();
        let bytes = b"0123456789abcdef\n".repeat(CAP / 4);
        let mut rest = &bytes[..];
        let mut received = Vec::new();
        while !rest.is_empty() || t.readable() {
            while !rest.is_empty() && t.can_receive() {
                t.input(rest[0], |_| {});
                rest = &rest[1..];
            }
            let mut part = [0; 13];
            let n = t.read(&mut part).expect("blocked UART must have a reader");
            received.extend_from_slice(&part[..n]);
        }
        assert_eq!(bytes, received);
    }
    #[test]
    fn capacity_preserves_delimiter_and_flush() {
        let mut t = Tty::new();
        for _ in 0..CAP + 8 {
            assert!(t.can_receive());
            t.input(b'x', |_| {});
        }
        assert!(!t.full());
        t.input(b'\n', |_| {});
        assert!(t.full());
        assert!(t.readable());
        let mut out = [0; CAP];
        assert_eq!(t.read(&mut out), Some(CAP));
        assert_eq!(out[CAP - 1], b'\n');
        t.input(b'a', |_| {});
        let cfg = t.termios();
        t.set_termios(cfg, true);
        assert!(!t.readable());
    }
    #[test]
    fn word_erase_and_literal_signal_character() {
        let mut t = Tty::new();
        let mut out = [0; 32];
        for &b in b"one two\x17\x16\x03\n" {
            assert_eq!(t.input(b, |_| {}), None);
        }
        let n = t.read(&mut out).unwrap();
        assert_eq!(&out[..n], b"one \x03\n");
    }
    #[test]
    fn mode_changes_preserve_buffered_input() {
        let mut t = Tty::new();
        let canonical = t.termios();
        let mut raw = canonical;
        raw[12..16].copy_from_slice(&0u32.to_le_bytes());
        t.input(b'a', |_| {});
        t.set_termios(raw, false);
        let mut out = [0; 8];
        assert_eq!(t.read(&mut out), Some(1));
        assert_eq!(out[0], b'a');
        t.input(b'b', |_| {});
        t.set_termios(canonical, false);
        assert!(t.readable());
        assert_eq!(t.read(&mut out), Some(1));
        assert_eq!(out[0], b'b');
    }
    #[test]
    fn overlong_single_line_still_accepts_delimiter_and_edits() {
        let mut t = Tty::new();
        for _ in 0..CAP - 1 {
            assert!(t.can_input(b'x'));
            t.input(b'x', |_| {});
        }
        assert!(t.can_input(b'y'));
        t.input(b'y', |_| panic!("truncated character was echoed"));
        assert_eq!(t.line_len, CAP - 1);
        assert!(t.can_input(b'\n'));
        assert!(t.can_input(127));
        t.input(127, |_| {});
        assert!(t.can_input(b'x'));
        t.input(b'x', |_| {});
        t.input(b'\n', |_| {});
        assert!(!t.can_input(b'x'));
        assert!(t.can_input(3));
    }
    #[test]
    fn queued_counts_completed_lines_and_not_eof() {
        let mut t = Tty::new();
        for &b in b"abc\nxy\npartial" {
            t.input(b, |_| {});
        }
        assert_eq!(t.queued(), 7);
        let mut out = [0; 4];
        assert_eq!(t.read(&mut out), Some(4));
        assert_eq!(t.queued(), 3);
        let mut raw = t.termios();
        raw[12..16].copy_from_slice(&0u32.to_le_bytes());
        t.set_termios(raw, false);
        assert_eq!(t.queued(), 10);
        t.set_termios(raw, true);
        assert_eq!(t.queued(), 0);
    }
}

#[cfg(test)]
#[test]
fn console_and_pty_use_separate_rates() {
    assert_eq!(Tty::serial().word(8), 0x1cb2);
    assert_eq!(Tty::new().word(8), 0xbf);
}
