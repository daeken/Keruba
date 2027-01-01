//! The SPE consumes the TX mailbox and supplies up to three RX bytes.
//! Kernel diagnostics use CRLF. EL0 writes already went through the tty.
use super::{Board, RX, TX, counter, counter_hz, read, write};
use core::fmt;

const FULL: u32 = 1 << 31;

pub struct Uart {
    board: Board,
    tx: usize,
    pending: u32,
    remaining: u8,
}

impl Uart {
    pub(super) fn early(board: Board) -> Self {
        Self {
            board,
            tx: board.devices()[0],
            pending: 0,
            remaining: 0,
        }
    }

    pub(super) fn mapped(board: Board) -> Self {
        Self {
            board,
            tx: TX,
            pending: 0,
            remaining: 0,
        }
    }

    fn ready(&self, drain: bool) -> bool {
        let (status, mask) = match self.board {
            Board::Xavier => (self.tx, FULL),
            Board::Virt if drain => (self.tx + 0x18, 1 << 3),
            Board::Virt => (self.tx + 0x18, 1 << 5),
        };
        let start = counter();
        let limit = counter_hz() / 20;
        while read(status) & mask != 0 {
            if counter().wrapping_sub(start) >= limit {
                return false;
            }
            core::hint::spin_loop();
        }
        true
    }

    pub fn transmit(&self, byte: u8) {
        if self.ready(false) {
            let tag = match self.board {
                Board::Xavier => FULL | (1 << 24),
                Board::Virt => 0,
            };
            write(self.tx, tag | u32::from(byte));
        }
    }

    pub fn sync(&self) {
        self.ready(true);
    }

    pub fn receive(&mut self) -> Option<u8> {
        if self.board == Board::Virt {
            return (read(self.tx + 0x18) & (1 << 4) == 0).then(|| read(self.tx) as u8);
        }
        if self.remaining == 0 {
            let packet = read(RX);
            if packet & FULL == 0 {
                return None;
            }
            self.pending = packet;
            self.remaining = ((packet >> 24) & 3) as u8;
            write(RX, 0);
        }
        self.remaining = self.remaining.checked_sub(1)?;
        let byte = self.pending as u8;
        self.pending >>= 8;
        Some(byte)
    }

    pub fn write_args(&self, args: fmt::Arguments<'_>) {
        let mut output = self;
        let _ = fmt::Write::write_fmt(&mut output, args);
    }

    pub fn write_line(&self, text: &str) {
        self.write_args(format_args!("{text}\n"));
    }
}

impl fmt::Write for &Uart {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        for byte in text.bytes() {
            if byte == b'\n' {
                self.transmit(b'\r');
            }
            self.transmit(byte);
        }
        Ok(())
    }
}
