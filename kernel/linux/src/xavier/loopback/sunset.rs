//! A 320×180 pixel landscape assembled from solid rectangles. Each
//! rectangle becomes one C3B5 operation at native 1920×1080 resolution.
//! The same list can be replayed into an independent CPU reference image.
use super::chart;

const SCALE: u32 = 6;
const LAKE: u32 = 119;
const SUN: u32 = 238;
const W: u32 = 320;
const H: u32 = 180;
const _: () = assert!(W * SCALE == super::WIDTH as u32 && H * SCALE == super::HEIGHT as u32);

type Emit<'a> = dyn FnMut([u32; 4], u32) -> Option<()> + 'a;

struct Canvas<'a> {
    put: &'a mut Emit<'a>,
    count: usize,
}

fn blend(a: u32, b: u32, t: u32, end: u32) -> u32 {
    let part = |n: u32| (((a >> n) & 255) * (end - t) + ((b >> n) & 255) * t) / end;
    (part(16) << 16) | (part(8) << 8) | part(0)
}

fn noise(mut n: u32) -> u32 {
    n = (n ^ n.wrapping_shl(7)).wrapping_mul(0x983a_ae75);
    n ^ (n >> 13)
}

impl Canvas<'_> {
    fn rect(&mut self, x: u32, y: u32, w: u32, h: u32, rgb: u32) -> Option<()> {
        if x >= W || y >= H || w == 0 || h == 0 {
            return None;
        }
        let [_, r, g, b] = rgb.to_be_bytes();
        let bounds = [x, y, w.min(W - x), h.min(H - y)];
        (self.put)(
            bounds.map(|n| n * SCALE),
            u32::from_le_bytes([r, g, b, 255]),
        )?;
        self.count += 1;
        Some(())
    }

    fn label(&mut self, mut x: u32, y: u32, s: u32, color: u32, text: &[u8]) -> Option<()> {
        for &ch in text {
            let rows = chart::rows(ch);
            for (dy, mask) in rows.into_iter().enumerate() {
                let mut col = 0;
                while col < 5 {
                    let start = col;
                    while col < 5 && (mask << col) & 16 != 0 {
                        col += 1
                    }
                    if start < col {
                        self.rect(
                            x + start * s,
                            y + dy as u32 * s,
                            (col - start) * s,
                            s,
                            color,
                        )?;
                    }
                    col += 1;
                }
            }
            x += 6 * s;
        }
        Some(())
    }

    fn sky(&mut self) -> Option<()> {
        for y in 0..LAKE {
            let c = match y {
                0..=48 => blend(0x100f32, 0x412473, y, 48),
                49..=80 => blend(0x412473, 0xbd528a, y - 48, 32),
                _ => blend(0xbd528a, 0xffac61, y - 80, LAKE - 80),
            };
            self.rect(0, y, W, 1, c)?;
        }
        for i in 0..109 {
            let x = noise(i * 2 + 1) % W;
            let y = noise(i * 2 + 2) % 62;
            if (x < 177 && y > 17) || (x.abs_diff(SUN) < 39 && y > 32) {
                continue;
            }
            self.rect(x, y, 1, 1, if i % 4 == 0 { 0xffe3bf } else { 0x9273bb })?;
        }
        for (x, y) in [(177, 25), (277, 17), (34, 12), (303, 58)] {
            self.rect(x - 1, y, 3, 1, 0xc398da)?;
            self.rect(x, y - 1, 1, 3, 0xc398da)?;
            self.rect(x, y, 1, 1, 0xffedd2)?;
        }
        // Disk and thin gaps between the warm bands at its lower edge.
        for i in 0u32..75 {
            let y = i + 33;
            if matches!(i, 40 | 46 | 52 | 58..=59 | 64..=65 | 70..=71) {
                continue;
            }
            let r = (37 * 37 - i.abs_diff(37).pow(2)).isqrt();
            self.rect(SUN - r, y, 2 * r + 1, 1, blend(0xfff7bd, 0xff844c, i, 74))?;
        }
        for (x, y, len, color) in [
            (172, 65, 19, 0xd5679d),
            (181, 69, 34, 0xf18b9a),
            (279, 50, 41, 0xab4988),
            (263, 54, 42, 0xda6d96),
            (294, 56, 26, 0xda6d96),
            (10, 77, 43, 0xef7c91),
            (69, 73, 24, 0xda6d96),
            (115, 71, 37, 0xec7996),
            (190, 80, 27, 0xfe9990),
        ] {
            self.rect(x, y, len, 1, color)?;
            self.rect(x + len / 3, y - 1, len / 3, 1, color)?;
        }
        Some(())
    }

    fn ridge(&mut self, points: &[(u32, u32)], color: u32, lit: u32, seed: u32) -> Option<()> {
        for pair in points.windows(2) {
            let [(x0, h0), (x1, h1)] = [pair[0], pair[1]];
            let span = x1 - x0;
            for x in x0..x1 {
                let h = (h0 * (x1 - x) + h1 * (x - x0)) / span;
                let rough = noise(seed + x / 3) % 3 + noise(seed + x) % 2;
                let top = h + rough;
                self.rect(x, top, 1, LAKE - top, color)?;
                if (h0 < h1) == (x < SUN) {
                    self.rect(x, top, 1, (LAKE - top).min(1 + (x - x0) / 3 + rough), lit)?;
                }
            }
        }
        Some(())
    }

    fn water(&mut self) -> Option<()> {
        for y in LAKE..H {
            self.rect(0, y, W, 1, blend(0x874984, 0x161742, y - LAKE, H - LAKE))?;
            let radius = (18 + (y - LAKE) / 3).saturating_sub(noise(y) % 10);
            let c = blend(0xffbb66, 0xc75187, y - LAKE, H - LAKE);
            if y % 4 != 0 {
                self.rect(SUN - radius + noise(y + 3) % 9, y, 2 * radius, 1, c)?;
            }
            for j in 0..3 {
                let t = noise(y * 7 + j);
                let x = t % W;
                let col = if x.abs_diff(SUN) < radius + 7 {
                    0xffda85
                } else {
                    blend(0xcc5c94, 0x594288, y - LAKE, H - LAKE)
                };
                self.rect(x, y, 2 + t % 15, 1, col)?;
            }
        }
        Some(())
    }

    fn shore(&mut self, right: bool, width: u32, level: u32, c: u32) -> Option<()> {
        for dx in 0..width {
            let x = if right { W - 1 - dx } else { dx };
            let top = level + (H - level - 4) * dx / width + noise(dx + 43) % 3;
            self.rect(x, top, 1, H - top, c)?;
            if dx % 6 == 1 {
                let height = (8 + (width - dx) / 4) * (3 + noise(dx + 7) % 6) / 6;
                self.rect(x, top - height, 1, height, c)?;
                for tier in 1..=4 {
                    let w = (height * tier / 18).max(1);
                    self.rect(
                        x.saturating_sub(w / 2),
                        top - height + height * tier / 6,
                        w,
                        1 + height / 6,
                        c,
                    )?;
                }
            }
        }
        Some(())
    }
}

