//! Linux AArch64 V4L2 UAPI for the HD60 Pro's single-planar read interface.
//! Struct sizes and offsets follow `<linux/videodev2.h>` on little-endian LP64.

const EINVAL: i32 = 22;
const ENOTTY: i32 = 25;

pub const MAX: usize = 208; // sizeof(struct v4l2_format)
const G_FMT: u32 = iowr(4, MAX);
const S_FMT: u32 = iowr(5, MAX);
const TRY_FMT: u32 = iowr(64, MAX);
const QUERYCAP: u32 = ior(0, 104);
const ENUM_FMT: u32 = iowr(2, 64);
const G_PARM: u32 = iowr(21, 204);
const S_PARM: u32 = iowr(22, 204);
const ENUMINPUT: u32 = iowr(26, 80);
const G_INPUT: u32 = ior(38, 4);
const S_INPUT: u32 = iowr(39, 4);
const ENUM_FRAMESIZES: u32 = iowr(74, 44);
const ENUM_FRAMEINTERVALS: u32 = iowr(75, 52);

const fn ior(number: u32, size: usize) -> u32 {
    2 << 30 | (size as u32) << 16 | (b'V' as u32) << 8 | number
}

const fn iowr(number: u32, size: usize) -> u32 {
    ior(number, size) | 1 << 30
}

const VIDEO_CAPTURE: u32 = 1; // also the v4l2_buf_type value
const EXT_PIX_FORMAT: u32 = 0x0020_0000;
const READWRITE: u32 = 0x0100_0000;
const DEVICE_CAPS: u32 = 0x8000_0000;
const I420: u32 = u32::from_le_bytes(*b"YU12");
const FIELD_NONE: u32 = 1;
const REC709: u32 = 3;
const PIX_FMT_PRIV_MAGIC: u32 = 0xfeed_cafe;
const YCBCR_709: u32 = 2;
const LIM_RANGE: u32 = 2;
const XFER_709: u32 = 1;
const CAMERA: u32 = 2;
const DISCRETE: u32 = 1;
const FPS: u32 = 60;
const DRIVER_VERSION: u32 = 6 << 16 | 12 << 8 | 121; // Keruba's Linux ABI release

/// User-copy lengths (input prefix, complete output struct), in bytes.
/// Match the entire ioctl number including its direction and AArch64 size.
pub fn sizes(request: u32) -> Result<(usize, usize), i32> {
    let output = ((request >> 16) & 0x3fff) as usize;
    let input = match request {
        QUERYCAP | G_INPUT => 0,
        ENUMINPUT | S_INPUT | G_FMT | G_PARM => 4,
        ENUM_FMT | ENUM_FRAMESIZES => 8,
        ENUM_FRAMEINTERVALS => 16,
        S_FMT | TRY_FMT | S_PARM => output,
        _ => return Err(ENOTTY),
    };
    Ok((input, output))
}

fn word(data: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(data[offset..][..4].try_into().unwrap())
}

fn put_words(data: &mut [u8], offset: usize, words: &[u32]) {
    for (slot, word) in data[offset..].chunks_exact_mut(4).zip(words) {
        slot.copy_from_slice(&word.to_le_bytes());
    }
}

fn put_text(data: &mut [u8], offset: usize, text: &[u8]) {
    data[offset..][..text.len()].copy_from_slice(text);
}

