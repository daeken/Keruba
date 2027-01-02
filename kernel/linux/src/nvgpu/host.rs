//! R32.6.1 Tegra host1x control ioctl wire format on LP64 little-endian Linux.
//! The caller checks hardware ID bounds, owns counters, resolves poll fds and
//! schedules interruptible waits. Copy out a staged reply only after success.
//!
//! [UAPI](https://github.com/OE4T/linux-tegra-4.9/blob/24bb9fd5cc76d7358a2082cf8b8ad9753c5bd98f/nvidia/include/uapi/linux/nvhost_ioctl.h)
//! [Control handlers](https://github.com/OE4T/linux-tegra-4.9/blob/24bb9fd5cc76d7358a2082cf8b8ad9753c5bd98f/nvidia/drivers/video/tegra/host/host1x/host1x.c#L155-L233)

const EFAULT: i32 = 14;
const EINVAL: i32 = 22;
const ENOTTY: i32 = 25;
pub const MAX: usize = 32;

const fn code(direction: u32, number: u32, bytes: u32) -> u32 {
    direction << 30 | bytes << 16 | (b'H' as u32) << 8 | number
}

pub const SYNCPT_READ: u32 = code(3, 1, 8);
pub const SYNCPT_INCR: u32 = code(1, 2, 4);
pub const SYNCPT_WAIT: u32 = code(1, 3, 12);
pub const SYNCPT_WAITEX: u32 = code(3, 6, 16);
pub const SYNCPT_READ_MAX: u32 = code(3, 8, 8);
pub const SYNCPT_WAITMEX: u32 = code(3, 9, 32);
pub const POLL_FD_CREATE: u32 = code(2, 16, 8);
pub const POLL_FD_TRIGGER_EVENT: u32 = code(1, 17, 16);

