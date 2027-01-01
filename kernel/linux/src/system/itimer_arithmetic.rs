//! Shared process CPU deadline arithmetic for the kernel and Verus.

macro_rules! itimer_source {
    ($data:ident, $methods:ident) => {
        $data! {
            // The two Linux references report a 250 Hz virtual/profiling clock.
            pub(super) const CPU_TICK: u64 = NS_PER_SEC / 250;

            #[derive(Clone, Copy)]
            struct Timer {
                // Absolute process CPU time. A nonzero duration always adds at
                // least one tick, leaving zero available to mean disarmed.
                expires: u64,
                interval: u64,
            }
        }

        $methods! {
            impl Timer {
                fn remaining(&self, now: u64) -> (left: u64)
                [
                    ensures left as int == remaining_at(*self, now),
                ]
                {
                    if self.expires == 0 {
                        0
                    } else if self.expires <= now {
                        // Due at the next accounting sample, still armed.
                        CPU_TICK
                    } else {
                        self.expires - now
                    }
                }

                fn set(&mut self, now: u64, duration: u64, interval: u64) -> (out: ())
                [
                    ensures
                        final(self).interval as int == cap(interval as int, i64::MAX as int),
                        final(self).expires as int == initial_deadline(now, duration),
                        (final(self).expires == 0) == (duration == 0),
                ]
                {
                    // set_cpu_itimer adds a tick to the initial delay only.
                    // Retain a supplied interval even when the timer is disabled.
                    self.interval = interval.min(i64::MAX as u64);
                    self.expires = if duration == 0 {
                        0
                    } else {
                        now.saturating_add(duration.min(i64::MAX as u64))
                            .saturating_add(CPU_TICK)
                    };
                }

                fn expire(&mut self, now: u64) -> (elapsed: bool)
                [
                    ensures
                        elapsed == due(*old(self), now),
                        final(self).interval == old(self).interval,
                        final(self).expires as int
                            == if elapsed { next_deadline(*old(self)) } else { old(self).expires as int },
                ]
                {
                    if self.expires == 0 || self.expires > now {
                        return false;
                    }
                    // Like Linux, advance one period per sample. Standard signals
                    // coalesce. Never wrap the deadline or loop over missed ticks.
                    self.expires = if self.interval == 0 {
                        0
                    } else {
                        self.expires.checked_add(self.interval).unwrap_or(0)
                    };
                    true
                }
            }
        }
    };
}
