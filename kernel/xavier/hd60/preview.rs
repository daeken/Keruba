//! Single-channel planar preview. Each registered slot occupies a
//! different part of one physically contiguous, boot-owned allocation.
//! The firmware's audio input gate also needs isolated sink buffers.
use super::{Bus, Card, Command, Error, Mode, Result};

pub const SLOTS: usize = 4;
pub const SLOT_BYTES: usize = 0x466000;
const AUDIO_CHUNK: usize = 8192;
const CHANNELS: usize = 8;
const VIDEO_BYTES: usize = SLOT_BYTES * SLOTS;
pub const DMA_BYTES: usize = VIDEO_BYTES + AUDIO_CHUNK * SLOTS * CHANNELS;

/// Only scan progressive formats whose Y and chroma strides need no
/// unpacking. The file includes exactly one frame and no slot padding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Hd,
    FullHd,
}
impl Format {
    fn for_mode(mode: Mode) -> Result<Self> {
        match (mode.width, mode.height, mode.fps) {
            (1920, 1080, 60) => Ok(Self::FullHd),
            (1280, 720, 60) => Ok(Self::Hd),
            _ => Err(Error::Protocol),
        }
    }
    pub const fn bytes(self) -> usize {
        match self {
            Self::FullHd => 1920 * 1080 * 3 / 2,
            Self::Hd => 1280 * 720 * 3 / 2,
        }
    }
    pub fn header(self) -> &'static [u8] {
        match self {
            Self::FullHd => {
                b"YUV4MPEG2 W1920 H1080 F60:1 Ip A1:1 C420mpeg2 XCOLORRANGE=LIMITED\nFRAME\n"
            }
            Self::Hd => {
                b"YUV4MPEG2 W1280 H720 F60:1 Ip A1:1 C420mpeg2 XCOLORRANGE=LIMITED\nFRAME\n"
            }
        }
    }
}
const _: () = assert!(Format::FullHd.bytes() <= SLOT_BYTES && DMA_BYTES.is_multiple_of(4096));

#[derive(Clone, Copy)]
struct Ring(u32);

impl Ring {
    fn new(addr: usize) -> Result<Self> {
        if addr == 0 || !addr.is_multiple_of(4096) || addr > u32::MAX as usize - (DMA_BYTES - 1) {
            return Err(Error::Address);
        }
        Ok(Self(addr as u32))
    }
    fn descriptors(self, channel: Option<usize>) -> Result<[u32; 10]> {
        let (channel, base, step) = match channel {
            None => (0, 0, SLOT_BYTES),
            Some(i) if i < CHANNELS => (i, VIDEO_BYTES + i * SLOTS * AUDIO_CHUNK, AUDIO_CHUNK),
            _ => return Err(Error::Address),
        };
        let mut packet = [0; 10];
        packet[0] = channel as u32;
        packet[1] = step as u32;
        // All high words are zero. The last low word aliases REPLY.
        for i in 0..SLOTS {
            packet[3 + 2 * i] = self.0 + (base + i * step) as u32;
        }
        Ok(packet)
    }
}