/// Caller stages this many input bytes and copies out this many on success.
pub fn sizes(request: u32) -> Result<(usize, usize), i32> {
    match request {
        SYNCPT_READ | SYNCPT_READ_MAX => Ok((8, 8)),
        SYNCPT_INCR => Ok((4, 0)),
        SYNCPT_WAIT => Ok((12, 0)),
        SYNCPT_WAITEX => Ok((16, 16)),
        SYNCPT_WAITMEX => Ok((32, 32)),
        POLL_FD_CREATE => Ok((0, 8)),
        POLL_FD_TRIGGER_EVENT => Ok((16, 0)),
        _ => Err(ENOTTY),
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Point {
    pub id: u32,
    pub threshold: u32,
}

impl Point {
    /// R32 nvhost_syncpt_is_expired. Supply the software-issued maximum for
    /// host-managed counters and None for client-managed counters.
    pub fn expired(self, current: u32, issued: Option<u32>) -> bool {
        let distance = current.wrapping_sub(self.threshold);
        match issued {
            Some(max) => max.wrapping_sub(self.threshold) >= distance,
            None => distance as i32 >= 0,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Timeout {
    /// Zero checks once and returns EAGAIN if the threshold is still pending.
    Milliseconds(u32),
    Infinite,
    /// R32 LP64 narrows msecs_to_jiffies(negative) to a finite u32 budget
    /// for negative values other than the public -1 sentinel.
    Jiffies(u32),
}

impl Timeout {
    fn from_raw(raw: i32) -> Self {
        match raw {
            -1 => Self::Infinite,
            i32::MIN..=-2 => Self::Jiffies(u32::MAX - 1),
            _ => Self::Milliseconds(raw as u32),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WaitResult {
    NoCopyout,
    Value,
    Timestamped,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Operation {
    Read {
        id: u32,
    },
    ReadMax {
        id: u32,
    },
    /// The caller must check that a CPU increment is valid for this owner.
    Increment {
        id: u32,
    },
    Wait {
        point: Point,
        timeout: Timeout,
        result: WaitResult,
    },
    /// Creates an empty poll descriptor. R32 opens it O_RDWR without CLOEXEC.
    CreatePoll,
    /// Arm a one-shot notification on the given poll OFD. Completed events
    /// coalesce into a posted bit which poll consumes as POLLIN | POLLPRI.
    TriggerPoll {
        fd: i32,
        point: Point,
    },
}

pub fn decode(request: u32, data: &[u8]) -> Result<Operation, i32> {
    let (input, _) = sizes(request)?;
    let data = data.get(..input).ok_or(EFAULT)?;
    Ok(match request {
        SYNCPT_READ => Operation::Read { id: word(data, 0) },
        SYNCPT_READ_MAX => Operation::ReadMax { id: word(data, 0) },
        SYNCPT_INCR => Operation::Increment { id: word(data, 0) },
        SYNCPT_WAIT | SYNCPT_WAITEX | SYNCPT_WAITMEX => {
            let point = point(data, 0);
            // nvhost_syncpt_wait_timeout rejects ID 0 even on a host whose
            // hardware ID range for READ begins at zero.
            if point.id == 0 {
                return Err(EINVAL);
            }
            let result = match request {
                SYNCPT_WAIT => WaitResult::NoCopyout,
                SYNCPT_WAITEX => WaitResult::Value,
                _ => WaitResult::Timestamped,
            };
            Operation::Wait {
                point,
                timeout: Timeout::from_raw(word(data, 8) as i32),
                result,
            }
        }
        POLL_FD_CREATE => Operation::CreatePoll,
        POLL_FD_TRIGGER_EVENT => {
            let fd = word(data, 0) as i32;
            if fd < 0 {
                return Err(EINVAL);
            }
            Operation::TriggerPoll {
                fd,
                point: point(data, 4),
            }
        }
        _ => return Err(ENOTTY),
    })
}

/// R32 nvhost_clock_id values from nvhost_ktime.h.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum Clock {
    Monotonic = 1,
    Ptp = 2,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Timestamp {
    pub clock: Clock,
    pub nanoseconds: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Reply {
    Done,
    Value(u32),
    Timestamped { value: u32, timestamp: Timestamp },
    PollFd(i32),
}

/// Write into the original staged ioctl buffer, retaining input fields for
/// IOWR calls. WAITMEX reports seconds modulo 2^32 and a normalized remainder.
pub fn encode(request: u32, data: &mut [u8], reply: Reply) -> Result<(), i32> {
    let (_, output) = sizes(request)?;
    let data = data.get_mut(..output).ok_or(EFAULT)?;
    match (request, reply) {
        (SYNCPT_INCR | SYNCPT_WAIT | POLL_FD_TRIGGER_EVENT, Reply::Done) => {}
        (SYNCPT_READ | SYNCPT_READ_MAX, Reply::Value(value)) => put(data, 4, value),
        (SYNCPT_WAITEX, Reply::Value(value)) => put(data, 12, value),
        (SYNCPT_WAITMEX, Reply::Timestamped { value, timestamp }) => {
            put(data, 12, value);
            put(data, 16, (timestamp.nanoseconds / 1_000_000_000) as u32);
            put(data, 20, (timestamp.nanoseconds % 1_000_000_000) as u32);
            put(data, 24, timestamp.clock as u32);
        }
        (POLL_FD_CREATE, Reply::PollFd(fd)) if fd >= 0 => {
            put(data, 0, fd as u32);
            put(data, 4, 0);
        }
        _ => return Err(EINVAL),
    }
    Ok(())
}

fn point(data: &[u8], offset: usize) -> Point {
    Point {
        id: word(data, offset),
        threshold: word(data, offset + 4),
    }
}

fn word(data: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(data[offset..offset + 4].try_into().unwrap())
}

fn put(data: &mut [u8], offset: usize, value: u32) {
    data[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ioctl_numbers_sizes_and_truncation() {
        let cases = [
            (SYNCPT_READ, 0xc0084801, 8, 8),
            (SYNCPT_INCR, 0x40044802, 4, 0),
            (SYNCPT_WAIT, 0x400c4803, 12, 0),
            (SYNCPT_WAITEX, 0xc0104806, 16, 16),
            (SYNCPT_READ_MAX, 0xc0084808, 8, 8),
            (SYNCPT_WAITMEX, 0xc0204809, 32, 32),
            (POLL_FD_CREATE, 0x80084810, 0, 8),
            (POLL_FD_TRIGGER_EVENT, 0x40104811, 16, 0),
        ];
        for (request, literal, input, output) in cases {
            assert_eq!(request, literal);
            assert_eq!(sizes(request), Ok((input, output)));
            let mut data = [0x35; MAX];
            if input > 0 {
                assert_eq!(decode(request, &data[..input - 1]), Err(EFAULT));
            }
            if output > 0 {
                assert_eq!(
                    encode(request, &mut data[..output - 1], Reply::Done),
                    Err(EFAULT)
                );
                assert_eq!(data, [0x35; MAX]);
            }
            assert_eq!(sizes(request ^ (1 << 30)), Err(ENOTTY));
            assert_eq!(sizes(request ^ (1 << 16)), Err(ENOTTY));
        }
    }

    #[test]
    fn reads_report_current_or_max_and_preserve_id() {
        let mut data = [0; 8];
        for (request, op) in [
            (SYNCPT_READ, Operation::Read { id: 0 }),
            (SYNCPT_READ_MAX, Operation::ReadMax { id: 0 }),
        ] {
            data[4..].fill(0xab);
            assert_eq!(decode(request, &data), Ok(op));
            encode(request, &mut data, Reply::Value(u32::MAX)).unwrap();
            assert_eq!(data, [0, 0, 0, 0, 255, 255, 255, 255]);
        }
        assert_eq!(
            decode(SYNCPT_INCR, &9u32.to_le_bytes()),
            Ok(Operation::Increment { id: 9 })
        );
        encode(SYNCPT_INCR, &mut [], Reply::Done).unwrap();
    }

    #[test]
    fn waits_decode_signed_timeout_and_preserve_the_input() {
        let mut data = [0xae; MAX];
        let point = Point {
            id: 703,
            threshold: 0,
        };
        put(&mut data, 0, point.id);
        put(&mut data, 4, point.threshold);
        for (raw, timeout) in [
            (0i32, Timeout::Milliseconds(0)),
            (i32::MAX, Timeout::Milliseconds(i32::MAX as u32)),
            (-1, Timeout::Infinite),
            (-2, Timeout::Jiffies(u32::MAX - 1)),
            (i32::MIN, Timeout::Jiffies(u32::MAX - 1)),
        ] {
            put(&mut data, 8, raw as u32);
            for (request, result) in [
                (SYNCPT_WAIT, WaitResult::NoCopyout),
                (SYNCPT_WAITEX, WaitResult::Value),
                (SYNCPT_WAITMEX, WaitResult::Timestamped),
            ] {
                assert_eq!(
                    decode(request, &data),
                    Ok(Operation::Wait {
                        point,
                        timeout,
                        result
                    })
                );
            }
        }
        let prior = data;
        encode(SYNCPT_WAIT, &mut [], Reply::Done).unwrap();
        encode(SYNCPT_WAITEX, &mut data, Reply::Value(1)).unwrap();
        assert_eq!(&data[..12], &prior[..12]);
        assert_eq!(word(&data, 12), 1);
        assert_eq!(&data[16..], &prior[16..]);
        put(&mut data, 0, 0);
        assert_eq!(decode(SYNCPT_WAIT, &data), Err(EINVAL));
    }

    #[test]
    fn measured_timestamp_normalizes_and_wraps_only_the_seconds_word() {
        let mut data = [0xce; MAX];
        for clock in [Clock::Monotonic, Clock::Ptp] {
            let timestamp = Timestamp {
                clock,
                nanoseconds: ((1u64 << 32) + 3) * 1_000_000_000 + 999_999_999,
            };
            encode(
                SYNCPT_WAITMEX,
                &mut data,
                Reply::Timestamped {
                    value: 17,
                    timestamp,
                },
            )
            .unwrap();
            assert_eq!(&data[..12], &[0xce; 12]);
            assert_eq!(word(&data, 12), 17);
            assert_eq!(word(&data, 16), 3);
            assert_eq!(word(&data, 20), 999_999_999);
            assert_eq!(word(&data, 24), clock as u32);
            assert_eq!(&data[28..], &[0xce; 4]);
        }
    }

    #[test]
    fn poll_descriptor_and_subscription_have_different_directions() {
        assert_eq!(decode(POLL_FD_CREATE, &[]), Ok(Operation::CreatePoll));
        let mut data = [0xaa; 16];
        assert_eq!(
            encode(POLL_FD_CREATE, &mut data, Reply::PollFd(-1)),
            Err(EINVAL)
        );
        assert_eq!(data, [0xaa; 16]);
        encode(POLL_FD_CREATE, &mut data, Reply::PollFd(12)).unwrap();
        assert_eq!(&data[..8], &[12, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(&data[8..], &[0xaa; 8]);
        put(&mut data, 4, 81);
        put(&mut data, 8, u32::MAX);
        assert_eq!(
            decode(POLL_FD_TRIGGER_EVENT, &data),
            Ok(Operation::TriggerPoll {
                fd: 12,
                point: Point {
                    id: 81,
                    threshold: u32::MAX
                },
            })
        );
        encode(POLL_FD_TRIGGER_EVENT, &mut [], Reply::Done).unwrap();
        put(&mut data, 0, u32::MAX);
        assert_eq!(decode(POLL_FD_TRIGGER_EVENT, &data), Err(EINVAL));
        let unchanged = data;
        assert_eq!(encode(SYNCPT_READ, &mut data, Reply::Done), Err(EINVAL));
        assert_eq!(data, unchanged);
    }

    #[test]
    fn expired_distinguishes_host_issued_and_client_managed_points_at_wrap() {
        let point = Point {
            id: 23,
            threshold: 0,
        };
        assert!(!point.expired(u32::MAX, Some(1)));
        assert!(point.expired(0, Some(1)));
        assert!(!point.expired(u32::MAX, None));
        assert!(point.expired(1, None));
        let future = Point {
            threshold: 2,
            ..point
        };
        assert!(future.expired(u32::MAX, Some(1)));
        assert!(!future.expired(u32::MAX, None));
        assert!(future.expired(17, Some(17)));
    }
}
