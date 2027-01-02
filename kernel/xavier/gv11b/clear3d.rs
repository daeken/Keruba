//! One Volta A graphics clear to an uncompressed, single-sample 64×64 XRGB8888 target.
//! The caller owns an initialized GR channel, context and 3D subchannel zero, and
//! maps the pushbuffer, linear target and separate coherent report word in its VM.
//! Compare RGB on readback: X is padding. Wait for the fresh report and perform
//! the platform's CPU cache synchronization before inspecting system memory.
//!
//! NVIDIA Volta 3D methods and GPFIFO incrementing packet format:
//! https://github.com/NVIDIA/open-gpu-kernel-modules/blob/f6913565e860631c94879f463d0f3e0a7e7da9e2/src/common/sdk/nvidia/inc/class/clc397.h
//! https://github.com/NVIDIA/open-gpu-kernel-modules/blob/f6913565e860631c94879f463d0f3e0a7e7da9e2/src/common/sdk/nvidia/inc/class/clc36f.h#L307-L313
//! Mesa encodes pitch in bytes, one array layer and 128-byte address/pitch alignment:
//! https://gitlab.freedesktop.org/mesa/mesa/-/blob/f812b65932b919517985c668d78cd8b20287fb70/src/nouveau/vulkan/nvk_cmd_draw.c#L1329-1365
//! Clear rectangle and direct single-layer clear:
//! https://gitlab.freedesktop.org/mesa/mesa/-/blob/f812b65932b919517985c668d78cd8b20287fb70/src/nouveau/vulkan/nvk_cmd_clear.c#L103-162
//! https://gitlab.freedesktop.org/mesa/mesa/-/blob/f812b65932b919517985c668d78cd8b20287fb70/src/gallium/drivers/nouveau/nvc0/nvc0_surface.c#L309-363
//! Pre-Hopper system-memory barrier and all-stage, one-word report:
//! https://gitlab.freedesktop.org/mesa/mesa/-/blob/f812b65932b919517985c668d78cd8b20287fb70/src/nouveau/vulkan/nvk_cmd_buffer.c#L834-847
//! https://gitlab.freedesktop.org/mesa/mesa/-/blob/f812b65932b919517985c668d78cd8b20287fb70/src/nouveau/vulkan/nvk_event.c#L108-184

pub const WORD_COUNT: usize = 57;
const SIDE: u32 = 64;
const VOLTA_A: u32 = 0xc397;
const SET_OBJECT: u32 = 0;
const SET_REFERENCE: u32 = 0x0050; // GPFIFO host method
const WAIT_FOR_IDLE: u32 = 0x0110;
const TARGET_A: u32 = 0x0800;
const CLEAR_RECT: u32 = 0x0d6c;
const CLEAR_VALUE: u32 = 0x0d80;
const WINDOW_OFFSET: u32 = 0x0df8;
const SURFACE_CLIP: u32 = 0x0ff4;
const CLEAR_CONTROL: u32 = 0x10f8;
const FLUSH_PENDING_WRITES: u32 = 0x1144;
const CT_SELECT: u32 = 0x121c;
const WINDOW_ORIGIN: u32 = 0x13ac;
const ZT_SELECT: u32 = 0x1538;
const RENDER_ENABLE: u32 = 0x1558;
const ANTI_ALIAS: u32 = 0x15d0;
const WINDOW_CLIP_ENABLE: u32 = 0x194c;
const CLIP_ID_TEST: u32 = 0x197c;
const CLEAR_SURFACE: u32 = 0x19d0;
const COLOR_COMPRESSION: u32 = 0x19e0;
const REPORT_A: u32 = 0x1b00;

