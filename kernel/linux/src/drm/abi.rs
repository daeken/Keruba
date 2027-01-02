//! Linux 6.12 little-endian LP64 DRM UAPI for one fixed HDMI CRTC.
//!
//! https://github.com/torvalds/linux/blob/v6.12/include/uapi/drm/drm.h
//! https://github.com/torvalds/linux/blob/v6.12/include/uapi/drm/drm_mode.h
//! https://github.com/torvalds/linux/blob/v6.12/include/uapi/drm/drm_fourcc.h
//!
//! Connector dimensions and subpixel order are unknown. The nominal mode
//! describes 1080p60. Presentation and ownership are handled by the caller.

#[path = "planes.rs"]
mod planes;

const ENOENT: i32 = 2;
const EFAULT: i32 = 14;
const EINVAL: i32 = 22;
const ENOTTY: i32 = 25;
const EOVERFLOW: i32 = 75;

pub const CRTC_ID: u32 = 1;
pub const ENCODER_ID: u32 = 2;
pub const CONNECTOR_ID: u32 = 3;
pub const BOOT_FB_ID: u32 = 4;
pub const WIDTH: u32 = 1920;
pub const HEIGHT: u32 = 1080;
pub const XRGB8888: u32 = u32::from_le_bytes(*b"XR24");
pub const ABGR8888: u32 = u32::from_le_bytes(*b"AB24");
pub const XBGR8888: u32 = u32::from_le_bytes(*b"XB24");

const MODE_SIZE: usize = 68;
const CRTC_SIZE: usize = 104;
const FB2_SIZE: usize = 104;
const DUMB_SIZE: usize = 32;
const MAP_SIZE: usize = 16;
const FB_SIZE: usize = 28;

pub const MAX: usize = CRTC_SIZE;

pub const VERSION: u32 = iowr(0x00, 64);
pub const GET_UNIQUE: u32 = iowr(0x01, 16);
pub const SET_CLIENT_CAP: u32 = ioctl_code(1, 0x0d, 16);
pub const SET_CONNECTOR_PROPERTY: u32 = iowr(0xab, 16);
pub const CURSOR: u32 = iowr(0xa3, 28);
pub const GET_PROPERTY: u32 = iowr(0xaa, 64);
pub const DIRTY_FB: u32 = iowr(0xb1, 24);
pub const GET_PLANE_RESOURCES: u32 = iowr(0xb5, 16);
pub const GET_PLANE: u32 = iowr(0xb6, 32);
pub const SET_PLANE: u32 = iowr(0xb7, 48);
pub const OBJECT_GET_PROPERTIES: u32 = iowr(0xb9, 32);
pub const GET_GAMMA: u32 = iowr(0xa4, 32);
pub const SET_GAMMA: u32 = iowr(0xa5, 32);
pub const GEM_CLOSE: u32 = ioctl_code(1, 0x09, 8);
pub const GET_CAP: u32 = iowr(0x0c, 16);
pub const SET_MASTER: u32 = ioctl_code(0, 0x1e, 0);
pub const DROP_MASTER: u32 = ioctl_code(0, 0x1f, 0);
pub const GET_RESOURCES: u32 = iowr(0xa0, 64);
pub const GET_CRTC: u32 = iowr(0xa1, CRTC_SIZE);
pub const SET_CRTC: u32 = iowr(0xa2, CRTC_SIZE);
pub const GET_ENCODER: u32 = iowr(0xa6, 20);
pub const GET_CONNECTOR: u32 = iowr(0xa7, 80);
pub const ADD_FB: u32 = iowr(0xae, FB_SIZE);
pub const REMOVE_FB: u32 = iowr(0xaf, 4);
pub const PAGE_FLIP: u32 = iowr(0xb0, 24);
pub const CREATE_DUMB: u32 = iowr(0xb2, DUMB_SIZE);
pub const MAP_DUMB: u32 = iowr(0xb3, MAP_SIZE);
pub const DESTROY_DUMB: u32 = iowr(0xb4, 4);
pub const ADD_FB2: u32 = iowr(0xb8, FB2_SIZE);
pub const CLOSE_FB: u32 = iowr(0xd0, 8);

const fn ioctl_code(direction: u32, number: u32, size: usize) -> u32 {
    (direction << 30) | ((size as u32) << 16) | ((b'd' as u32) << 8) | number
}

const fn iowr(number: u32, size: usize) -> u32 {
    ioctl_code(3, number, size)
}

/// Exact top-level copy lengths. Nested user ranges use UserMemory.
pub fn sizes(request: u32) -> Result<(usize, usize), i32> {
    let size = ((request >> 16) & 0x3fff) as usize;
    match request {
        GET_UNIQUE
        | GET_PROPERTY
        | SET_CONNECTOR_PROPERTY
        | CURSOR
        | DIRTY_FB
        | GET_PLANE_RESOURCES
        | GET_PLANE
        | SET_PLANE
        | OBJECT_GET_PROPERTIES
        | GET_GAMMA
        | SET_GAMMA
        | VERSION
        | GET_CAP
        | GET_RESOURCES
        | GET_CRTC
        | SET_CRTC
        | GET_ENCODER
        | GET_CONNECTOR
        | ADD_FB
        | REMOVE_FB
        | CLOSE_FB
        | PAGE_FLIP
        | CREATE_DUMB
        | MAP_DUMB
        | DESTROY_DUMB
        | ADD_FB2 => Ok((size, size)),
        GEM_CLOSE | SET_CLIENT_CAP => Ok((size, 0)),
        SET_MASTER | DROP_MASTER => Ok((0, 0)),
        _ => Err(ENOTTY),
    }
}

