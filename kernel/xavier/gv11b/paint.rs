//! Pitch-linear, four-byte surface fills by GV11B's C3B5 engine.
//! NVIDIA's uvm_volta_ce.c uses REMAP_CONST_B and four-byte component X.
//! Each operation is a non-pipelined transfer to a checked virtual range.
//! No input pixels or source address are required for a constant fill.
use super::copy;

const CONST_B: u32 = 0x704;
const DST_HIGH: u32 = 0x408;
const LAUNCH: u32 = 0x300;
const FILL: u32 = 0x786;
const FROM_B: u32 = (3 << 16) | 5;
const WORDS: usize = 12;

#[derive(Clone, Copy, Debug)]
pub struct Surface {
    start: u32,
    width: u32,
    height: u32,
    stride: u32,
}

impl Surface {
    /// The enclosing VM builder must back every byte of the surface.
    pub fn new(start: u32, width: u32, height: u32, stride: u32) -> Option<Self> {
        if start == 0
            || (start | stride) & 3 != 0
            || width == 0
            || height == 0
            || width > 1920
            || height > 1080
            || stride > 8192
            || stride < width * 4
        {
            return None;
        }
        start.checked_add((height - 1) * stride + width * 4 - 1)?;
        Some(Self {
            start,
            width,
            height,
            stride,
        })
    }

    fn at(&self, x: u32, y: u32, width: u32, height: u32) -> Option<u32> {
        if width == 0
            || height == 0
            || x.checked_add(width)? > self.width
            || y.checked_add(height)? > self.height
        {
            return None;
        }
        Some(self.start + y * self.stride + x * 4)
    }
}

/// Build fills in order, followed by the ordinary guarded copy and fence.
/// The final copy is an independent completion check for the whole batch.
pub struct Batch<'a> {
    buffer: &'a mut [u32],
    target: Surface,
    used: usize,
}

impl<'a> Batch<'a> {
    pub fn begin(buffer: &'a mut [u32], target: Surface) -> Option<Self> {
        let header = buffer.get_mut(..2)?;
        header.copy_from_slice(&copy::bind());
        Some(Self {
            buffer,
            target,
            used: 2,
        })
    }

    pub fn fill(&mut self, x: u32, y: u32, w: u32, h: u32, color: u32) -> Option<()> {
        let dst = self.target.at(x, y, w, h)?;
        let stride = self.target.stride;
        let words = [
            copy::increment(CONST_B, 2),
            color,
            FROM_B,
            copy::increment(DST_HIGH, 6),
            0,
            dst,
            stride,
            stride,
            w,
            h,
            copy::increment(LAUNCH, 1),
            FILL,
        ];
        self.buffer
            .get_mut(self.used..self.used + WORDS)?
            .copy_from_slice(&words.map(u32::to_le));
        self.used += WORDS;
        Some(())
    }

    /// Pitch-to-pitch, non-pipelined transfer followed by the batch fence.
    /// With remapping off, line length is a byte count.
    #[cfg(any(test, feature = "xavier-kms"))]
    pub fn blit(&mut self, source: u32) -> Option<()> {
        let Surface {
            start,
            width,
            height,
            stride,
        } = self.target;
        let bytes = width * 4;
        if source == 0 || source & 3 != 0 {
            return None;
        }
        let last = (height - 1) * stride + bytes - 1;
        let end = source.checked_add(last)?;
        if source <= start + last && start <= end {
            return None;
        }
        let words = [
            copy::increment(0x400, 8),
            0,
            source,
            0,
            start,
            stride,
            stride,
            bytes,
            height,
            copy::increment(LAUNCH, 1),
            0x386,
        ];
        self.buffer
            .get_mut(self.used..self.used + words.len())?
            .copy_from_slice(&words.map(u32::to_le));
        self.used += words.len();
        Some(())
    }

    pub fn finish(self, tail: [u32; copy::COPY_WORD_COUNT]) -> Option<usize> {
        let end = self.used + tail.len() - 2;
        self.buffer
            .get_mut(self.used..end)?
            .copy_from_slice(&tail[2..]);
        Some(end)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pitched_width_in_pixels_pitch_in_bytes_and_one_fence() {
        let mut words = [0xfeed_face; 30];
        let target = Surface::new(0x410000, 31, 19, 128).unwrap();
        let mut batch = Batch::begin(&mut words, target).unwrap();
        batch.fill(2, 1, 29, 18, 0xff3210fe).unwrap();
        let tail = copy::linear_copy(0x4000, 0x5000, 64, 0x6000, 7).unwrap();
        assert_eq!(batch.finish(tail), Some(29));
        assert_eq!(
            &words[..14],
            &[
                0x20018000, 0xc3b5, 0x200281c1, 0xff3210fe, 0x30005, 0x20068102, 0, 0x410088, 128,
                128, 29, 18, 0x200180c0, 0x786
            ]
        );
        assert_eq!(&words[14..29], &tail[2..]);
        assert_eq!(words[29], 0xfeed_face);
    }

    #[test]
    fn rejects_invalid_tiles_without_partial_methods() {
        assert!(Surface::new(0xffff_f000, 32, 33, 128).is_none());
        assert!(Surface::new(0x1000, 33, 32, 128).is_none());
        assert!(Surface::new(0x1000, 1, 1, 3).is_none());
        let mut words = [0; 13];
        let s = Surface::new(0xffff_f000, 32, 32, 128).unwrap();
        assert_eq!(s.at(31, 31, 1, 1), Some(0xffff_fffc));
        assert_eq!(s.at(u32::MAX, 2, 2, 1), None);
        assert_eq!(s.at(31, 31, 1, 2), None);
        assert_eq!(s.at(0, 0, 1, 0), None);
        let mut batch = Batch::begin(&mut words, s).unwrap();
        assert!(batch.fill(1, 1, 1, 1, 0).is_none());
        assert!(words[2..].iter().all(|&v| v == 0));
    }
}