impl<B: Bus> Card<'_, B> {
    /// Prepare the ring and receiver while PCI bus mastering is off.
    /// Caller keeps the whole DMA region pinned until reset.
    pub fn prepare(&mut self, mode: Mode, base: usize) -> Result<Format> {
        let format = Format::for_mode(mode)?;
        let ring = Ring::new(base)?;
        self.transact(Command::PreviewBuffers, &ring.descriptors(None)?, 2000)?;
        for i in 0..CHANNELS {
            self.transact(Command::AudioBuffers, &ring.descriptors(Some(i))?, 2000)?;
        }
        self.bus
            .trace("ring", base as u32, DMA_BYTES as u32, SLOT_BYTES as u32);
        self.output(mode)?;
        Ok(format)
    }

    fn launch(&mut self, mode: Mode) -> Result<usize> {
        let format = Format::for_mode(mode)?;
        let dimensions = (u32::from(mode.height) << 16) | u32::from(mode.width);
        let profile = match format {
            Format::FullHd => 7,
            Format::Hd => 5,
        };
        let rate = u32::from(mode.fps) << 8;
        // Progressive BT.1120, channel zero, uncompressed preview only.
        let input = [
            (6 << 24) | (profile << 16) | rate,
            dimensions,
            0,
            0x0201_0101,
            0,
            dimensions,
            10 << 16,
            0,
            0x8080_0000,
        ];
        for off in (0x50..=0x5c).step_by(4) {
            self.bus.write(off, 0);
        }
        let video = self.transact(Command::VideoInput, &input, 5000)?;
        let audio = self.transact(
            Command::AudioInput,
            &[(16 << 16) | (2 << 8), 48000, (4 << 16) | 256, 0x101],
            2000,
        )?;
        let preview = self.transact(Command::Preview, &[31, rate, 1, 0, 0], 2000)?;
        self.bus.trace("setup", video, audio, preview);
        self.poll()?;
        self.events = 0;
        self.preview = None;
        match self.transact(Command::Start, &[u32::MAX], 250) {
            Ok(_) | Err(Error::Timeout(6, _)) => (),
            Err(e) => return Err(e),
        }
        for _ in 0..5000 {
            self.poll()?;
            if let Some(idx) = self.preview {
                if usize::from(idx) >= SLOTS {
                    return Err(Error::Slot(idx));
                }
                self.bus
                    .trace("preview", self.events, idx.into(), format.bytes() as u32);
                return Ok(usize::from(idx));
            }
            self.bus.delay_us(1000);
        }
        Err(Error::NoFrame(self.events))
    }
}

impl<B: super::Dma> Card<'_, B> {
    /// SET_VIC can start a card-side worker even if START never returns.
    /// A successful start is paired with one stop at driver teardown.
    pub fn start(&mut self, mode: Mode) -> Result<()> {
        if !self.bus.master(true) {
            let _ = self.bus.master(false);
            return Err(Error::Master);
        }
        if let Err(error) = self.launch(mode) {
            self.stop()?;
            return Err(error);
        }
        Ok(())
    }

    /// Deliberately discard any completion that predates a new request.
    /// Do not clear the throttle for an in-progress copy.
    pub fn request(&mut self) -> Result<()> {
        self.poll()?;
        self.preview = None;
        self.bus.request_preview();
        self.bus.barrier();
        Ok(())
    }

    pub fn completed(&mut self) -> Result<Option<usize>> {
        self.poll()?;
        match self.preview.take() {
            Some(i) if usize::from(i) >= SLOTS => Err(Error::Slot(i)),
            index => Ok(index.map(usize::from)),
        }
    }

    pub fn stop(&mut self) -> Result<()> {
        let stop = self.transact(Command::Stop, &[u32::MAX], 3000);
        self.bus.delay_us(80_000);
        if !self.bus.master(false) {
            return Err(Error::Master);
        }
        self.bus.barrier();
        self.bus.trace("stopped", self.events, stop?, 0);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dma_descriptors_fill_the_low_arena_without_aliases() {
        let top = 1usize << 32;
        let end = top - DMA_BYTES;
        for addr in [0, 4095, 4097, end + 1, end + 4096, top, usize::MAX] {
            assert!(matches!(Ring::new(addr), Err(Error::Address)));
        }
        for addr in [4096, 0x8222_4000, end] {
            let ring = Ring::new(addr).unwrap();
            assert_eq!(ring.descriptors(Some(CHANNELS)), Err(Error::Address));
            let mut cursor = addr;
            for stream in [None].into_iter().chain((0..CHANNELS).map(Some)) {
                let words = ring.descriptors(stream).unwrap();
                let size = if stream.is_none() {
                    SLOT_BYTES
                } else {
                    AUDIO_CHUNK
                };
                assert_eq!(words[0], stream.unwrap_or(0) as u32);
                assert_eq!(words[1], size as u32);
                for pair in words[2..].chunks_exact(2) {
                    assert_eq!(pair, [0, cursor as u32]);
                    cursor += size;
                }
            }
            assert_eq!(cursor, addr + DMA_BYTES);
            assert!(cursor <= top);
        }
    }
}