pub fn draw(mut put: impl FnMut([u32; 4], u32) -> Option<()>) -> Option<usize> {
    let mut c = Canvas {
        put: &mut put,
        count: 0,
    };
    c.sky()?;
    c.ridge(
        &[
            (0, 85),
            (28, 101),
            (56, 84),
            (73, 95),
            (102, 73),
            (122, 92),
            (143, 82),
            (164, 97),
            (194, 71),
            (228, 102),
            (242, 93),
            (256, 101),
            (281, 76),
            (320, 98),
        ],
        0x71407c,
        0xed7982,
        3,
    )?;
    c.ridge(
        &[
            (0, 78),
            (31, 102),
            (42, 98),
            (62, 108),
            (83, 99),
            (105, 110),
            (138, 91),
            (175, 110),
            (201, 94),
            (224, 113),
            (249, 110),
            (281, 97),
            (294, 103),
            (320, 84),
        ],
        0x392969,
        0x9b487f,
        7,
    )?;
    c.water()?;
    c.shore(false, 126, 123, 0x100f2d)?;
    c.shore(true, 57, 127, 0x100f2d)?;
    c.label(21, 32, 4, 0x170e38, b"KERUBA")?;
    c.label(21, 29, 4, 0xfff4dc, b"KERUBA")?;
    c.rect(22, 65, 13, 2, 0xffab6b)?;
    c.label(41, 63, 1, 0xffdfc4, b"XAVIER / GV11B / CE2")?;
    Some(c.count)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_pixels_covered_and_one_pushbuffer_is_enough() {
        let mut pixels = vec![0u32; super::super::WIDTH * super::super::HEIGHT];
        let n = draw(|[x, y, w, h], pixel| {
            assert!(w != 0 && h != 0 && x + w <= 1920 && y + h <= 1080);
            for row in pixels
                .chunks_exact_mut(1920)
                .skip(y as usize)
                .take(h as usize)
            {
                row[x as usize..(x + w) as usize].fill(pixel);
            }
            Some(())
        })
        .unwrap();
        assert!(12 * n + 17 <= 32768);
        assert!(pixels.iter().all(|p| p >> 24 == 255));
        assert!(draw(|_, _| None).is_none());
    }
}
