//! Account for Tegra194 VSYNC edges using the hardware timestamp from head.rs.
//! The live head reports PTIMER nanoseconds in 32 ns quanta. Pixel timing
//! determines the number of edges between observations, not their timestamps.

const NS_PER_SECOND: u128 = 1_000_000_000;
const PTIMER_TICK_NS: u64 = 32;
const MAX_BRACKET_NS: u64 = 1_000_000;
// Allow 100 ppm for a measured clock relative to its nominal rate or to the
// monotonic counter. A calibration goes stale before the error can span a
// meaningful fraction of a frame.
const DRIFT_DIVISOR: u64 = 10_000;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Mode {
    htotal: u32,
    vtotal: u32,
    pixel_hz: u64,
    period_ns: u64,
}

impl Mode {
    pub fn new(htotal: u32, vtotal: u32, pixel_hz: u64) -> Option<Self> {
        if htotal == 0 || vtotal == 0 || pixel_hz == 0 {
            return None;
        }
        let frame = u128::from(htotal) * u128::from(vtotal) * NS_PER_SECOND;
        let rate = u128::from(pixel_hz);
        let period_ns = u64::try_from((frame + rate / 2) / rate).ok()?;
        if period_ns < 16 * PTIMER_TICK_NS {
            return None;
        }
        Some(Self {
            htotal,
            vtotal,
            pixel_hz,
            period_ns,
        })
    }

    /// Sum sync width, back porch, active area and front porch. The horizontal
    /// dimension occupies the low halfword and the vertical one the high half.
    pub fn from_raster(raster: [u32; 4], pixel_hz: u64) -> Option<Self> {
        if raster[2] & 0xffff == 0 || raster[2] >> 16 == 0 {
            return None;
        }
        let (htotal, vtotal) = raster.into_iter().fold((0, 0), |(h, v), value| {
            (h + (value & 0xffff), v + (value >> 16))
        });
        Self::new(htotal, vtotal, pixel_hz)
    }

    pub fn totals(self) -> (u32, u32) {
        (self.htotal, self.vtotal)
    }

    pub fn period_ns(self) -> u64 {
        self.period_ns
    }