pub trait UserMemory {
    fn read(&mut self, addr: u64, out: &mut [u8]) -> Result<(), i32>;
    fn write(&mut self, addr: u64, bytes: &[u8]) -> Result<(), i32>;
}

/// Legacy connector request. The three low-power modes blank this fixed head.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum Dpms {
    On = 0,
    Standby = 1,
    Suspend = 2,
    Off = 3,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct State<'a> {
    pub clock_khz: u32,
    pub active_fb: u32,
    pub enabled: bool,
    pub universal: bool,
    pub dpms: Dpms,
    /// Framebuffer IDs visible in the current file's resource list.
    pub framebuffers: &'a [u32],
}

impl State<'_> {
    pub const BOOT: Self = Self {
        clock_khz: 148_500,
        active_fb: BOOT_FB_ID,
        enabled: true,
        universal: false,
        dpms: Dpms::On,
        framebuffers: &[],
    };
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Action {
    Complete,
    Universal(bool),
    DisablePlane,
    DisableCursor,
    SetDpms(Dpms),
    Dirty {
        fb: u32,
    },
    Gamma {
        set: bool,
        pointers: [u64; 3],
    },
    SetMaster,
    DropMaster,
    /// None disables the CRTC. BOOT_FB_ID selects the original image.
    SetCrtc {
        fb: Option<u32>,
    },
    CreateDumb {
        width: u32,
        height: u32,
        bpp: u32,
    },
    MapDumb {
        handle: u32,
    },
    DestroyDumb {
        handle: u32,
    },
    CloseGem {
        handle: u32,
    },
    AddFb {
        width: u32,
        height: u32,
        pitch: u32,
        format: u32,
        handle: u32,
    },
    RemoveFb {
        fb: u32,
    },
    CloseFb {
        fb: u32,
    },
    PageFlip {
        fb: u32,
        event: Option<u64>,
    },
}

/// Query the static topology or decode an action that still requires owner
/// and object checks. Mutable replies are filled by the caller after success.
pub fn ioctl(
    request: u32,
    bytes: &mut [u8],
    user: &mut impl UserMemory,
    state: State<'_>,
) -> Result<Action, i32> {
    let (input, output) = sizes(request)?;
    let data = bytes.get_mut(..input.max(output)).ok_or(EINVAL)?;
    match request {
        VERSION => version(data, user)?,
        GET_UNIQUE => put_wide(data, 0, 0),
        SET_CLIENT_CAP => {
            if wide(data, 0) != 2 || wide(data, 8) > 1 {
                return Err(EINVAL);
            }
            return Ok(Action::Universal(wide(data, 8) == 1));
        }
        GET_PLANE_RESOURCES => planes::resources(data, user, state)?,
        GET_PLANE => planes::get(data, user, state)?,
        SET_PLANE => return planes::set(data, state),
        GET_PROPERTY => planes::property(data, user)?,
        OBJECT_GET_PROPERTIES => planes::properties(data, user, state.dpms)?,
        SET_CONNECTOR_PROPERTY => return planes::set_connector_property(data),
        CURSOR => {
            object(word(data, 4), CRTC_ID)?;
            let flags = word(data, 0);
            if flags == 0 || flags & !3 != 0 {
                return Err(EINVAL);
            }
            // A BO request with handle zero withdraws the cursor. Position
            // belongs to MOVE, and dimensions describe a supplied BO.
            if flags != 1 || word(data, 24) != 0 {
                return Err(95); // EOPNOTSUPP: this head has no cursor plane.
            }
            return Ok(Action::DisableCursor);
        }
        DIRTY_FB => return planes::dirty(data, user),
        GET_GAMMA | SET_GAMMA => {
            object(word(data, 0), CRTC_ID)?;
            if word(data, 4) != 256 {
                return Err(EINVAL);
            }
            let pointers = [wide(data, 8), wide(data, 16), wide(data, 24)];
            for addr in pointers {
                check_range(addr, 512)?;
            }
            return Ok(Action::Gamma {
                set: request == SET_GAMMA,
                pointers,
            });
        }
        GET_CAP => get_cap(data)?,
        GET_RESOURCES => resources(data, user, state.framebuffers)?,
        GET_CRTC => get_crtc(data, state)?,
        GET_ENCODER => {
            object(word(data, 0), ENCODER_ID)?;
            put_words(data, 4, &[2, if state.enabled { CRTC_ID } else { 0 }, 1, 0]);
        }
        GET_CONNECTOR => connector(data, user, state)?,
        SET_MASTER => return Ok(Action::SetMaster),
        DROP_MASTER => return Ok(Action::DropMaster),
        SET_CRTC => return set_crtc(data, user, state),
        CREATE_DUMB => {
            let height = word(data, 0);
            let width = word(data, 4);
            let bpp = word(data, 8);
            if word(data, 12) != 0 {
                return Err(EINVAL);
            }
            super::buffers::layout(width, height, bpp)?;
            return Ok(Action::CreateDumb { width, height, bpp });
        }
        MAP_DUMB => {
            return Ok(Action::MapDumb {
                handle: nonzero(word(data, 0))?,
            });
        }
        DESTROY_DUMB => {
            return Ok(Action::DestroyDumb {
                handle: nonzero(word(data, 0))?,
            });
        }
        GEM_CLOSE => {
            return Ok(Action::CloseGem {
                handle: nonzero(word(data, 0))?,
            });
        }
        ADD_FB | ADD_FB2 => return add_fb(request, data),
        REMOVE_FB => {
            return Ok(Action::RemoveFb {
                fb: nonzero(word(data, 0))?,
            });
        }
        CLOSE_FB => {
            if word(data, 4) != 0 {
                return Err(EINVAL);
            }
            return Ok(Action::CloseFb { fb: word(data, 0) });
        }
        PAGE_FLIP => {
            object(word(data, 0), CRTC_ID)?;
            let flags = word(data, 8);
            if !state.enabled || flags & !1 != 0 || word(data, 12) != 0 {
                return Err(EINVAL);
            }
            return Ok(Action::PageFlip {
                fb: nonzero(word(data, 4))?,
                event: (flags == 1).then(|| wide(data, 16)),
            });
        }
        _ => unreachable!(), // sizes matched the complete request.
    }
    Ok(Action::Complete)
}

