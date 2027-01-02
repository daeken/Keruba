//! Offline HDMI replay of the stock-libdrm application in compat/xavier.
//! Run from this directory with the commands in README.md.
use std::io::{self, Read};

const W: usize = 1920;
const H: usize = 1080;
const N: usize = W * H;
const HEADER: &[u8] = b"YUV4MPEG2 W1920 H1080 F60:1 Ip A1:1 C420mpeg2 XCOLORRANGE=LIMITED\nFRAME\n";

fn chart(stage: usize) -> Vec<u32> {
    let family = stage % 2;
    let bg = [0x121e31, 0x281923][family];
    let border = [0x6dead6, 0xffc46b][family];
    let colors = [
        [
            0x28c7fa, 0x4055e8, 0x9466ed, 0xee6cb2, 0xec6351, 0xf1b453, 0xe7e66a, 0x63d28e,
        ],
        [
            0xf2ab4b, 0xf5724e, 0xbf3955, 0x833eb5, 0x4368a3, 0x3abfce, 0x43b980, 0xe3dd76,
        ],
    ][family];
    let mut frame = vec![bg; N];
    let mut rect = |x: usize, y: usize, w: usize, h: usize, c| {
        for row in frame.chunks_exact_mut(W).skip(y).take(h) {
            row[x..x + w].fill(c);
        }
    };
    rect(68, 68, 1784, 944, border);
    rect(74, 74, 1772, 932, bg);
    for i in 0..8 {
        let x = 125 + 210 * i;
        let h = if family == 0 {
            157 + 14 * i
        } else {
            255 - 14 * i
        };
        rect(x, 126, 200, 36, colors[7 - i]);
        rect(x, 556 - h, 200, h, colors[i]);
    }
    for i in 0..16 {
        rect(115 + 105 * i, 654, 100, 88, i as u32 * 0x111111);
    }
    rect(240, 882, 1440, 4, 0x7d8792);
    for i in 0..7 {
        let x = 240 + 240 * i;
        rect(x - 32, 852, 64, 64, bg);
        rect(
            x - 28,
            856,
            56,
            56,
            if i == stage { 0xffffff } else { 0x3f4855 },
        );
    }
    frame
}

/// Recompute the linear upload from the user color independently of the
/// driver's LUT. The rest is the transfer observed in the sunset capture.
fn reference(rgb: u32, transfer: &[f64; 256]) -> [f64; 3] {
    let [b, g, r, _] = rgb.to_le_bytes();
    let [r, g, b] = [r, g, b].map(|c| transfer[c as usize]);
    let y = 0.2126 * r + 0.7152 * g + 0.0722 * b;
    [
        16. + 219. * y,
        128. + 112. * (b - y) / 0.9278,
        128. + 112. * (r - y) / 0.7874,
    ]
}

fn main() {
    let transfer = std::array::from_fn(|i| {
        let v = i as f64 / 255.;
        let linear = if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        };
        let l = (linear * 255.).round() / 255.;
        if l < 0.0031308 {
            12.92 * l
        } else {
            1.055 * l.powf(1. / 2.4) - 0.055
        }
    });
    let mut input = io::stdin().lock();
    let mut buf = vec![0; HEADER.len() + N * 3 / 2];
    let mut total = 0;
    for stage in 0..7 {
        input.read_exact(&mut buf).unwrap();
        let data = buf
            .strip_prefix(HEADER)
            .expect("1080p60 limited I420 frame");
        let chart = chart(stage);
        let mut max = [0; 3];
        let mut errors = [0; 3];
        let mut test = |plane: usize, offset: usize, expected: f64| {
            let want = expected.round() as u8;
            let error = want.abs_diff(data[offset]);
            max[plane] = max[plane].max(error);
            if error > 1 {
                if errors[plane] == 0 {
                    eprintln!(
                        "stage={stage} plane={plane} offset={offset} want={want} actual={}",
                        data[offset]
                    );
                }
                errors[plane] += 1;
            }
        };
        for y in 0..H {
            for x in (0..W).step_by(2) {
                let i = y * W + x;
                let a = reference(chart[i], &transfer);
                let b = reference(chart[i + 1], &transfer);
                test(0, i, a[0]);
                test(0, i + 1, b[0]);
                if y % 2 == 0 {
                    // Observed HD60 chroma sampling on edges crossing
                    // odd columns and odd rows of this particular chart.
                    let j = N + (y / 2) * (W / 2) + x / 2;
                    test(1, j, (a[1] + b[1]) / 2.);
                    test(2, j + N / 4, (a[2] + b[2]) / 2.);
                }
            }
        }
        println!("stage={stage} max={max:?} outside_one={errors:?}");
        total += errors.iter().sum::<usize>();
    }
    assert_eq!(input.read(&mut [0]).unwrap(), 0);
    assert_eq!(total, 0);
    println!("{} HDMI samples checked", 7 * N * 3 / 2);
}