    fn frames(self, delta_ns: u64) -> Result<u32, Error> {
        // Compare in pixel-clock units. Rounding a period before multiplying
        // it would accumulate error across many missed edges.
        let frame = u128::from(self.htotal) * u128::from(self.vtotal) * NS_PER_SECOND;
        let rate = u128::from(self.pixel_hz);
        let elapsed = u128::from(delta_ns) * rate;
        let remainder = elapsed % frame;
        let round_up = remainder >= frame.div_ceil(2);
        let frames = elapsed / frame + u128::from(round_up);
        let residual = if round_up {
            frame - remainder
        } else {
            remainder
        };
        let tolerance = u128::from(2 * PTIMER_TICK_NS + clock_drift(delta_ns)) * rate;
        if tolerance >= frame.div_ceil(4) {
            return Err(Error::AmbiguousGap);
        }
        if frames == 0 || residual > tolerance {
            return Err(Error::FramePhase);
        }
        u32::try_from(frames).map_err(|_| Error::AmbiguousGap)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Edge {
    /// The first coherent hardware stamp observed after it changed.
    pub stamp_ns: u64,
    /// A monotonic sample taken before the last read that still saw the old stamp.
    pub before_ns: u64,
    /// A monotonic sample taken after the first read that saw the new stamp.
    pub after_ns: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Vblank {
    pub sequence: u32,
    pub ns: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    InvalidBracket,
    BackwardStamp,
    BackwardMonotonic,
    FramePhase,
    AmbiguousGap,
    ClockDrift,
    Overflow,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Origin {
    stamp_ns: u64,
    ns: u64,
    error_ns: u64,
}

impl Origin {
    fn bracket(mode: Mode, edge: Edge) -> Result<Self, Error> {
        let width = edge
            .after_ns
            .checked_sub(edge.before_ns)
            .ok_or(Error::InvalidBracket)?;
        if edge.stamp_ns == 0 || width > MAX_BRACKET_NS.min(mode.period_ns / 4) {
            return Err(Error::InvalidBracket);
        }
        Ok(Self {
            stamp_ns: edge.stamp_ns,
            ns: edge.before_ns + width / 2,
            error_ns: width.div_ceil(2),
        })
    }
    fn time(self, mode: Mode, stamp_ns: u64, seen_ns: u64) -> Result<u64, Error> {
        let elapsed = stamp_ns
            .checked_sub(self.stamp_ns)
            .ok_or(Error::BackwardStamp)?;
        let estimate = self.ns.checked_add(elapsed).ok_or(Error::Overflow)?;
        let uncertainty = self.error_ns + PTIMER_TICK_NS + clock_drift(elapsed);
        if uncertainty >= mode.period_ns / 4 || estimate.saturating_sub(seen_ns) > uncertainty {
            return Err(Error::ClockDrift);
        }
        Ok(estimate.min(seen_ns))
    }
}

fn clock_drift(elapsed_ns: u64) -> u64 {
    elapsed_ns.div_ceil(DRIFT_DIVISOR)
}

/// The last verified edge and its calibrated monotonic timestamp.
pub struct Refresh {
    mode: Mode,
    origin: Origin,
    last_stamp_ns: u64,
    // Fully counted edges since the last published timestamp. Tracking
    // them does not require a recent PTIMER to monotonic calibration.
    unpublished: u32,
    last_seen_ns: u64,
    vblank: Vblank,
}

impl Refresh {
    pub fn new(mode: Mode, first: Edge, sequence: u32) -> Result<Self, Error> {
        let origin = Origin::bracket(mode, first)?;
        Ok(Self {
            mode,
            origin,
            last_stamp_ns: first.stamp_ns,
            unpublished: 0,
            last_seen_ns: first.after_ns,
            vblank: Vblank {
                sequence,
                ns: origin.ns,
            },
        })
    }

    pub fn current(&self) -> Vblank {
        self.vblank
    }

    /// Periodic scheduler sample even when no file is open. Break long
    /// intervals into measured, unambiguous gaps. Never wait for an edge,
    /// re-anchor, or manufacture an event in this path.
    pub fn maintain(&mut self, stamp_ns: u64, seen_ns: u64) -> Result<(), Error> {
        if seen_ns < self.last_seen_ns {
            return Err(Error::BackwardMonotonic);
        }
        let delta = stamp_ns
            .checked_sub(self.last_stamp_ns)
            .ok_or(Error::BackwardStamp)?;
        if delta != 0 {
            let frames = self.mode.frames(delta)?;
            self.unpublished = self.unpublished.wrapping_add(frames);
            self.last_stamp_ns = stamp_ns;
        }
        self.last_seen_ns = seen_ns;
        Ok(())
    }

    /// Read the same stamp repeatedly without producing an edge. Supply a
    /// monotonic sample taken after this register read. On discontinuity,
    /// retain the previous edge and wait for a fresh bracket before rebasing.
    pub fn observe(&mut self, stamp_ns: u64, seen_ns: u64) -> Result<Option<Vblank>, Error> {
        if seen_ns < self.last_seen_ns {
            return Err(Error::BackwardMonotonic);
        }
        let delta = stamp_ns
            .checked_sub(self.last_stamp_ns)
            .ok_or(Error::BackwardStamp)?;
        let frames = if delta == 0 {
            if self.unpublished == 0 {
                self.last_seen_ns = seen_ns;
                return Ok(None);
            }
            0
        } else {
            self.mode.frames(delta)?
        };
        let ns = self.origin.time(self.mode, stamp_ns, seen_ns)?;
        if ns <= self.vblank.ns {
            return Err(Error::ClockDrift);
        }
        Ok(Some(self.advance(stamp_ns, seen_ns, ns, frames)))
    }

    /// Renew the calibration with a distinctly observed edge. This can also
    /// recover after a counter reset. If the old hardware interval cannot be
    /// counted, credit the one observed edge and make no claim about missed
    /// edges across the discontinuity.
    pub fn rebase(&mut self, edge: Edge) -> Result<Vblank, Error> {
        let origin = Origin::bracket(self.mode, edge)?;
        if edge.after_ns < self.last_seen_ns {
            return Err(Error::BackwardMonotonic);
        }
        if edge.stamp_ns == self.last_stamp_ns || origin.ns <= self.vblank.ns {
            return Err(Error::InvalidBracket);
        }
        let frames = edge
            .stamp_ns
            .checked_sub(self.last_stamp_ns)
            .and_then(|delta| self.mode.frames(delta).ok())
            .unwrap_or(1);
        self.origin = origin;
        Ok(self.advance(edge.stamp_ns, edge.after_ns, origin.ns, frames))
    }

    fn advance(&mut self, stamp_ns: u64, seen_ns: u64, ns: u64, frames: u32) -> Vblank {
        self.last_stamp_ns = stamp_ns;
        self.last_seen_ns = seen_ns;
        let frames = frames.wrapping_add(core::mem::take(&mut self.unpublished));
        self.vblank = Vblank {
            sequence: self.vblank.sequence.wrapping_add(frames),
            ns,
        };
        self.vblank
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RASTER: [u32; 4] = [0x5002c, 0x240094, 0x4380780, 0x40058];
    const RATE: u64 = 148_350_937;
    const STAMPS: [u64; 3] = [35_585_799_136, 35_602_482_560, 35_619_165_984];
    const START: u64 = 1_000_000_000;

    fn mode() -> Mode {
        Mode::from_raster(RASTER, RATE).unwrap()
    }

    fn edge(stamp_ns: u64, ns: u64) -> Edge {
        Edge {
            stamp_ns,
            before_ns: ns - 50,
            after_ns: ns + 50,
        }
    }

    #[test]
    fn uses_timing_and_calibrates_actual_board_samples() {
        let mode = mode();
        assert_eq!(mode.totals(), (2200, 1125));
        assert_eq!(mode.period_ns(), 16_683_413);
        let mut refresh = Refresh::new(mode, edge(STAMPS[0], START), 40).unwrap();

        assert_eq!(
            refresh.current(),
            Vblank {
                sequence: 40,
                ns: START
            }
        );
        assert_eq!(refresh.observe(STAMPS[0], START + 100), Ok(None));
        let next = START + 16_683_424;
        assert_eq!(
            refresh.observe(STAMPS[1], next + 1_000),
            Ok(Some(Vblank {
                sequence: 41,
                ns: next
            }))
        );
        assert_eq!(refresh.observe(STAMPS[1], next + 2_000), Ok(None));
        assert_eq!(
            refresh.observe(STAMPS[2], next + 16_683_500),
            Ok(Some(Vblank {
                sequence: 42,
                ns: next + 16_683_424
            }))
        );
    }

    #[test]
    fn counts_missed_edges_with_tick_rounding_and_wraps_the_sequence() {
        let mode = mode();
        let mut refresh = Refresh::new(mode, edge(STAMPS[0], START), u32::MAX - 1).unwrap();
        let delta = 5 * mode.period_ns() + PTIMER_TICK_NS;
        assert_eq!(
            refresh.observe(STAMPS[0] + delta, START + delta + 1_000),
            Ok(Some(Vblank {
                sequence: 3,
                ns: START + delta
            }))
        );
    }

    #[test]
    fn rejects_bad_phase_and_recovers_from_a_counter_reset() {
        let mode = mode();
        let mut refresh = Refresh::new(mode, edge(STAMPS[0], START), 7).unwrap();
        assert_eq!(
            refresh.observe(STAMPS[0] - 32, START + 100),
            Err(Error::BackwardStamp)
        );
        assert_eq!(
            refresh.observe(STAMPS[0], START),
            Err(Error::BackwardMonotonic)
        );
        assert_eq!(
            refresh.observe(STAMPS[1] + 1_000_000, START + 18_000_000),
            Err(Error::FramePhase)
        );
        assert_eq!(
            refresh.current(),
            Vblank {
                sequence: 7,
                ns: START
            }
        );
        let reset_edge = edge(6400, START + 20_000_000);
        assert_eq!(
            refresh.rebase(reset_edge),
            Ok(Vblank {
                sequence: 8,
                ns: START + 20_000_000
            })
        );
        let next_ns = START + 20_000_000 + mode.period_ns();
        assert_eq!(
            refresh.observe(6400 + mode.period_ns(), next_ns + 1_000),
            Ok(Some(Vblank {
                sequence: 9,
                ns: next_ns
            }))
        );
    }

    #[test]
    fn bounds_calibration_error_and_renews_with_fresh_brackets() {
        let mode = mode();
        let mut refresh = Refresh::new(mode, edge(STAMPS[0], START), 5).unwrap();
        let next = START + mode.period_ns();
        assert_eq!(
            refresh.observe(STAMPS[1], next - 100_000),
            Err(Error::ClockDrift)
        );

        // Consecutive register reads can bracket one edge just before the
        // origin estimate itself. Publish an edge no later than its read.
        assert_eq!(
            refresh.observe(STAMPS[1], next - 10),
            Ok(Some(Vblank {
                sequence: 6,
                ns: next - 10
            }))
        );
        let fresh = edge(STAMPS[2], next + mode.period_ns() + 1_000);
        assert_eq!(
            refresh.rebase(fresh),
            Ok(Vblank {
                sequence: 7,
                ns: fresh.before_ns + 50
            })
        );

        let gap = mode.period_ns() * 10_000;
        assert_eq!(
            refresh.observe(fresh.stamp_ns + gap, fresh.after_ns + gap),
            Err(Error::AmbiguousGap)
        );
        assert_eq!(refresh.current().sequence, 7);
        let frame = mode.period_ns();
        let next = edge(fresh.stamp_ns + frame, fresh.after_ns + frame);
        assert_eq!(refresh.rebase(next).unwrap().sequence, 8);
        let too_wide = Edge {
            after_ns: next.before_ns + 2_000_000,
            ..next
        };
        assert_eq!(refresh.rebase(too_wide), Err(Error::InvalidBracket));
        assert_eq!(refresh.rebase(next), Err(Error::InvalidBracket));
    }

    #[test]
    fn scheduler_samples_preserve_idle_frames_across_multiple_stale_origins() {
        let m = mode();
        let mut tracker = Refresh::new(m, edge(STAMPS[0], START), u32::MAX - 1).unwrap();
        let d = m.period_ns();
        let stamp = |frame: u64| STAMPS[0] + frame * d;
        let seen = |frame: u64| START + frame * d + 1000;
        tracker.maintain(stamp(3), seen(3)).unwrap();
        tracker.maintain(stamp(3), seen(3)).unwrap();
        assert_eq!(
            tracker
                .observe(stamp(3), seen(3))
                .unwrap()
                .unwrap()
                .sequence,
            1
        );
        assert_eq!(tracker.observe(stamp(3), seen(3)), Ok(None));
        for i in 1..=180 {
            tracker.maintain(stamp(i * 60), seen(i * 60)).unwrap();
        }
        assert_eq!(tracker.current().sequence, 1);
        assert_eq!(
            tracker.observe(stamp(10_800), seen(10_800)),
            Err(Error::ClockDrift)
        );
        let next = tracker
            .rebase(edge(stamp(10_801), START + 10_801 * d))
            .unwrap();
        assert_eq!(next.sequence, 10_799);
        assert_eq!(
            tracker
                .observe(stamp(10_802), seen(10_802))
                .unwrap()
                .unwrap()
                .sequence,
            10_800
        );
    }

    #[test]
    fn requires_a_current_origin_even_when_each_observed_gap_is_unambiguous() {
        let mode = mode();
        let mut refresh = Refresh::new(mode, edge(STAMPS[0], START), 5).unwrap();
        let delta = mode.period_ns() * 1_200;
        for index in 1..=2 {
            let stamp = STAMPS[0] + delta * index;
            let seen = START + delta * index + 500;
            assert_eq!(
                refresh.observe(stamp, seen).unwrap().unwrap().sequence,
                5 + 1_200 * index as u32,
            );
        }
        let new_edge = edge(STAMPS[0] + 3 * delta, START + 3 * delta);
        assert_eq!(
            refresh.observe(new_edge.stamp_ns, new_edge.after_ns),
            Err(Error::ClockDrift)
        );
        assert_eq!(refresh.current().sequence, 2_405);
        assert_eq!(refresh.rebase(new_edge).unwrap().sequence, 3_605);
    }
}