fn word(data: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(data[at..at + 4].try_into().unwrap())
}

fn wide(data: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(data[at..at + 8].try_into().unwrap())
}

fn put_words(data: &mut [u8], at: usize, words: &[u32]) {
    for (slot, word) in data[at..].chunks_exact_mut(4).zip(words) {
        slot.copy_from_slice(&word.to_le_bytes());
    }
}

fn put_wide(data: &mut [u8], at: usize, value: u64) {
    data[at..at + 8].copy_from_slice(&value.to_le_bytes());
}

fn object(id: u32, expected: u32) -> Result<(), i32> {
    if id == expected { Ok(()) } else { Err(ENOENT) }
}

fn nonzero(id: u32) -> Result<u32, i32> {
    if id == 0 { Err(ENOENT) } else { Ok(id) }
}

fn check_range(addr: u64, len: usize) -> Result<(), i32> {
    if addr == 0 || addr.checked_add(len as u64).is_none() {
        Err(EFAULT)
    } else {
        Ok(())
    }
}

fn write_user(user: &mut impl UserMemory, addr: u64, bytes: &[u8]) -> Result<(), i32> {
    check_range(addr, bytes.len())?;
    user.write(addr, bytes)
}

fn version(data: &mut [u8], user: &mut impl UserMemory) -> Result<(), i32> {
    for (at, text) in [
        (16, b"keruba".as_slice()),
        (32, b"0".as_slice()),
        (48, b"Keruba Xavier HDMI".as_slice()),
    ] {
        let addr = wide(data, at + 8);
        let copy = wide(data, at).min(text.len() as u64) as usize;
        if addr != 0 && copy != 0 {
            write_user(user, addr, &text[..copy])?;
        }
        put_wide(data, at, text.len() as u64);
    }
    put_words(data, 0, &[1, 0, 0, 0]);
    Ok(())
}

fn get_cap(data: &mut [u8]) -> Result<(), i32> {
    let value = match wide(data, 0) {
        1 | 6 | 0x12 => 1, // dumb, monotonic event clock, event CRTC ID
        3 => 24,           // preferred depth of XRGB8888
        5 => {
            if cfg!(keruba_gv11b_gr) {
                3
            } else {
                0
            }
        } // PRIME import and export
        2 | 4 | 7..=9 | 0x10 | 0x11 | 0x13..=0x15 => 0,
        _ => return Err(EINVAL),
    };
    put_wide(data, 8, value);
    Ok(())
}

fn resources(data: &mut [u8], user: &mut impl UserMemory, fbs: &[u32]) -> Result<(), i32> {
    let fb_count = u32::try_from(fbs.len()).map_err(|_| EOVERFLOW)?;
    for (index, ids) in [fbs, &[CRTC_ID], &[CONNECTOR_ID], &[ENCODER_ID]]
        .into_iter()
        .enumerate()
    {
        let count = (word(data, 32 + 4 * index) as usize).min(ids.len());
        if count != 0 {
            let ptr = wide(data, 8 * index);
            check_range(ptr, count.checked_mul(4).ok_or(EOVERFLOW)?)?;
            for (i, id) in ids[..count].iter().enumerate() {
                user.write(ptr + (i as u64) * 4, &id.to_le_bytes())?;
            }
        }
    }
    put_words(data, 32, &[fb_count, 1, 1, 1, WIDTH, WIDTH, HEIGHT, HEIGHT]);
    Ok(())
}

fn mode(clock_khz: u32) -> [u8; MODE_SIZE] {
    let mut data = [0; MODE_SIZE];
    put_words(&mut data, 0, &[clock_khz]);
    for (slot, value) in data[4..24].chunks_exact_mut(2).zip([
        WIDTH as u16,
        2008,
        2052,
        2200,
        0,
        HEIGHT as u16,
        1084,
        1089,
        1125,
        0,
    ]) {
        slot.copy_from_slice(&value.to_le_bytes());
    }
    put_words(&mut data, 24, &[60, 5, 0x48]);
    data[36..45].copy_from_slice(b"1920x1080");
    data
}

fn get_crtc(data: &mut [u8], state: State<'_>) -> Result<(), i32> {
    object(word(data, 12), CRTC_ID)?;
    data.fill(0);
    put_words(data, 12, &[CRTC_ID]);
    put_words(data, 28, &[256]);
    if state.enabled {
        put_words(data, 16, &[state.active_fb, 0, 0, 256, 1]);
        data[36..36 + MODE_SIZE].copy_from_slice(&mode(state.clock_khz));
    }
    Ok(())
}

fn connector(data: &mut [u8], user: &mut impl UserMemory, state: State<'_>) -> Result<(), i32> {
    object(word(data, 48), CONNECTOR_ID)?;
    if word(data, 40) != 0 {
        write_user(user, wide(data, 0), &ENCODER_ID.to_le_bytes())?;
    }
    if word(data, 32) != 0 {
        write_user(user, wide(data, 8), &mode(state.clock_khz))?;
    }
    if word(data, 36) >= 1 {
        write_user(user, wide(data, 16), &planes::DPMS.to_le_bytes())?;
        write_user(user, wide(data, 24), &(state.dpms as u64).to_le_bytes())?;
    }
    put_words(
        data,
        32,
        &[
            1,
            1,
            1,
            if state.enabled { ENCODER_ID } else { 0 },
            CONNECTOR_ID,
            11, // HDMI-A
            1,  // connector type index
            1,  // connected
            0,
            0,
            0, // unknown subpixel order
            0,
        ],
    );
    Ok(())
}

