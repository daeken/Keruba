//! Timerfd deadlines and accumulated expirations in the guest clock domains.
use super::{EAGAIN, EINVAL, POLLIN, Result};

const ABSTIME: u32 = 1;
const CANCEL_ON_SET: u32 = 2;
const ECANCELED: i32 = 125;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClockSample {
    pub monotonic: u64,
    pub realtime_offset: u64,
}

impl ClockSample {
    fn now(self, wall_clock: bool) -> u64 {
        self.monotonic
            .saturating_add(if wall_clock { self.realtime_offset } else { 0 })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TimerSpec {
    pub interval: u64,
    pub value: u64,
}

#[derive(Clone, Copy)]
pub(super) struct Timer {
    realtime: bool,
    wall_clock: bool,
    interval: u64,
    next: Option<u64>,
    ticks: u64,
    cancel_offset: Option<u64>,
    canceled: bool,
}

impl Timer {
    pub(super) fn new(clock: i32) -> Result<Self> {
        match clock {
            0 | 1 | 7 => {}
            8 | 9 => return Err(1), // CAP_WAKE_ALARM requires a suspend wakeup source.
            _ => return Err(EINVAL),
        }
        Ok(Self {
            realtime: clock == 0,
            wall_clock: false,
            interval: 0,
            next: None,
            ticks: 0,
            cancel_offset: None,
            canceled: false,
        })
    }

    pub(super) fn ready(self) -> u16 {
        if self.canceled || self.ticks != 0 {
            POLLIN
        } else {
            0
        }
    }

    pub(super) fn advance(&mut self, clock: ClockSample) -> bool {
        let was_ready = self.ready();
        let was_canceled = self.canceled;
        if let Some(offset) = self.cancel_offset
            && offset != clock.realtime_offset
        {
            self.canceled = true;
        }
        let now = clock.now(self.wall_clock);
        if let Some(deadline) = self.next
            && now >= deadline
        {
            let overdue = now - deadline;
            self.ticks = self.ticks.saturating_add(1);
            if let Some(missed) = overdue.checked_div(self.interval) {
                self.ticks = self.ticks.saturating_add(missed);
                self.next = now.checked_add(self.interval - overdue % self.interval);
            } else {
                self.next = None;
            }
        }
        (was_ready == 0 && self.ready() != 0) || (!was_canceled && self.canceled)
    }

    pub(super) fn set(
        &mut self,
        flags: u32,
        spec: TimerSpec,
        clock: ClockSample,
    ) -> Result<TimerSpec> {
        if flags & !(ABSTIME | CANCEL_ON_SET) != 0 {
            return Err(EINVAL);
        }
        self.advance(clock);
        let old = self.get(clock);
        let absolute = flags & ABSTIME != 0;
        self.interval = spec.interval;
        self.wall_clock = absolute && self.realtime;
        self.next = match spec.value {
            0 => None,
            value if absolute => Some(value),
            value => Some(clock.monotonic.saturating_add(value)),
        };
        self.ticks = 0;
        self.cancel_offset =
            (self.wall_clock && flags & CANCEL_ON_SET != 0).then_some(clock.realtime_offset);
        let canceled = core::mem::take(&mut self.canceled);
        self.advance(clock);
        if canceled && self.cancel_offset.is_some() && spec.value != 0 {
            return Err(ECANCELED);
        }
        Ok(old)
    }

    pub(super) fn get(self, clock: ClockSample) -> TimerSpec {
        TimerSpec {
            interval: self.interval,
            value: self
                .next
                .map_or(0, |next| next.saturating_sub(clock.now(self.wall_clock))),
        }
    }

    pub(super) fn read(&mut self, clock: ClockSample) -> Result<u64> {
        self.advance(clock);
        let ticks = core::mem::take(&mut self.ticks);
        if core::mem::take(&mut self.canceled) {
            self.cancel_offset = self.cancel_offset.map(|_| clock.realtime_offset);
            return Err(ECANCELED);
        }
        if ticks == 0 { Err(EAGAIN) } else { Ok(ticks) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clock(monotonic: u64, realtime_offset: u64) -> ClockSample {
        ClockSample {
            monotonic,
            realtime_offset,
        }
    }

    #[test]
    fn periodic_expirations_survive_gettime_and_accumulate_without_polling() {
        let mut timer = Timer::new(1).unwrap();
        let spec = TimerSpec {
            interval: 10,
            value: 5,
        };
        assert_eq!(timer.set(0, spec, clock(100, 0)), Ok(TimerSpec::default()));
        assert_eq!(timer.get(clock(100, 0)), spec);
        timer.advance(clock(128, 0));
        assert_eq!(timer.ready(), POLLIN);
        assert_eq!(
            timer.get(clock(128, 0)),
            TimerSpec {
                interval: 10,
                value: 7
            }
        );
        assert_eq!(timer.read(clock(138, 0)), Ok(4));
        assert_eq!(timer.read(clock(138, 0)), Err(EAGAIN));
        assert_eq!(timer.read(clock(145, 0)), Ok(1));
        assert_eq!(
            timer.set(0, TimerSpec::default(), clock(146, 0)),
            Ok(TimerSpec {
                interval: 10,
                value: 9
            })
        );
        assert_eq!(timer.get(clock(165, 0)), TimerSpec::default());
    }

    #[test]
    fn realtime_absolute_cancellation_and_relative_time_have_distinct_domains() {
        let mut real = Timer::new(0).unwrap();
        let spec = TimerSpec {
            interval: 10,
            value: 115,
        };
        assert!(
            real.set(ABSTIME | CANCEL_ON_SET, spec, clock(10, 100))
                .is_ok()
        );
        assert_eq!(real.read(clock(12, 200)), Err(ECANCELED));
        assert_eq!(real.read(clock(12, 200)), Err(EAGAIN));
        assert_eq!(real.read(clock(15, 200)), Ok(1));

        assert!(real.set(0, spec, clock(50, 200)).is_ok());
        assert_eq!(real.read(clock(50, 999)), Err(EAGAIN));
        assert_eq!(real.read(clock(165, 0)), Ok(1));

        assert!(real.set(ABSTIME, spec, clock(0, 100)).is_ok());
        real.advance(clock(20, 100));
        assert_eq!(real.read(clock(21, 80)), Ok(1));
    }
}
