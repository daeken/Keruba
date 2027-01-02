//! GR storage is pinned in low DMA memory. Reserve one physical pair for
//! Nouveau's two channels, or enough for every R32 lane of a Tegra VM.
//! The reservation survives a GPU stop. Its owner must close before any of
//! its pairs can be recycled, including pairs that have never been run.
use super::{LANES, Result};

const MAX_PAIRS: usize = LANES as usize / 2;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Reservation {
    owner: usize,
    slots: [usize; MAX_PAIRS],
    count: usize,
}

impl Reservation {
    pub fn find(live: &[Option<Self>], owner: usize) -> Option<Self> {
        live.iter().flatten().find(|r| r.owner == owner).copied()
    }

    /// Choose all slots before powering the engine or publishing the primary
    /// slot. The dispatcher serializes this operation with final close.
    pub fn choose(live: &[Option<Self>], owner: usize, tegra: bool) -> Result<Self> {
        if Self::find(live, owner).is_some() {
            return Err(16);
        }
        let count = if tegra { MAX_PAIRS } else { 1 };
        let mut slots = [0; MAX_PAIRS];
        let mut free = (0..live.len()).filter(|i| {
            !live
                .iter()
                .flatten()
                .any(|r| r.pairs().any(|slot| slot == *i))
        });
        // Prefer low-numbered roots for primary pairs. Extension pairs may
        // use any hole, so fragmentation cannot force an early EBUSY.
        slots[0] = free.next().ok_or(16)?;
        for slot in &mut slots[1..count] {
            *slot = free.next_back().ok_or(16)?;
        }
        Ok(Self {
            owner,
            slots,
            count,
        })
    }

    pub fn primary(self) -> usize {
        self.slots[0]
    }

    pub fn pairs(self) -> impl Iterator<Item = usize> {
        self.slots.into_iter().take(self.count)
    }

    pub fn lane(self, lane: u32) -> Result<(usize, usize)> {
        let index = lane.checked_sub(1).ok_or(22)? as usize;
        if index / 2 >= self.count {
            return Err(22);
        }
        Ok((self.slots[index / 2], index % 2))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gpu_pair_selection_is_total_and_disjoint_for_every_occupancy() {
        const PAIRS: usize = super::super::CHANNELS as usize / 2;
        for mask in 0..1usize << PAIRS {
            let mut live = [None; PAIRS];
            for id in 0..PAIRS {
                let r = Reservation::choose(&live, id, false).unwrap();
                assert_eq!(r.primary(), id);
                live[id] = Some(r);
            }
            assert_eq!(Reservation::choose(&live, 9, false), Err(16));
            for (id, slot) in live.iter_mut().enumerate() {
                if mask & (1 << id) == 0 {
                    *slot = None;
                }
            }
            for tegra in [false, true] {
                let lanes = if tegra { LANES } else { 2 };
                let got = Reservation::choose(&live, 9, tegra);
                if PAIRS - (mask.count_ones() as usize) < lanes as usize / 2 {
                    assert_eq!(got, Err(16));
                    continue;
                }
                let r = got.unwrap();
                assert_eq!(r.lane(0), Err(22));
                assert_eq!(r.lane(lanes + 1), Err(22));
                assert_eq!(r.lane(u32::MAX), Err(22));
                let mut occupied = 0u32;
                for lane in 1..=lanes {
                    let (pair, index) = r.lane(lane).unwrap();
                    assert!(pair < PAIRS && index < 2 && mask & (1 << pair) == 0);
                    let bit = 1 << (2 * pair + index);
                    assert_eq!(occupied & bit, 0);
                    occupied |= bit;
                }
                assert_eq!(occupied.count_ones(), lanes);
                assert_eq!(r.pairs().count(), lanes as usize / 2);
            }
        }
    }

    #[test]
    fn mixed_clients_reuse_only_returned_pairs_and_keep_lane_identity() {
        let mut live = [None; 6];
        for (id, tegra) in [(0, false), (1, true), (2, false), (3, false)] {
            let r = Reservation::choose(&live, id, tegra).unwrap();
            assert_eq!(r.primary(), id);
            live[id] = Some(r);
        }
        assert_eq!(Reservation::choose(&live, 4, false), Err(16));
        let cuda = Reservation::find(&live, 1).unwrap();
        assert_eq!(Reservation::find(&live, 4), None);
        live[2] = None;
        assert_eq!(Reservation::choose(&live, 1, false), Err(16));
        assert_eq!(Reservation::choose(&live, 4, true), Err(16));
        assert_eq!(Reservation::choose(&live, 4, false).unwrap().primary(), 2);
        assert_eq!(Reservation::find(&live, 1), Some(cuda));
        live[0] = None;
        live[3] = None;
        let other = Reservation::choose(&live, 5, true).unwrap();
        for a in cuda.pairs() {
            assert!(other.pairs().all(|b| a != b));
        }
        live[other.primary()] = Some(other);
        assert_eq!(Reservation::choose(&live, 7, false), Err(16));
        live[cuda.primary()] = None;
        let replacement = Reservation::choose(&live, 7, true).unwrap();
        assert!(replacement.pairs().eq(cuda.pairs()));
        assert_eq!(Reservation::find(&live, 5), Some(other));
    }
}