fn increment(method: u32, count: u32) -> u32 {
    (1 << 29) | (count << 16) | (method >> 2)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

// SET_CLEAR_RECT uses an inclusive minimum and an exclusive maximum.
fn clipped_axis(origin: i32, length: u32) -> Option<u32> {
    let origin = i64::from(origin);
    let min = origin.max(0);
    let max = (origin + i64::from(length)).min(i64::from(SIDE));
    (min < max).then(|| (min as u32) | ((max as u32) << 16))
}

// Encode the IEEE-754 single for component/255 with integer arithmetic so
// kernel execution never requires an enabled FP unit. For interior values
// the unbiased exponent is floor(log2(component)) - 8. The odd denominator
// makes nearest-integer rounding of the 24-bit significand unambiguous.
fn unorm8(component: u8) -> u32 {
    match component {
        0 => 0,
        255 => 0x3f80_0000,
        n => {
            let leading_bit = n.ilog2();
            let significand = ((u64::from(n) << (31 - leading_bit)) + 127) / 255;
            ((119 + leading_bit) << 23) | (significand as u32 & 0x007f_ffff)
        }
    }
}

/// Clip the rectangle to the surface. Return no packet for an empty intersection,
/// invalid pitch/alignment, a zero token, overlapping ranges or a range above 4 GiB.
/// The complete pitch × 64 allocation and the report must be backed, non-aliasing
/// and kept live through completion. Set the report to a different value before
/// submission. The returned dwords are ready for little-endian DMA storage.
pub fn clear(
    target_va: u32,
    pitch_bytes: u32,
    rect: Rect,
    rgb: [u8; 3],
    report_va: u32,
    token: u32,
) -> Option<[u32; WORD_COUNT]> {
    let target_end = u64::from(target_va) + u64::from(pitch_bytes) * u64::from(SIDE);
    let report_end = u64::from(report_va) + 4;
    if target_va == 0
        || report_va == 0
        || token == 0
        || (target_va | pitch_bytes) & 127 != 0
        || report_va & 3 != 0
        || !(SIDE * 4..=0x0fff_ffff).contains(&pitch_bytes)
        || target_end > 1 << 32
        || (u64::from(report_va) < target_end && u64::from(target_va) < report_end)
    {
        return None;
    }
    let x = clipped_axis(rect.x, rect.width)?;
    let y = clipped_axis(rect.y, rect.height)?;
    let [r, g, b] = rgb.map(unorm8);

    Some(
        [
            increment(SET_OBJECT, 1),
            VOLTA_A,
            increment(RENDER_ENABLE, 1),
            1, // Unconditional rendering
            increment(ZT_SELECT, 1),
            0,
            increment(ANTI_ALIAS, 1),
            0, // One sample
            increment(COLOR_COMPRESSION, 1),
            0,
            increment(CT_SELECT, 1),
            1, // One color target, slot zero
            increment(WINDOW_ORIGIN, 1),
            0, // Upper left
            increment(WINDOW_OFFSET, 2),
            0,
            0,
            increment(WINDOW_CLIP_ENABLE, 1),
            0,
            increment(CLIP_ID_TEST, 1),
            0,
            increment(SURFACE_CLIP, 2),
            SIDE << 16,
            SIDE << 16,
            increment(TARGET_A, 9),
            0,
            target_va,
            pitch_bytes,
            SIDE,
            0xe6, // X8R8G8B8 UNORM
            1 << 12,
            1,
            0,
            0, // Pitch layout, one layer, zero array pitch and layer index
            increment(CLEAR_CONTROL, 1),
            1 << 4, // Use clear rect, ignore scissor/viewport
            increment(CLEAR_RECT, 2),
            x,
            y,
            increment(CLEAR_VALUE, 4),
            r,
            g,
            b,
            0x3f80_0000,
            increment(CLEAR_SURFACE, 1),
            0x3c, // RGBA, MRT 0, layer 0, no depth/stencil
            increment(WAIT_FOR_IDLE, 1),
            0,
            increment(SET_REFERENCE, 1),
            0, // Pre-Hopper host WFI / system-memory flush
            increment(FLUSH_PENDING_WRITES, 1),
            0,
            increment(REPORT_A, 4),
            0,
            report_va,
            token,
            (1 << 28) | (0xf << 12) | (1 << 4), // One word, all stages, after writes, flush enabled
        ]
        .map(u32::to_le),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const RECT: Rect = Rect {
        x: -3,
        y: 60,
        width: 9,
        height: 12,
    };

    fn decode(words: &[u32]) -> Vec<(u32, Vec<u32>)> {
        let mut result = Vec::new();
        let mut rest = words;
        while let Some((&raw, tail)) = rest.split_first() {
            let header = u32::from_le(raw);
            assert_eq!(header >> 29, 1); // incrementing
            assert_eq!(header >> 13 & 7, 0); // 3D subchannel
            let count = ((header >> 16) & 0x1fff) as usize;
            assert!(count > 0);
            let (data, next) = tail.split_at(count);
            result.push((
                (header & 0x1fff) << 2,
                data.iter().copied().map(u32::from_le).collect(),
            ));
            rest = next;
        }
        result
    }

    #[test]
    fn decodes_pitch_in_bytes_clipped_rect_and_ordered_report() {
        let words = clear(0x40_0000, 384, RECT, [255, 128, 0], 0x80_0000, 23).unwrap();
        let packets = decode(&words);
        let expected: &[(u32, &[u32])] = &[
            (0, &[0xc397]),
            (0x1558, &[1]),
            (0x1538, &[0]),
            (0x15d0, &[0]),
            (0x19e0, &[0]),
            (0x121c, &[1]),
            (0x13ac, &[0]),
            (0x0df8, &[0, 0]),
            (0x194c, &[0]),
            (0x197c, &[0]),
            (0x0ff4, &[64 << 16, 64 << 16]),
            (0x0800, &[0, 0x40_0000, 384, 64, 0xe6, 0x1000, 1, 0, 0]),
            (0x10f8, &[16]),
            (0x0d6c, &[6 << 16, (64 << 16) | 60]),
            (0x0d80, &[0x3f80_0000, 0x3f00_8081, 0, 0x3f80_0000]),
            (0x19d0, &[0x3c]),
            (0x0110, &[0]),
            (0x0050, &[0]),
            (0x1144, &[0]),
            (0x1b00, &[0, 0x80_0000, 23, 0x1000_f010]),
        ];
        assert_eq!(packets.len(), expected.len());
        for ((address, data), &(method, args)) in packets.iter().zip(expected) {
            assert_eq!((*address, data.as_slice()), (method, args));
        }
    }

    #[test]
    fn rejects_invalid_or_overlapping_gpu_ranges() {
        let make = |target, pitch, report, token| clear(target, pitch, RECT, [0; 3], report, token);
        for args in [
            (0, 256, 0x5000, 1),
            (0x1080, 256, 0, 1),
            (0x1004, 256, 0x8000, 1),
            (0x1000, 128, 0x8000, 1),
            (0x1000, 260, 0x8000, 1),
            (0x1000, 0x1000_0000, 0x8000, 1),
            (0x1000, 256, 0x8002, 1),
            (0x1000, 256, 0x4ffc, 1),
            (0x1000, 256, 0x8000, 0),
            (0xffff_c080, 256, 0x8000, 1),
        ] {
            assert!(make(args.0, args.1, args.2, args.3).is_none());
        }
        assert!(make(0xffff_c000, 256, 0x8000, 1).is_some());
        assert!(make(0x1000, 256, 0x5000, 1).is_some());
        assert!(make(0x1000, 256, 0x0ffc, 1).is_some());
        assert!(make(0x1000, 256, 0xffff_fffc, 1).is_some());
    }

    #[test]
    fn checks_edges_and_signed_unsigned_extremes() {
        assert_eq!(clipped_axis(0, 0), None);
        assert_eq!(clipped_axis(-4, 4), None);
        assert_eq!(clipped_axis(64, 1), None);
        assert_eq!(clipped_axis(i32::MAX, u32::MAX), None);
        assert_eq!(clipped_axis(i32::MIN, u32::MAX), Some(64 << 16));
        assert_eq!(clipped_axis(63, 1), Some(64 << 16 | 63));
        assert!(clear(0x1000, 256, Rect { height: 0, ..RECT }, [0; 3], 0x8000, 1).is_none());
    }

    #[test]
    fn integer_clear_components_match_ieee_unorm() {
        for value in u8::MIN..=u8::MAX {
            assert_eq!(unorm8(value), (f32::from(value) / 255.0).to_bits());
        }
    }
}
