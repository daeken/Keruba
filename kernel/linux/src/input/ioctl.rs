//! Linux _IOC direction/size on little-endian LP64. Scalar arguments to
//! UI_SET_*BIT, EVIOCGRAB and EVIOCREVOKE do not designate user memory.
use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IoctlLayout {
    pub input: usize,
    pub output: usize,
    variable: bool,
}

impl IoctlLayout {
    pub fn copyout(self, result: usize) -> usize {
        if self.variable {
            self.output.min(result)
        } else {
            self.output
        }
    }

    fn fixed(input: usize, output: usize) -> Self {
        Self {
            input,
            output,
            variable: false,
        }
    }

    fn variable(size: usize, limit: usize) -> Self {
        Self {
            input: 0,
            output: size.min(limit),
            variable: true,
        }
    }
}

const fn cmd(dir: u32, letter: u8, nr: u8, size: u32) -> u32 {
    dir << 30 | size << 16 | (letter as u32) << 8 | nr as u32
}

pub(crate) const UCREATE: u32 = cmd(0, b'U', 1, 0);
pub(crate) const UDESTROY: u32 = cmd(0, b'U', 2, 0);
const USETUP: u32 = cmd(1, b'U', 3, 92);
const UEV: u32 = cmd(1, b'U', 100, 4);
const UKEY: u32 = cmd(1, b'U', 101, 4);
const UREL: u32 = cmd(1, b'U', 102, 4);
const ULED: u32 = cmd(1, b'U', 105, 4);
const UPROP: u32 = cmd(1, b'U', 110, 4);
const UVERSION: u32 = cmd(2, b'U', 45, 4);
const VERSION: u32 = cmd(2, b'E', 1, 4);
const ID: u32 = cmd(2, b'E', 2, 8);
const REPEAT: u32 = cmd(2, b'E', 3, 8);
const GRAB: u32 = cmd(1, b'E', 0x90, 4);
const REVOKE: u32 = cmd(1, b'E', 0x91, 4);
const CLOCK: u32 = cmd(1, b'E', 0xa0, 4);

fn nr(request: u32) -> u8 {
    request as u8
}
fn size(request: u32) -> usize {
    ((request >> 16) & 0x3fff) as usize
}

fn read_nr(request: u32, class: u8) -> Option<u8> {
    (request >> 30 == 2 && (request >> 8) as u8 == class).then_some(nr(request))
}

fn event_layout(request: u32) -> Result<IoctlLayout, i32> {
    match request {
        VERSION => return Ok(IoctlLayout::fixed(0, 4)),
        ID => return Ok(IoctlLayout::fixed(0, 8)),
        REPEAT => return Err(38), // ENOSYS when EV_REP is absent
        GRAB | REVOKE => return Ok(IoctlLayout::fixed(0, 0)),
        CLOCK => return Ok(IoctlLayout::fixed(4, 0)),
        _ => (),
    }
    let limit = match read_nr(request, b'E') {
        Some(6) => 81,                // name plus terminator
        Some(7 | 8) => return Err(2), // no phys or uniq string
        Some(0x18 | 0x21) => 96,      // KEY_MAX = 0x2ff
        Some(0x35) => 16,             // FF_MAX = 0x7f
        Some(9 | 0x19..=0x1b | 0x20 | 0x22..=0x25 | 0x31 | 0x32) => 8,
        _ => return Err(EINVAL),
    };
    Ok(IoctlLayout::variable(size(request), limit))
}

fn control_layout(request: u32) -> Result<IoctlLayout, i32> {
    match request {
        UCREATE | UDESTROY | UEV | UKEY | UREL | ULED | UPROP => Ok(IoctlLayout::fixed(0, 0)),
        USETUP => Ok(IoctlLayout::fixed(92, 0)),
        UVERSION => Ok(IoctlLayout::fixed(0, 4)),
        _ if read_nr(request, b'U') == Some(44) => Ok(IoctlLayout::variable(size(request), 26)),
        _ => Err(EINVAL),
    }
}

fn word(dst: &mut [u8], value: u32) -> Result<usize, i32> {
    dst[..4].copy_from_slice(&value.to_ne_bytes());
    Ok(0)
}

fn string(dst: &mut [u8], bytes: &[u8]) -> Result<usize, i32> {
    let n = dst.len().min(bytes.len());
    dst[..n].copy_from_slice(&bytes[..n]);
    if n < dst.len() {
        dst[n] = 0;
        Ok(n + 1)
    } else {
        Ok(n)
    }
}

fn bits(out: &mut [u8], words: &[u64]) -> Result<usize, i32> {
    // The kernel copy count is limited by the size of the capability map.
    out.fill(0);
    for (dst, w) in out.chunks_mut(8).zip(words) {
        dst.copy_from_slice(&w.to_ne_bytes()[..dst.len()]);
    }
    Ok(out.len())
}

impl Hub {
    /// Staging sizes are capped at kernel field/bitmap lengths even if the
    /// caller requests a much larger variable-length buffer.
    pub fn ioctl_layout(&self, ofd: usize, request: u32) -> Result<IoctlLayout, i32> {
        if self.is_control(ofd) {
            return control_layout(request);
        }
        let r = self.reader(ofd).ok_or(9)?;
        self.readers[r].index.ok_or(ENODEV)?;
        event_layout(request)
    }

