//! Rebuild the original rectangle list and compare every captured sample.
//! compile from this directory with rustc --edition 2024 -O check.rs
#![allow(dead_code)]
#[path = "../../../../../kernel/linux/src/xavier/loopback/chart.rs"]
mod chart;
#[path = "../../../../../kernel/linux/src/xavier/loopback/sunset.rs"]
mod sunset;

use std::io::{self, Read};

const WIDTH: usize = 1920;
const HEIGHT: usize = 1080;
const PIXELS: usize = WIDTH * HEIGHT;
const HEADER: &[u8] = b"YUV4MPEG2 W1920 H1080 F60:1 Ip A1:1 C420mpeg2 XCOLORRANGE=LIMITED\nFRAME\n";

fn srgb(component: u8) -> f64 {
    let v = f64::from(component) / 255.0;
    if v < 0.0031308 {
        12.92 * v
    } else {
        1.055 * v.powf(1.0 / 2.4) - 0.055
    }
}

fn limited_709(pixel: u32) -> [u8; 3] {
    let [r, g, b, a] = pixel.to_le_bytes();
    assert_eq!(a, 255);
    let [r, g, b] = [r, g, b].map(srgb);
    let y = r * 0.2126 + g * 0.7152 + b * 0.0722;
    [
        16.0 + 219.0 * y,
        128.0 + 112.0 * (b - y) / 0.9278,
        128.0 + 112.0 * (r - y) / 0.7874,
    ]
    .map(|v| v.round() as u8)
}

fn main() {
    let mut frame = vec![0; PIXELS];
    let n = sunset::draw(|[x, y, w, h], color| {
        for line in frame
            .chunks_exact_mut(WIDTH)
            .skip(y as usize)
            .take(h as usize)
        {
            line[x as usize..(x + w) as usize].fill(color);
        }
        Some(())
    })
    .unwrap();
    assert_eq!(n, 2181);
    let mut buf = Vec::new();
    io::stdin()
        .take((HEADER.len() + PIXELS * 3 / 2 + 1) as u64)
        .read_to_end(&mut buf)
        .unwrap();
    let yuv = buf.strip_prefix(HEADER).expect("one 1080p60 I420 frame");
    assert_eq!(yuv.len(), PIXELS * 3 / 2);
    let mut off_by_one = [0; 3];
    for y in (0..HEIGHT).step_by(2) {
        for x in (0..WIDTH).step_by(2) {
            let i = y * WIDTH + x;
            let j = PIXELS + y / 2 * (WIDTH / 2) + x / 2;
            let [luma, cb, cr] = limited_709(frame[i]);
            // Every rectangle boundary is a multiple of six pixels. Each
            // 2x2 chroma group therefore contains one source color.
            let mut check = |plane: usize, want: u8, got: u8| {
                let error = want.abs_diff(got);
                assert!(
                    error <= 1,
                    "plane {plane} at {x},{y}: expected {want}, got {got}"
                );
                off_by_one[plane] += usize::from(error);
            };
            for k in [i, i + 1, i + WIDTH, i + WIDTH + 1] {
                assert_eq!(frame[k], frame[i]);
                check(0, luma, yuv[k]);
            }
            check(1, cb, yuv[j]);
            check(2, cr, yuv[j + PIXELS / 4]);
        }
    }
    assert_eq!(off_by_one, [264958, 61029, 83556]);
    println!("{n} rectangles, {} samples, maximum error 1", yuv.len());
}