/// Validate the copied input and encode a reply for the current HDMI mode.
/// Setting format or stream parameters returns the single available value.
pub fn ioctl(request: u32, width: u16, height: u16, data: &mut [u8; MAX]) -> Result<(), i32> {
    sizes(request)?;
    let valid_mode = matches!((width, height), (1920, 1080) | (1280, 720));
    let (width, height) = (u32::from(width), u32::from(height));
    let valid = match request {
        ENUMINPUT | S_INPUT => word(data, 0) == 0,
        ENUM_FMT => word(data, 0) == 0 && word(data, 4) == VIDEO_CAPTURE,
        G_FMT | S_FMT | TRY_FMT => word(data, 0) == VIDEO_CAPTURE && valid_mode,
        G_PARM | S_PARM => word(data, 0) == VIDEO_CAPTURE,
        ENUM_FRAMESIZES => valid_mode && word(data, 0) == 0 && word(data, 4) == I420,
        ENUM_FRAMEINTERVALS => {
            valid_mode
                && word(data, 0) == 0
                && word(data, 4) == I420
                && word(data, 8) == width
                && word(data, 12) == height
        }
        _ => true,
    };
    if !valid {
        return Err(EINVAL);
    }

    // These UAPI structs include padding, reserved words and unused union arms.
    data.fill(0);
    match request {
        QUERYCAP => {
            put_text(data, 0, b"keruba-hd60");
            put_text(data, 16, b"Elgato Game Capture HD60 Pro");
            put_text(data, 48, b"PCI:0005:01:00.0");
            let caps = VIDEO_CAPTURE | READWRITE | EXT_PIX_FORMAT;
            put_words(data, 80, &[DRIVER_VERSION, caps | DEVICE_CAPS, caps]);
        }
        ENUMINPUT => {
            put_text(data, 4, b"HDMI");
            put_words(data, 36, &[CAMERA]);
        }
        G_INPUT | S_INPUT => {} // only input 0
        ENUM_FMT => {
            put_words(data, 4, &[VIDEO_CAPTURE]);
            put_text(data, 12, b"Planar YUV 4:2:0");
            put_words(data, 44, &[I420]);
        }
        G_FMT | S_FMT | TRY_FMT => {
            put_words(data, 0, &[VIDEO_CAPTURE]);
            // The v4l2_format union starts at 8, aligned for its pointer arm.
            put_words(
                data,
                8,
                &[
                    width,
                    height,
                    I420,
                    FIELD_NONE,
                    width, // Y stride; U and V each use half that stride
                    width * height * 3 / 2,
                    REC709,
                    PIX_FMT_PRIV_MAGIC,
                    0, // flags
                    YCBCR_709,
                    LIM_RANGE,
                    XFER_709,
                ],
            );
        }
        ENUM_FRAMESIZES => put_words(data, 4, &[I420, DISCRETE, width, height]),
        ENUM_FRAMEINTERVALS => put_words(data, 4, &[I420, width, height, DISCRETE, 1, FPS]),
        G_PARM | S_PARM => {
            // The period follows the HDMI source. Leave TIMEPERFRAME clear
            // because applications cannot change it. Read uses one frame.
            put_words(data, 0, &[VIDEO_CAPTURE, 0, 0, 1, FPS, 0, 1]);
        }
        _ => unreachable!(), // sizes() matched the complete request above.
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ioctl_codes_and_wire_sizes_match_aarch64_videodev2_h() {
        let requests = [
            (QUERYCAP, 0x8068_5600, (0, 104)),
            (ENUMINPUT, 0xc050_561a, (4, 80)),
            (G_INPUT, 0x8004_5626, (0, 4)),
            (S_INPUT, 0xc004_5627, (4, 4)),
            (ENUM_FMT, 0xc040_5602, (8, 64)),
            (G_FMT, 0xc0d0_5604, (4, 208)),
            (TRY_FMT, 0xc0d0_5640, (208, 208)),
            (S_FMT, 0xc0d0_5605, (208, 208)),
            (ENUM_FRAMESIZES, 0xc02c_564a, (8, 44)),
            (ENUM_FRAMEINTERVALS, 0xc034_564b, (16, 52)),
            (G_PARM, 0xc0cc_5615, (4, 204)),
            (S_PARM, 0xc0cc_5616, (204, 204)),
        ];
        for (request, uapi, copy) in requests {
            assert_eq!(request, uapi);
            assert_eq!(sizes(uapi), Ok(copy));
        }
    }

    #[test]
    fn advertises_only_the_capture_read_api_and_one_hdmi_input() {
        let mut data = [0xa5; MAX];
        assert_eq!(ioctl(QUERYCAP, 1920, 1080, &mut data), Ok(()));
        assert_eq!(&data[..12], b"keruba-hd60\0");
        assert_eq!(&data[16..45], b"Elgato Game Capture HD60 Pro\0");
        assert_eq!(&data[48..65], b"PCI:0005:01:00.0\0");
        assert_eq!(word(&data, 80), 0x0006_0c79);
        assert_eq!(word(&data, 84), 0x8120_0001);
        assert_eq!(word(&data, 88), 0x0120_0001);
        assert_eq!(&data[92..], &[0; MAX - 92]);

        for request in [ENUMINPUT, G_INPUT, S_INPUT] {
            data.fill(0xa5);
            put_words(&mut data, 0, &[0]);
            assert_eq!(ioctl(request, 1920, 1080, &mut data), Ok(()));
            assert_eq!(word(&data, 0), 0);
            if request == ENUMINPUT {
                assert_eq!(&data[4..9], b"HDMI\0");
                assert_eq!(word(&data, 36), 2);
                assert_eq!(&data[40..], &[0; MAX - 40]);
            } else {
                assert_eq!(data, [0; MAX]);
            }
        }
    }

    #[test]
    fn format_requests_return_the_current_native_i420_layout() {
        for (width, height, bytes) in [(1920, 1080, 3_110_400), (1280, 720, 1_382_400)] {
            for request in [G_FMT, S_FMT, TRY_FMT] {
                let mut data = [0xa5; MAX];
                put_words(&mut data, 0, &[1]);
                assert_eq!(ioctl(request, width, height, &mut data), Ok(()));
                let words: [u32; 14] = core::array::from_fn(|i| word(&data, i * 4));
                assert_eq!(
                    words,
                    [
                        1,
                        0,
                        width.into(),
                        height.into(),
                        0x3231_5559,
                        1,
                        width.into(),
                        bytes,
                        3,
                        0xfeed_cafe,
                        0,
                        2,
                        2,
                        1,
                    ]
                );
                assert_eq!(&data[56..], &[0; MAX - 56]);
            }
        }
    }

    #[test]
    fn enumerates_only_current_size_interval_and_format() {
        for (width, height) in [(1920, 1080), (1280, 720)] {
            let (w, h) = (u32::from(width), u32::from(height));
            let mut data = [0xa5; MAX];
            put_words(&mut data, 0, &[0, 1]);
            assert_eq!(ioctl(ENUM_FMT, width, height, &mut data), Ok(()));
            assert_eq!(&data[12..28], b"Planar YUV 4:2:0");
            assert_eq!(word(&data, 44), I420);
            assert_eq!(&data[48..], &[0; MAX - 48]);

            data.fill(0xa5);
            put_words(&mut data, 0, &[0, I420]);
            assert_eq!(ioctl(ENUM_FRAMESIZES, width, height, &mut data), Ok(()));
            let size: [u32; 5] = core::array::from_fn(|i| word(&data, i * 4));
            assert_eq!(size, [0, I420, 1, w, h]);
            assert_eq!(&data[20..], &[0; MAX - 20]);

            data.fill(0xa5);
            put_words(&mut data, 0, &[0, I420, w, h]);
            assert_eq!(ioctl(ENUM_FRAMEINTERVALS, width, height, &mut data), Ok(()));
            let interval: [u32; 7] = core::array::from_fn(|i| word(&data, i * 4));
            assert_eq!(interval, [0, I420, w, h, 1, 1, 60]);
            assert_eq!(&data[28..], &[0; MAX - 28]);
        }
    }

    #[test]
    fn stream_parameters_report_fixed_rate_without_rate_control() {
        for request in [G_PARM, S_PARM] {
            let mut data = [0xa5; MAX];
            put_words(&mut data, 0, &[1, 0, 0, 1001, 30_000]);
            assert_eq!(ioctl(request, 1920, 1080, &mut data), Ok(()));
            let params: [u32; 7] = core::array::from_fn(|i| word(&data, i * 4));
            assert_eq!(params, [1, 0, 0, 1, 60, 0, 1]);
            assert_eq!(&data[28..], &[0; MAX - 28]);
        }
    }

    #[test]
    fn differentiates_invalid_selectors_from_unsupported_operations() {
        for (request, selectors) in [
            (ENUMINPUT, [1, 0, 0, 0]),
            (S_INPUT, [1, 0, 0, 0]),
            (ENUM_FMT, [1, 1, 0, 0]),
            (ENUM_FMT, [0, 9, 0, 0]),
            (TRY_FMT, [9, 0, 0, 0]),
            (S_PARM, [9, 0, 0, 0]),
            (ENUM_FRAMESIZES, [1, I420, 0, 0]),
            (ENUM_FRAMESIZES, [0, 0, 0, 0]),
            (ENUM_FRAMEINTERVALS, [1, I420, 1920, 1080]),
            (ENUM_FRAMEINTERVALS, [0, I420, 1280, 720]),
        ] {
            let mut data = [0xa5; MAX];
            put_words(&mut data, 0, &selectors);
            let original = data;
            assert_eq!(ioctl(request, 1920, 1080, &mut data), Err(EINVAL));
            assert_eq!(data, original);
        }
        let mut data = [0; MAX];
        put_words(&mut data, 0, &[1]);
        assert_eq!(ioctl(G_FMT, 640, 480, &mut data), Err(EINVAL));
        for request in [0, 0x4004_5612, iowr(4, 204)] {
            assert_eq!(sizes(request), Err(ENOTTY));
            assert_eq!(ioctl(request, 1920, 1080, &mut data), Err(ENOTTY));
        }
    }
}