    /// On success copy layout.copyout(return_value) bytes back to userspace.
    pub fn ioctl(
        &mut self,
        ofd: usize,
        request: u32,
        arg: usize,
        buf: &mut [u8],
    ) -> Result<usize, i32> {
        let layout = self.ioctl_layout(ofd, request)?;
        let data = buf.get_mut(..layout.input.max(layout.output)).ok_or(14)?;
        if let Some(c) = self.control(ofd) {
            self.control_ioctl(c, request, arg, data)
        } else {
            let r = self.reader(ofd).ok_or(9)?;
            self.event_ioctl(r, request, arg, data)
        }
    }

    fn control_ioctl(
        &mut self,
        c: usize,
        req: u32,
        arg: usize,
        data: &mut [u8],
    ) -> Result<usize, i32> {
        match req {
            UVERSION => return word(data, 5),
            UCREATE => {
                self.create(c)?;
                return Ok(0);
            }
            UDESTROY => {
                self.undo_create(self.controls[c].ofd);
                self.controls[c].setup = Metadata::empty();
                return Ok(0);
            }
            _ if read_nr(req, b'U') == Some(44) => {
                let d = self.controls[c].device.as_ref().ok_or(2)?;
                let mut buf = [0; 25]; // input plus at most 20 decimal digits
                buf[..5].copy_from_slice(b"input");
                let mut n = d.meta.input_number;
                let mut end = buf.len();
                loop {
                    end -= 1;
                    buf[end] = b'0' + (n % 10) as u8;
                    n /= 10;
                    if n == 0 {
                        break;
                    }
                }
                let digits = buf.len() - end;
                buf.copy_within(end.., 5);
                return string(data, &buf[..5 + digits]);
            }
            _ => (),
        }
        let control = &mut self.controls[c];
        if control.device.is_some() {
            return Err(EINVAL);
        }
        let meta = &mut control.setup;
        match req {
            USETUP => {
                if data[8] == 0 || data[88..92] != [0; 4] {
                    return Err(EINVAL);
                }
                for (id, pair) in meta.id.iter_mut().zip(data[..8].chunks_exact(2)) {
                    *id = u16::from_ne_bytes(pair.try_into().unwrap());
                }
                meta.name.copy_from_slice(&data[8..88]);
            }
            UEV if matches!(arg, 0 | 1 | 2 | 17) => meta.events |= 1 << arg,
            UKEY if arg < 768 => meta.keys[arg / 64] |= 1 << (arg % 64),
            UREL if arg < 16 => meta.rel |= 1 << arg,
            ULED if arg < 16 => meta.leds |= 1 << arg,
            UPROP if arg < 32 => meta.props |= 1 << arg,
            _ => return Err(EINVAL),
        }
        Ok(0)
    }

    fn event_ioctl(
        &mut self,
        r: usize,
        req: u32,
        arg: usize,
        data: &mut [u8],
    ) -> Result<usize, i32> {
        let index = self.readers[r].index.ok_or(ENODEV)?;
        let c = self.owner(index).ok_or(ENODEV)?;
        let d = self.controls[c].device.as_mut().ok_or(ENODEV)?;
        match req {
            VERSION => return word(data, 0x10001),
            ID => {
                for (dst, value) in data.chunks_exact_mut(2).zip(d.meta.id) {
                    dst.copy_from_slice(&value.to_ne_bytes());
                }
                return Ok(0);
            }
            REVOKE => {
                if arg != 0 {
                    return Err(EINVAL);
                }
                self.revoke_reader(r);
                return Ok(0);
            }
            GRAB => {
                let ofd = self.readers[r].ofd;
                if arg != 0 {
                    if d.grabbed.is_some() {
                        return Err(EBUSY);
                    }
                    d.grabbed = Some(ofd);
                } else if d.grabbed == Some(ofd) {
                    d.grabbed = None;
                } else {
                    return Err(EINVAL);
                }
                return Ok(0);
            }
            CLOCK => {
                let clock = i32::from_ne_bytes(data[..4].try_into().unwrap());
                if !matches!(clock, 0 | 1 | 7) {
                    return Err(EINVAL);
                }
                let reader = &mut self.readers[r];
                if reader.clock != clock {
                    reader.clock = clock;
                    if !reader.queue.is_empty() {
                        reader.frame(&[], true, self.time);
                    }
                }
                return Ok(0);
            }
            _ => (),
        }
        match nr(req) {
            6 => string(data, d.meta.name()),
            9 => bits(data, d.meta.bitmap(Bitmap::Properties)),
            0x18 => bits(data, &d.pressed),
            0x19 => bits(data, core::slice::from_ref(&d.lit)),
            0x1a | 0x1b => bits(data, &[]),
            0x20 => bits(data, d.meta.bitmap(Bitmap::Events)),
            n => bits(data, d.meta.bitmap(Bitmap::Codes(u16::from(n - 0x20)))),
        }
    }
}
