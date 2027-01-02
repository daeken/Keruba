//! Fixed-size HDMI test signal. All geometry is integer and pitch
//! linear. Use the center of each swatch for color checks. The last
//! row can be repainted independently, without touching the color bars.

use super::{HEIGHT, WIDTH};

pub const Y: usize = 842;
pub const MARKER_H: usize = 80;
const LEFT: usize = 120;
const STEP: usize = 105;

// CBoot uses PIXEL_FORMAT_A8B8G8R8, little-endian R, G, B, A.
const fn rgb(r: u8, g: u8, b: u8) -> u32 {
    u32::from_le_bytes([r, g, b, 255])
}
const INK: u32 = rgb(11, 18, 30);
const WHITE: u32 = rgb(242, 247, 251);
const MINT: u32 = rgb(66, 232, 189);
const DIM: u32 = rgb(162, 184, 207);
const TRACK: u32 = rgb(31, 47, 67);
const RULE: u32 = rgb(65, 85, 106);

// Five columns, most significant on the left. Only the chart's legend.
pub(super) fn rows(ch: u8) -> [u8; 7] {
    match ch {
        b'A' => [14, 17, 17, 31, 17, 17, 17],
        b'B' => [30, 17, 17, 30, 17, 17, 30],
        b'C' => [15, 16, 16, 16, 16, 16, 15],
        b'D' => [30, 17, 17, 17, 17, 17, 30],
        b'E' => [31, 16, 16, 30, 16, 16, 31],
        b'F' => [31, 16, 16, 30, 16, 16, 16],
        b'G' => [15, 16, 16, 19, 17, 17, 15],
        b'H' => [17, 17, 17, 31, 17, 17, 17],
        b'I' => [31, 4, 4, 4, 4, 4, 31],
        b'J' => [31, 2, 2, 2, 2, 18, 12],
        b'K' => [17, 18, 20, 24, 20, 18, 17],
        b'L' => [16, 16, 16, 16, 16, 16, 31],
        b'M' => [17, 27, 21, 17, 17, 17, 17],
        b'N' => [17, 25, 25, 21, 19, 19, 17],
        b'O' => [14, 17, 17, 17, 17, 17, 14],
        b'P' => [30, 17, 17, 30, 16, 16, 16],
        b'R' => [30, 17, 17, 30, 20, 18, 17],
        b'S' => [15, 16, 16, 14, 1, 1, 30],
        b'T' => [31, 4, 4, 4, 4, 4, 4],
        b'U' => [17, 17, 17, 17, 17, 17, 14],
        b'V' => [17, 17, 17, 17, 17, 10, 4],
        b'X' => [17, 17, 10, 4, 10, 17, 17],
        b'Y' => [17, 17, 10, 4, 4, 4, 4],
        b'Z' => [31, 1, 2, 4, 8, 16, 31],
        b'0' => [14, 17, 19, 21, 25, 17, 14],
        b'1' => [4, 12, 4, 4, 4, 4, 14],
        b'2' => [30, 1, 1, 14, 16, 16, 31],
        b'3' => [30, 1, 1, 14, 1, 1, 30],
        b'4' => [2, 6, 10, 18, 31, 2, 2],
        b'5' => [31, 16, 16, 30, 1, 1, 30],
        b'6' => [14, 16, 16, 30, 17, 17, 14],
        b'7' => [31, 1, 2, 2, 4, 8, 8],
        b'8' => [14, 17, 17, 14, 17, 17, 14],
        b'9' => [14, 17, 17, 15, 1, 1, 14],
        b'/' => [1, 1, 2, 4, 8, 16, 16],
        b'%' => [25, 25, 2, 4, 8, 19, 19],
        b' ' => [0; 7],
        _ => unreachable!(),
    }
}

struct Canvas<'a>(&'a mut [u32]);
impl Canvas<'_> {
    fn rect(&mut self, x: usize, y: usize, w: usize, h: usize, color: u32) {
        assert!(x + w <= WIDTH);
        for row in self.0[y * WIDTH..(y + h) * WIDTH].chunks_exact_mut(WIDTH) {
            row[x..x + w].fill(color);
        }
    }
    fn label(&mut self, x: usize, y: usize, text: &[u8], size: usize, color: u32) {
        for (letter, ch) in text.iter().enumerate() {
            for (i, bits) in rows(*ch).into_iter().enumerate() {
                for j in 0..5 {
                    if bits & (16 >> j) != 0 {
                        self.rect(x + (letter * 6 + j) * size, y + i * size, size, size, color);
                    }
                }
            }
        }
    }
    fn right(&mut self, y: usize, text: &[u8], size: usize, color: u32) {
        self.label(
            WIDTH - LEFT - (text.len() * 6 - 1) * size,
            y,
            text,
            size,
            color,
        );
    }
}