fn set_crtc(data: &[u8], user: &mut impl UserMemory, state: State<'_>) -> Result<Action, i32> {
    object(word(data, 12), CRTC_ID)?;
    let connectors = word(data, 8);
    if word(data, 32) == 0 {
        if connectors != 0 {
            return Err(EINVAL);
        }
        return Ok(Action::SetCrtc { fb: None });
    }

    let requested_mode = &data[36..];
    let fixed = mode(state.clock_khz);
    if connectors != 1
        || word(data, 20) != 0
        || word(data, 24) != 0
        || requested_mode[..24] != fixed[..24]
        || word(requested_mode, 28) != word(&fixed, 28)
    {
        return Err(EINVAL);
    }
    let request_fb = word(data, 16);
    let fb = nonzero(if request_fb == u32::MAX && state.enabled {
        state.active_fb
    } else if request_fb == u32::MAX {
        0
    } else {
        request_fb
    })?;
    let addr = wide(data, 0);
    let mut id = [0; 4];
    check_range(addr, id.len())?;
    user.read(addr, &mut id)?;
    object(u32::from_le_bytes(id), CONNECTOR_ID)?;
    Ok(Action::SetCrtc { fb: Some(fb) })
}

fn add_fb(request: u32, data: &[u8]) -> Result<Action, i32> {
    let width = word(data, 4);
    let height = word(data, 8);
    let (format, handle, pitch) = if request == ADD_FB {
        if word(data, 16) != 32 || word(data, 20) != 24 {
            return Err(EINVAL);
        }
        (XRGB8888, word(data, 24), word(data, 12))
    } else {
        if word(data, 16) != 0
            || !matches!(word(data, 12), XRGB8888 | ABGR8888 | XBGR8888)
            || [24, 28, 32, 40, 44, 48, 52, 56, 60, 64]
                .into_iter()
                .any(|at| word(data, at) != 0)
        {
            return Err(EINVAL);
        }
        (word(data, 12), word(data, 20), word(data, 36))
    };
    if (width, height) != (WIDTH, HEIGHT) || pitch < WIDTH * 4 || !pitch.is_multiple_of(4) {
        return Err(EINVAL);
    }
    Ok(Action::AddFb {
        width,
        height,
        pitch,
        format,
        handle: nonzero(handle)?,
    })
}

/// Complete CREATE_DUMB after allocating an object.
pub fn dumb_created(bytes: &mut [u8], handle: u32, pitch: u32, size: u64) -> Result<(), i32> {
    let data = bytes.get_mut(..DUMB_SIZE).ok_or(EINVAL)?;
    put_words(data, 16, &[handle, pitch]);
    put_wide(data, 24, size);
    Ok(())
}

/// Complete MAP_DUMB with an opaque mmap offset for this file.
pub fn dumb_mapped(bytes: &mut [u8], offset: u64) -> Result<(), i32> {
    let data = bytes.get_mut(..MAP_SIZE).ok_or(EINVAL)?;
    put_wide(data, 8, offset);
    Ok(())
}

/// Complete either ADDFB request after creating the framebuffer ID.
pub fn fb_added(bytes: &mut [u8], id: u32) -> Result<(), i32> {
    let data = bytes.get_mut(..FB_SIZE).ok_or(EINVAL)?;
    put_words(data, 0, &[id]);
    Ok(())
}

