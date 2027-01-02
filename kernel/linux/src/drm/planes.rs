//! Linux 6.12 legacy plane and property queries. There is a single
//! fixed primary, exposed to clients that requested universal planes.
use super::*;

const PRIMARY: u32 = 5;
const TYPE: u32 = 6;
pub(super) const DPMS: u32 = 7;
const OBJECT_CRTC: u32 = 0xcccc_cccc;
const OBJECT_PLANE: u32 = 0xeeee_eeee;
const OBJECT_CONNECTOR: u32 = 0xc0c0_c0c0;
const ENUM_IMMUTABLE: u32 = (1 << 3) | (1 << 2);

pub(super) fn resources(
    data: &mut [u8],
    user: &mut impl UserMemory,
    state: State<'_>,
) -> Result<(), i32> {
    if state.universal && word(data, 8) >= 1 {
        write_user(user, wide(data, 0), &PRIMARY.to_le_bytes())?;
    }
    put_words(data, 8, &[u32::from(state.universal)]);
    Ok(())
}

pub(super) fn get(
    data: &mut [u8],
    user: &mut impl UserMemory,
    state: State<'_>,
) -> Result<(), i32> {
    object(word(data, 0), PRIMARY)?;
    if word(data, 20) >= 1 {
        write_user(user, wide(data, 24), &XRGB8888.to_le_bytes())?;
    }
    let fb = if state.enabled { state.active_fb } else { 0 };
    put_words(data, 4, &[if fb != 0 { CRTC_ID } else { 0 }, fb, 1, 0, 1]);
    Ok(())
}

pub(super) fn set(data: &[u8], state: State<'_>) -> Result<Action, i32> {
    object(word(data, 0), PRIMARY)?;
    if word(data, 12) != 0 {
        return Err(EINVAL);
    }
    let fb = word(data, 8);
    if fb == 0 {
        return Ok(Action::DisablePlane);
    }
    object(word(data, 4), CRTC_ID)?;
    // The UAPI stores src_h before src_w in this structure.
    let whole = [0, 0, WIDTH, HEIGHT, 0, 0, HEIGHT << 16, WIDTH << 16];
    if !state.enabled
        || whole
            .iter()
            .enumerate()
            .any(|(i, v)| word(data, 16 + i * 4) != *v)
    {
        return Err(EINVAL);
    }
    Ok(Action::SetCrtc { fb: Some(fb) })
}

pub(super) fn properties(
    data: &mut [u8],
    user: &mut impl UserMemory,
    dpms: Dpms,
) -> Result<(), i32> {
    let expected = match word(data, 20) {
        PRIMARY => OBJECT_PLANE,
        CONNECTOR_ID => OBJECT_CONNECTOR,
        CRTC_ID => OBJECT_CRTC,
        _ => return Err(ENOENT),
    };
    let kind = word(data, 24);
    if kind != 0 && kind != expected {
        return Err(ENOENT);
    }
    let entry = match expected {
        OBJECT_PLANE => Some((TYPE, 1)),
        OBJECT_CONNECTOR => Some((DPMS, dpms as u64)),
        _ => None,
    };
    if let Some((id, value)) = entry
        && word(data, 16) != 0
    {
        write_user(user, wide(data, 0), &id.to_le_bytes())?;
        write_user(user, wide(data, 8), &value.to_le_bytes())?;
    }
    put_words(data, 16, &[u32::from(entry.is_some())]);
    Ok(())
}

pub(super) fn property(data: &mut [u8], user: &mut impl UserMemory) -> Result<(), i32> {
    let (name, flags, members): (&[u8], u32, &[&[u8]]) = match word(data, 16) {
        TYPE => (
            b"type",
            ENUM_IMMUTABLE,
            &[b"Overlay", b"Primary", b"Cursor"],
        ),
        DPMS => (b"DPMS", 1 << 3, &[b"On", b"Standby", b"Suspend", b"Off"]),
        _ => return Err(ENOENT),
    };
    let count = members.len();
    let mut values = [0; 4 * 8];
    let mut enums = [0; 4 * 40];
    for (i, label) in members.iter().enumerate() {
        put_wide(&mut values, i * 8, i as u64);
        put_wide(&mut enums, i * 40, i as u64);
        let at = i * 40 + 8;
        enums[at..at + label.len()].copy_from_slice(label);
    }
    if word(data, 56) as usize >= count {
        write_user(user, wide(data, 0), &values[..count * 8])?;
    }
    if word(data, 60) as usize >= count {
        write_user(user, wide(data, 8), &enums[..count * 40])?;
    }
    put_words(data, 20, &[flags]);
    data[24..56].fill(0);
    data[24..24 + name.len()].copy_from_slice(name);
    put_words(data, 56, &[count as u32, count as u32]);
    Ok(())
}

pub(super) fn set_connector_property(data: &[u8]) -> Result<Action, i32> {
    object(word(data, 12), CONNECTOR_ID)?;
    if word(data, 8) != DPMS {
        return Err(EINVAL);
    }
    let mode = match wide(data, 0) {
        0 => Dpms::On,
        1 => Dpms::Standby,
        2 => Dpms::Suspend,
        3 => Dpms::Off,
        _ => return Err(EINVAL),
    };
    Ok(Action::SetDpms(mode))
}

/// Damage is a hint. Validate any rectangles, then refresh the entire
/// active surface. No implicit pixel writes or fill/copy annotations.
pub(super) fn dirty(data: &[u8], user: &mut impl UserMemory) -> Result<Action, i32> {
    let fb = nonzero(word(data, 0))?;
    let count = word(data, 12) as usize;
    let address = wide(data, 16);
    if word(data, 4) != 0 || count > 256 || (count == 0) != (address == 0) {
        return Err(EINVAL);
    }
    if count > 0 {
        check_range(address, count * 8)?;
        for i in 0..count {
            let mut clip = [0; 8];
            user.read(address + 8 * i as u64, &mut clip)?;
            let [x1, y1, x2, y2] =
                core::array::from_fn(|j| u16::from_le_bytes([clip[2 * j], clip[2 * j + 1]]) as u32);
            if x1 >= x2 || y1 >= y2 || x2 > WIDTH || y2 > HEIGHT {
                return Err(EINVAL);
            }
        }
    }
    Ok(Action::Dirty { fb })
}