pub fn marker(pixels: &mut [u32], index: usize) {
    assert_eq!(pixels.len(), WIDTH * MARKER_H);
    assert!(index < 16);
    let mut c = Canvas(pixels);
    for i in 0..16 {
        let x = LEFT + i * STEP;
        let value = (i + 1) as u8;
        let (bg, fg) = if i == index {
            (MINT, INK)
        } else {
            (TRACK, DIM)
        };
        c.rect(x + 2, 0, STEP - 4, MARKER_H, bg);
        c.label(x + 30, 26, &[b'0' + value / 10, b'0' + value % 10], 4, fg);
    }
}

pub fn draw(pixels: &mut [u32]) {
    assert_eq!(pixels.len(), HEIGHT * WIDTH);
    pixels.fill(INK);
    let mut c = Canvas(pixels);
    for x in [48, WIDTH - 48] {
        for y in [48, HEIGHT - 48] {
            c.rect(x - 14, y - 1, 28, 2, DIM);
            c.rect(x - 1, y - 14, 2, 28, DIM);
        }
    }
    c.rect(LEFT, 80, 98, 98, MINT);
    c.label(144, 94, b"K", 10, INK);
    c.label(250, 87, b"KERUBA", 12, WHITE);
    c.right(86, b"HDMI LOOPBACK", 7, WHITE);
    c.right(156, b"JETSON AGX XAVIER", 3, MINT);
    c.rect(LEFT, 213, 1680, 2, RULE);
    c.label(LEFT, 246, b"01", 4, MINT);
    c.label(196, 246, b"RGB 75%   /   GRAY 16", 4, DIM);
    c.right(246, b"1920 X 1080    60 HZ", 4, DIM);

    // 75% white, yellow, cyan, green, magenta, red, blue, black.
    for i in 0..8 {
        let level = |mask: usize| if i & mask == 0 { 191 } else { 0 };
        c.rect(
            LEFT + 2 * i * STEP,
            302,
            2 * STEP,
            344,
            rgb(level(2), level(4), level(1)),
        );
    }
    for i in 0..16 {
        let v = (i * 17) as u8;
        c.rect(LEFT + i * STEP, 658, STEP, 80, rgb(v, v, v));
    }
    c.label(LEFT, 786, b"02", 4, MINT);
    c.label(196, 786, b"MOTION", 4, DIM);
    c.right(786, b"4 HZ    16 STEPS", 4, DIM);
    c.rect(LEFT, 966, 1680, 2, RULE);
    c.label(LEFT, 998, b"TEGRA194", 3, DIM);
    c.right(998, b"HD60 PRO    /    CAPTURE TEST", 3, DIM);
    marker(&mut c.0[Y * WIDTH..(Y + MARKER_H) * WIDTH], 0);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn every_step_is_distinct_and_only_the_marker_changes() {
        let mut px = vec![0; WIDTH * HEIGHT];
        draw(&mut px);
        let initial = px.clone();
        assert_eq!(px[400 * WIDTH + LEFT + 105], rgb(191, 191, 191));
        assert_eq!(px[400 * WIDTH + LEFT + 315], rgb(191, 191, 0));
        assert_eq!(px[400 * WIDTH + LEFT + 525], rgb(0, 191, 191));
        for step in 0..16 {
            marker(&mut px[Y * WIDTH..(Y + MARKER_H) * WIDTH], step);
            for x in 0..16 {
                assert_eq!(
                    px[(Y + 10) * WIDTH + LEFT + x * STEP + 56],
                    if x == step { MINT } else { TRACK }
                );
            }
        }
        assert_eq!(&initial[..Y * WIDTH], &px[..Y * WIDTH]);
        assert_eq!(
            &initial[(Y + MARKER_H) * WIDTH..],
            &px[(Y + MARKER_H) * WIDTH..]
        );
    }
}