/// Serialize one DRM_EVENT_FLIP_COMPLETE using the caller's monotonic clock.
pub fn flip_event(user_data: u64, sequence: u32, now_ns: u64) -> [u8; 32] {
    let mut data = [0; 32];
    put_words(&mut data, 0, &[2, 32]);
    put_wide(&mut data, 8, user_data);
    put_words(
        &mut data,
        16,
        &[
            (now_ns / 1_000_000_000) as u32,
            (now_ns % 1_000_000_000 / 1_000) as u32,
            sequence,
            CRTC_ID,
        ],
    );
    data
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: u64 = 0x1234_5678_0000;
    struct User([u8; 192]);

    impl User {
        fn span(addr: u64, len: usize) -> Result<core::ops::Range<usize>, i32> {
            let off = addr.checked_sub(BASE).ok_or(EFAULT)?;
            let end = off.checked_add(len as u64).ok_or(EFAULT)?;
            if end > 192 {
                return Err(EFAULT);
            }
            Ok(off as usize..end as usize)
        }
    }

    impl UserMemory for User {
        fn read(&mut self, addr: u64, out: &mut [u8]) -> Result<(), i32> {
            out.copy_from_slice(&self.0[Self::span(addr, out.len())?]);
            Ok(())
        }

        fn write(&mut self, addr: u64, bytes: &[u8]) -> Result<(), i32> {
            self.0[Self::span(addr, bytes.len())?].copy_from_slice(bytes);
            Ok(())
        }
    }

    #[test]
    fn linux_lp64_ioctl_codes_and_top_level_sizes() {
        for (request, code, lengths) in [
            (VERSION, 0xc040_6400, (64, 64)),
            (GET_UNIQUE, 0xc010_6401, (16, 16)),
            (SET_CLIENT_CAP, 0x4010_640d, (16, 0)),
            (GET_PROPERTY, 0xc040_64aa, (64, 64)),
            (SET_CONNECTOR_PROPERTY, 0xc010_64ab, (16, 16)),
            (CURSOR, 0xc01c_64a3, (28, 28)),
            (DIRTY_FB, 0xc018_64b1, (24, 24)),
            (GET_PLANE_RESOURCES, 0xc010_64b5, (16, 16)),
            (GET_PLANE, 0xc020_64b6, (32, 32)),
            (SET_PLANE, 0xc030_64b7, (48, 48)),
            (OBJECT_GET_PROPERTIES, 0xc020_64b9, (32, 32)),
            (GET_GAMMA, 0xc020_64a4, (32, 32)),
            (SET_GAMMA, 0xc020_64a5, (32, 32)),
            (GEM_CLOSE, 0x4008_6409, (8, 0)),
            (GET_CAP, 0xc010_640c, (16, 16)),
            (SET_MASTER, 0x641e, (0, 0)),
            (DROP_MASTER, 0x641f, (0, 0)),
            (GET_RESOURCES, 0xc040_64a0, (64, 64)),
            (GET_CRTC, 0xc068_64a1, (104, 104)),
            (SET_CRTC, 0xc068_64a2, (104, 104)),
            (GET_ENCODER, 0xc014_64a6, (20, 20)),
            (GET_CONNECTOR, 0xc050_64a7, (80, 80)),
            (ADD_FB, 0xc01c_64ae, (28, 28)),
            (REMOVE_FB, 0xc004_64af, (4, 4)),
            (PAGE_FLIP, 0xc018_64b0, (24, 24)),
            (CREATE_DUMB, 0xc020_64b2, (32, 32)),
            (MAP_DUMB, 0xc010_64b3, (16, 16)),
            (DESTROY_DUMB, 0xc004_64b4, (4, 4)),
            (ADD_FB2, 0xc068_64b8, (104, 104)),
            (CLOSE_FB, 0xc008_64d0, (8, 8)),
        ] {
            assert_eq!(request, code);
            assert_eq!(sizes(request), Ok(lengths));
        }
        let mut user = User([0; 192]);
        let mut too_short = [0; MAX - 1];
        assert_eq!(
            ioctl(GET_CRTC, &mut too_short, &mut user, State::BOOT),
            Err(EINVAL)
        );
        assert_eq!(sizes(VERSION ^ (1 << 16)), Err(ENOTTY));
        assert_eq!(sizes(VERSION ^ (1 << 30)), Err(ENOTTY));
    }

    #[test]
    fn closefb_decodes_the_id_and_requires_zero_padding() {
        let mut user = User([0; 192]);
        let mut request = [0u8; 8];
        request[..4].copy_from_slice(&0x1234_u32.to_le_bytes());
        assert_eq!(
            ioctl(CLOSE_FB, &mut request, &mut user, State::BOOT),
            Ok(Action::CloseFb { fb: 0x1234 })
        );
        request[7] = 1;
        assert_eq!(
            ioctl(CLOSE_FB, &mut request, &mut user, State::BOOT),
            Err(EINVAL)
        );
    }

    #[test]
    fn version_strings_are_counted_and_capabilities_are_truthful() {
        let mut user = User([0xaa; 192]);
        let mut request = [0; 64];
        assert_eq!(
            ioctl(VERSION, &mut request, &mut user, State::BOOT),
            Ok(Action::Complete)
        );
        assert_eq!(
            (word(&request, 0), wide(&request, 16), wide(&request, 32)),
            (1, 6, 1)
        );
        assert_eq!(user.0, [0xaa; 192]);

        put_wide(&mut request, 16, 4);
        put_wide(&mut request, 24, BASE + 3);
        assert_eq!(
            ioctl(VERSION, &mut request, &mut user, State::BOOT),
            Ok(Action::Complete)
        );
        assert_eq!(wide(&request, 16), 6);
        assert_eq!(&user.0[2..8], b"\xaakeru\xaa");
        put_wide(&mut request, 24, u64::MAX - 1);
        assert_eq!(
            ioctl(VERSION, &mut request, &mut user, State::BOOT),
            Err(EFAULT)
        );

        let prime = if cfg!(keruba_gv11b_gr) { 3 } else { 0 };
        for (cap, value) in [(1, 1), (3, 24), (5, prime), (6, 1), (0x10, 0), (0x12, 1)] {
            put_wide(&mut request, 0, cap);
            assert_eq!(
                ioctl(GET_CAP, &mut request, &mut user, State::BOOT),
                Ok(Action::Complete)
            );
            assert_eq!(wide(&request, 8), value);
        }
        put_wide(&mut request, 0, u64::MAX);
        assert_eq!(
            ioctl(GET_CAP, &mut request, &mut user, State::BOOT),
            Err(EINVAL)
        );
    }

    #[test]
    fn universal_plane_is_only_listed_on_request_and_has_a_real_primary_type() {
        let mut user = User([0xaa; 192]);
        let mut bytes = [0; MAX];
        put_wide(&mut bytes, 0, 2);
        put_wide(&mut bytes, 8, 1);
        assert_eq!(
            ioctl(SET_CLIENT_CAP, &mut bytes, &mut user, State::BOOT),
            Ok(Action::Universal(true))
        );
        put_wide(&mut bytes, 0, BASE);
        ioctl(GET_PLANE_RESOURCES, &mut bytes, &mut user, State::BOOT).unwrap();
        assert_eq!(word(&bytes, 8), 0);
        assert_eq!(user.0[0], 0xaa);
        let state = State {
            universal: true,
            ..State::BOOT
        };
        put_words(&mut bytes, 8, &[1]);
        ioctl(GET_PLANE_RESOURCES, &mut bytes, &mut user, state).unwrap();
        assert_eq!(word(&bytes, 8), 1);
        let id = word(&user.0, 0);
        assert_eq!(id, 5);

        bytes.fill(0);
        put_words(&mut bytes, 0, &[id]);
        ioctl(GET_PLANE, &mut bytes, &mut user, state).unwrap();
        assert_eq!(
            [4, 8, 12, 16, 20].map(|i| word(&bytes, i)),
            [CRTC_ID, BOOT_FB_ID, 1, 0, 1]
        );
        put_wide(&mut bytes, 24, BASE);
        ioctl(GET_PLANE, &mut bytes, &mut user, state).unwrap();
        assert_eq!(word(&user.0, 0), XRGB8888);

        bytes.fill(0);
        put_wide(&mut bytes, 0, BASE);
        put_wide(&mut bytes, 8, BASE + 8);
        put_words(&mut bytes, 16, &[1, id, 0xeeee_eeee]);
        ioctl(OBJECT_GET_PROPERTIES, &mut bytes, &mut user, state).unwrap();
        let property = word(&user.0, 0);
        assert_eq!((word(&bytes, 16), property, wide(&user.0, 8)), (1, 6, 1));
        put_words(&mut bytes, 16, &[property]);
        put_wide(&mut bytes, 8, BASE + 24);
        ioctl(GET_PROPERTY, &mut bytes, &mut user, state).unwrap();
        assert_eq!(&bytes[24..29], b"type\0");
        assert_eq!(
            (word(&bytes, 20), word(&bytes, 56), word(&bytes, 60)),
            (12, 3, 3)
        );
        ioctl(GET_PROPERTY, &mut bytes, &mut user, state).unwrap();
        assert_eq!(wide(&user.0, 64), 1);
        assert_eq!(&user.0[72..80], b"Primary\0");
    }

    #[test]
    fn dpms_is_a_mutable_connector_enum_with_full_width_values() {
        let mut user = User([0xaa; 192]);
        let mut req = [0; MAX];
        let state = State {
            dpms: Dpms::Suspend,
            ..State::BOOT
        };
        put_words(&mut req, 20, &[CONNECTOR_ID, 0]); // OBJECT_ANY is valid.
        ioctl(OBJECT_GET_PROPERTIES, &mut req, &mut user, state).unwrap();
        assert_eq!(word(&req, 16), 1);
        put_wide(&mut req, 0, BASE);
        put_wide(&mut req, 8, BASE + 8);
        ioctl(OBJECT_GET_PROPERTIES, &mut req, &mut user, state).unwrap();
        assert_eq!((word(&user.0, 0), wide(&user.0, 8)), (planes::DPMS, 2));

        req.fill(0);
        put_words(&mut req, 16, &[planes::DPMS]);
        ioctl(GET_PROPERTY, &mut req, &mut user, state).unwrap();
        assert_eq!(&req[24..29], b"DPMS\0");
        assert_eq!([20, 56, 60].map(|at| word(&req, at)), [8, 4, 4]);
        put_wide(&mut req, 0, BASE);
        put_wide(&mut req, 8, BASE + 32);
        ioctl(GET_PROPERTY, &mut req, &mut user, state).unwrap();
        for (i, name) in [b"On\0".as_slice(), b"Standby\0", b"Suspend\0", b"Off\0"]
            .iter()
            .enumerate()
        {
            let at = 32 + i * 40;
            assert_eq!(wide(&user.0, at), i as u64);
            assert_eq!(wide(&user.0, 8 * i), i as u64);
            assert_eq!(&user.0[at + 8..at + 8 + name.len()], *name);
        }
        for mode in [Dpms::On, Dpms::Standby, Dpms::Suspend, Dpms::Off] {
            put_wide(&mut req, 0, mode as u64);
            put_words(&mut req, 8, &[planes::DPMS, CONNECTOR_ID]);
            assert_eq!(
                ioctl(SET_CONNECTOR_PROPERTY, &mut req, &mut user, state),
                Ok(Action::SetDpms(mode))
            );
        }
        put_wide(&mut req, 0, 1 << 32);
        assert_eq!(
            ioctl(SET_CONNECTOR_PROPERTY, &mut req, &mut user, state),
            Err(EINVAL)
        );
        put_wide(&mut req, 0, 0);
        put_words(&mut req, 8, &[planes::DPMS, CRTC_ID]);
        assert_eq!(
            ioctl(SET_CONNECTOR_PROPERTY, &mut req, &mut user, state),
            Err(ENOENT)
        );
        put_words(&mut req, 8, &[6, CONNECTOR_ID]); // A plane property.
        assert_eq!(
            ioctl(SET_CONNECTOR_PROPERTY, &mut req, &mut user, state),
            Err(EINVAL)
        );
    }

    #[test]
    fn legacy_cursor_only_accepts_withdrawing_a_bo_from_the_fixed_crtc() {
        let mut user = User([0; 192]);
        let mut req = [0; 28];
        put_words(&mut req, 0, &[1, CRTC_ID]);
        assert_eq!(
            ioctl(CURSOR, &mut req, &mut user, State::BOOT),
            Ok(Action::DisableCursor)
        );
        put_words(&mut req, 24, &[23]);
        assert_eq!(ioctl(CURSOR, &mut req, &mut user, State::BOOT), Err(95));
        for (flags, err) in [(0, EINVAL), (4, EINVAL), (2, 95), (3, 95)] {
            put_words(&mut req, 0, &[flags]);
            assert_eq!(ioctl(CURSOR, &mut req, &mut user, State::BOOT), Err(err));
        }
        put_words(&mut req, 0, &[1, CONNECTOR_ID]);
        assert_eq!(ioctl(CURSOR, &mut req, &mut user, State::BOOT), Err(ENOENT));
    }

    #[test]
    fn primary_plane_source_layout_damage_and_gamma_pointers() {
        let mut user = User([0; 192]);
        let mut data = [0; MAX];
        put_words(
            &mut data,
            0,
            &[
                5,
                1,
                9,
                0,
                0,
                0,
                WIDTH,
                HEIGHT,
                0,
                0,
                HEIGHT << 16,
                WIDTH << 16,
            ],
        );
        assert_eq!(
            ioctl(SET_PLANE, &mut data, &mut user, State::BOOT),
            Ok(Action::SetCrtc { fb: Some(9) })
        );
        put_words(&mut data, 40, &[WIDTH << 16, HEIGHT << 16]);
        assert_eq!(
            ioctl(SET_PLANE, &mut data, &mut user, State::BOOT),
            Err(EINVAL)
        );
        put_words(&mut data, 8, &[0]);
        assert_eq!(
            ioctl(SET_PLANE, &mut data, &mut user, State::BOOT),
            Ok(Action::DisablePlane)
        );
        data.fill(0);
        put_words(&mut data, 0, &[16, 0, 0, 1]);
        put_wide(&mut data, 16, BASE);
        put_words(&mut user.0, 4, &[WIDTH | HEIGHT << 16]);
        assert_eq!(
            ioctl(DIRTY_FB, &mut data, &mut user, State::BOOT),
            Ok(Action::Dirty { fb: 16 })
        );
        put_words(&mut user.0, 4, &[(WIDTH + 1) | HEIGHT << 16]);
        assert_eq!(
            ioctl(DIRTY_FB, &mut data, &mut user, State::BOOT),
            Err(EINVAL)
        );
        put_words(&mut data, 0, &[CRTC_ID, 256]);
        assert_eq!(
            ioctl(SET_GAMMA, &mut data, &mut user, State::BOOT),
            Err(EFAULT)
        );
        for i in 1..=3 {
            put_wide(&mut data, 8 * i, BASE + 512 * i as u64);
        }
        assert_eq!(
            ioctl(SET_GAMMA, &mut data, &mut user, State::BOOT),
            Ok(Action::Gamma {
                set: true,
                pointers: [BASE + 512, BASE + 1024, BASE + 1536]
            })
        );
    }

    #[test]
    fn two_call_resources_and_connector_match_libdrm() {
        let mut user = User([0xaa; 192]);
        let mut request = [0; MAX];
        let state = State {
            framebuffers: &[35, 36],
            ..State::BOOT
        };
        assert_eq!(
            ioctl(GET_RESOURCES, &mut request, &mut user, state),
            Ok(Action::Complete)
        );
        assert_eq!(word(&request, 32), 2);
        assert_eq!(word(&request, 36), 1);
        assert_eq!(word(&request, 40), 1);
        assert_eq!(word(&request, 44), 1);
        assert_eq!(user.0, [0xaa; 192]);
        for (index, ptr) in [BASE, BASE + 8, BASE + 12, BASE + 16]
            .into_iter()
            .enumerate()
        {
            put_wide(&mut request, index * 8, ptr);
        }
        put_words(&mut request, 32, &[1]); // GETRESOURCES writes a short prefix.
        assert_eq!(
            ioctl(GET_RESOURCES, &mut request, &mut user, state),
            Ok(Action::Complete)
        );
        assert_eq!(word(&user.0, 0), 35);
        assert_eq!(word(&user.0, 4), 0xaaaa_aaaa);
        assert_eq!(word(&user.0, 8), 1);
        assert_eq!(word(&user.0, 12), 3);
        assert_eq!(word(&user.0, 16), 2);

        request.fill(0);
        put_words(&mut request, 48, &[3]);
        assert_eq!(
            ioctl(GET_CONNECTOR, &mut request, &mut user, state),
            Ok(Action::Complete)
        );
        assert_eq!(word(&request, 32), 1);
        assert_eq!(word(&request, 36), 1);
        assert_eq!(word(&request, 40), 1);
        assert_eq!(
            (word(&request, 52), word(&request, 56), word(&request, 60)),
            (11, 1, 1)
        );
        put_wide(&mut request, 0, BASE + 20);
        put_wide(&mut request, 8, BASE + 32);
        put_wide(&mut request, 16, BASE + 104);
        put_wide(&mut request, 24, BASE + 112);
        assert_eq!(
            ioctl(GET_CONNECTOR, &mut request, &mut user, state),
            Ok(Action::Complete)
        );
        assert_eq!(word(&user.0, 104), planes::DPMS);
        assert_eq!(wide(&user.0, 112), state.dpms as u64);
        assert_eq!(word(&user.0, 20), 2);
        assert_eq!(word(&user.0, 32), 148_500);
        assert_eq!(&user.0[36..40], &[0x80, 0x07, 0xd8, 0x07]);
        assert_eq!(&user.0[68..77], b"1920x1080");

        put_words(&mut request, 0, &[2]);
        assert_eq!(
            ioctl(GET_ENCODER, &mut request, &mut user, state),
            Ok(Action::Complete)
        );
        assert_eq!(
            (word(&request, 4), word(&request, 8), word(&request, 12)),
            (2, 1, 1)
        );
    }

    #[test]
    fn setcrtc_restores_boot_and_accepts_disable() {
        let mut user = User([0; 192]);
        let mut request = [0; MAX];
        put_words(&mut request, 12, &[1]);
        assert_eq!(
            ioctl(GET_CRTC, &mut request, &mut user, State::BOOT),
            Ok(Action::Complete)
        );
        assert_eq!((word(&request, 16), word(&request, 32)), (4, 1));
        put_wide(&mut request, 0, BASE);
        put_words(&mut request, 8, &[1]);
        put_words(&mut user.0, 0, &[3]);
        assert_eq!(
            ioctl(SET_CRTC, &mut request, &mut user, State::BOOT),
            Ok(Action::SetCrtc {
                fb: Some(BOOT_FB_ID)
            })
        );
        put_words(&mut request, 16, &[u32::MAX]);
        let active = State {
            active_fb: 36,
            ..State::BOOT
        };
        assert_eq!(
            ioctl(SET_CRTC, &mut request, &mut user, active),
            Ok(Action::SetCrtc { fb: Some(36) })
        );
        put_words(&mut request, 36, &[148_352]);
        assert_eq!(
            ioctl(SET_CRTC, &mut request, &mut user, active),
            Err(EINVAL)
        );
        put_words(&mut request, 32, &[0]);
        assert_eq!(
            ioctl(SET_CRTC, &mut request, &mut user, active),
            Err(EINVAL)
        );
        put_words(&mut request, 8, &[0]);
        assert_eq!(
            ioctl(SET_CRTC, &mut request, &mut user, active),
            Ok(Action::SetCrtc { fb: None })
        );

        let disabled = State {
            enabled: false,
            ..active
        };
        assert_eq!(
            ioctl(GET_CRTC, &mut request, &mut user, disabled),
            Ok(Action::Complete)
        );
        assert_eq!((word(&request, 16), word(&request, 32)), (0, 0));
        assert_eq!(&request[36..], &[0; MODE_SIZE]);
    }

    #[test]
    fn dumb_and_framebuffer_commands_decode_their_distinct_layouts() {
        let mut user = User([0; 192]);
        let mut request = [0; MAX];
        put_words(&mut request, 0, &[1080, 1920, 32, 0]);
        assert_eq!(
            ioctl(CREATE_DUMB, &mut request, &mut user, State::BOOT),
            Ok(Action::CreateDumb {
                width: 1920,
                height: 1080,
                bpp: 32,
            })
        );
        assert_eq!(dumb_created(&mut request, 17, 7680, 8_294_400), Ok(()));
        assert_eq!(
            (word(&request, 16), word(&request, 20), wide(&request, 24)),
            (17, 7680, 8_294_400)
        );
        assert_eq!(
            dumb_created(&mut request[..31], 17, 7680, 8_294_400),
            Err(EINVAL)
        );

        request.fill(0);
        put_words(&mut request, 0, &[17]);
        assert_eq!(
            ioctl(MAP_DUMB, &mut request, &mut user, State::BOOT),
            Ok(Action::MapDumb { handle: 17 })
        );
        assert_eq!(dumb_mapped(&mut request, 0x1234_0000_1000), Ok(()));
        assert_eq!(wide(&request, 8), 0x1234_0000_1000);

        request.fill(0);
        put_words(&mut request, 4, &[1920, 1080, 7680, 32, 24, 17]);
        assert_eq!(
            ioctl(ADD_FB, &mut request, &mut user, State::BOOT),
            Ok(Action::AddFb {
                width: 1920,
                height: 1080,
                pitch: 7680,
                format: XRGB8888,
                handle: 17,
            })
        );
        assert_eq!(fb_added(&mut request, 64), Ok(()));
        assert_eq!(word(&request, 0), 64);

        request.fill(0);
        put_words(&mut request, 4, &[1920, 1080, ABGR8888, 0, 17]);
        put_words(&mut request, 36, &[7680]);
        assert_eq!(
            ioctl(ADD_FB2, &mut request, &mut user, State::BOOT),
            Ok(Action::AddFb {
                width: 1920,
                height: 1080,
                pitch: 7680,
                format: ABGR8888,
                handle: 17,
            })
        );
        put_words(&mut request, 24, &[18]);
        assert_eq!(
            ioctl(ADD_FB2, &mut request, &mut user, State::BOOT),
            Err(EINVAL)
        );
        put_words(&mut request, 24, &[0]);
        put_words(&mut request, 52, &[4]);
        assert_eq!(
            ioctl(ADD_FB2, &mut request, &mut user, State::BOOT),
            Err(EINVAL)
        );
    }

    #[test]
    fn flip_flags_and_event_payload_follow_linux_layout() {
        let mut user = User([0; 192]);
        let mut request = [0; 24];
        put_words(&mut request, 0, &[1, 64, 1, 0]);
        put_wide(&mut request, 16, 0x0123_4567_89ab_cdef);
        assert_eq!(
            ioctl(PAGE_FLIP, &mut request, &mut user, State::BOOT),
            Ok(Action::PageFlip {
                fb: 64,
                event: Some(0x0123_4567_89ab_cdef)
            })
        );
        put_words(&mut request, 8, &[2]);
        assert_eq!(
            ioctl(PAGE_FLIP, &mut request, &mut user, State::BOOT),
            Err(EINVAL)
        );
        put_words(&mut request, 8, &[1, 5]);
        assert_eq!(
            ioctl(PAGE_FLIP, &mut request, &mut user, State::BOOT),
            Err(EINVAL)
        );
        let event = flip_event(0x0123_4567_89ab_cdef, 19, 18_987_654_321);
        assert_eq!((word(&event, 0), word(&event, 4)), (2, 32));
        assert_eq!(wide(&event, 8), 0x0123_4567_89ab_cdef);
        assert_eq!(
            (
                word(&event, 16),
                word(&event, 20),
                word(&event, 24),
                word(&event, 28)
            ),
            (18, 987_654, 19, 1)
        );
    }
}
