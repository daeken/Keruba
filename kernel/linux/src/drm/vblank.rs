//! Linux WAIT_VBLANK for one CRTC, with a single shared event slot.
//! https://github.com/torvalds/linux/blob/4282ca8931bb8199f569bb2bb46752b22b6b31f4/drivers/gpu/drm/drm_vblank.c
use super::{Device, EBUSY, Result, abi};

pub const WAIT_VBLANK: u32 = 0xc018_643a;
const RELATIVE: u32 = 1;
const EVENT: u32 = 0x0400_0000;
const NEXT_ON_MISS: u32 = 0x1000_0000;
const TIMEOUT_NS: u64 = 3_000_000_000;
const EINVAL: i32 = 22;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Sample {
    pub sequence: u32,
    pub ns: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Wait {
    flags: u32,
    target: u32,
    generation: u64,
    timeout: u64,
}

impl Wait {
    fn passed(self, sample: Sample) -> bool {
        sample.sequence.wrapping_sub(self.target) as i32 >= 0
    }
}

#[derive(Clone, Copy)]
pub(super) enum Event {
    Ready([u8; 32]),
    Future(Wait, u64),
    Flip {
        cookie: u64,
        sequence: u32,
        completed_ns: u64,
    },
}

impl Event {
    fn vblank(sample: Sample, cookie: u64) -> [u8; 32] {
        let mut bytes = abi::flip_event(cookie, sample.sequence, sample.ns);
        bytes[..4].copy_from_slice(&1u32.to_le_bytes()); // DRM_EVENT_VBLANK
        bytes
    }
}

impl Device {
    /// Query or arm once. Preserve the absolute target across scheduler
    /// retries and signals. Reading the input again would re-arm relative
    /// waits indefinitely and allow another thread to change the request.
    pub fn wait_vblank(
        &self,
        data: &mut [u8; 24],
        resume: Option<Wait>,
        now: u64,
    ) -> Result<Option<Wait>> {
        if self.active.is_none() || self.owner.is_none() {
            return Err(EINVAL);
        }
        let mut flags = u32::from_le_bytes(data[..4].try_into().unwrap());
        if resume.is_none() && flags & !(RELATIVE | EVENT | NEXT_ON_MISS) != 0 {
            return Err(EINVAL);
        }
        let sample = self.display.vblank()?;
        let wait = if let Some(wait) = resume {
            if wait.generation != self.generation {
                return Err(9);
            }
            wait
        } else {
            let requested = u32::from_le_bytes(data[4..8].try_into().unwrap());
            let target = if flags & RELATIVE != 0 {
                flags &= !RELATIVE;
                if requested > i32::MAX as u32 {
                    return Err(EINVAL);
                }
                sample.sequence.wrapping_add(requested)
            } else {
                requested
            };
            let mut wait = Wait {
                flags,
                target,
                generation: self.generation,
                timeout: now.saturating_add(TIMEOUT_NS),
            };
            if flags & NEXT_ON_MISS != 0 && wait.passed(sample) {
                wait.flags &= !NEXT_ON_MISS;
                wait.target = sample.sequence.wrapping_add(1);
            }
            wait
        };
        if wait.flags & EVENT != 0 {
            if self.event.get().is_some() {
                return Err(EBUSY);
            }
            let cookie = u64::from_le_bytes(data[8..16].try_into().unwrap());
            let ready = wait.passed(sample);
            self.event.set(Some(if ready {
                Event::Ready(Event::vblank(sample, cookie))
            } else {
                Event::Future(wait, cookie)
            }));
            let sequence = if ready { sample.sequence } else { wait.target };
            data[..4].copy_from_slice(&wait.flags.to_le_bytes());
            data[4..8].copy_from_slice(&sequence.to_le_bytes());
            return Ok(None);
        }
        if !wait.passed(sample) {
            return if now >= wait.timeout {
                Err(EBUSY)
            } else {
                Ok(Some(wait))
            };
        }
        data[..4].copy_from_slice(&wait.flags.to_le_bytes());
        data[4..8].copy_from_slice(&sample.sequence.to_le_bytes());
        data[8..16].copy_from_slice(&(sample.ns / 1_000_000_000).to_le_bytes());
        data[16..].copy_from_slice(&(sample.ns % 1_000_000_000 / 1_000).to_le_bytes());
        Ok(None)
    }

    /// Poll and read share one frozen observation. Never consume a pending
    /// event on a short read, an unsuccessful copyout or a readiness check.
    pub fn poll_event(&self) -> Result<Option<[u8; 32]>> {
        let ready = match self.event.get() {
            None => return Ok(None),
            Some(Event::Ready(bytes)) => return Ok(Some(bytes)),
            Some(Event::Future(wait, cookie)) => {
                let sample = self.display.vblank()?;
                if !wait.passed(sample) {
                    return Ok(None);
                }
                Event::vblank(sample, cookie)
            }
            Some(Event::Flip {
                cookie,
                sequence,
                completed_ns,
            }) => {
                // A compositor can query WAIT_VBLANK immediately after a
                // flip event. Mixing the end of a copy with the previous
                // retrace would make its presentation clock run backwards.
                // Use one observed CRTC timeline for both event types.
                let sample = match self.display.vblank() {
                    Ok(sample) if sample.ns < completed_ns => return Ok(None),
                    Ok(sample) => sample,
                    Err(95) => Sample {
                        sequence,
                        ns: completed_ns,
                    },
                    Err(e) => return Err(e),
                };
                abi::flip_event(cookie, sample.sequence, sample.ns)
            }
        };
        self.event.set(Some(Event::Ready(ready)));
        Ok(Some(ready))
    }
}
