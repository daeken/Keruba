//! R32 attaches sibling channels to the same TSG graphics context. The
//! Xavier backend has private, pinned FECS targets at identical GPU virtual
//! addresses in each lane. Keep the latest image in its last lane, moving
//! it only on a sibling switch or before that lane is reset.
//! https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/gk20a/gr_gk20a.c#L3104-L3198
use super::{LANES, Result, Vec};
use crate::nvgpu::alloc::rc::{Rc, Weak};

/// An open scheduling group, independent of numeric fd and OFD reuse.
/// Holding a record in hardware must not keep a closed TSG alive.
#[derive(Clone)]
pub struct GraphicsGroup(Weak<()>);

impl GraphicsGroup {
    pub(super) fn from_group(group: &Rc<()>) -> Self {
        Self(Rc::downgrade(group))
    }

    fn live(&self) -> bool {
        self.0.strong_count() != 0
    }
}

pub enum Transfer<'a> {
    Save(u32, &'a mut [u8]),
    Restore(u32, &'a [u8]),
}

struct Record {
    key: GraphicsGroup,
    lane: Option<u32>,
    saved: Vec<u8>,
}

impl Record {
    fn save(
        &mut self,
        bytes: usize,
        transfer: &mut impl FnMut(Transfer<'_>) -> Result<()>,
    ) -> Result<()> {
        if let Some(old) = self.lane {
            if self.saved.len() != bytes {
                return Err(5);
            }
            transfer(Transfer::Save(old, &mut self.saved))?;
            self.lane = None;
        }
        Ok(())
    }
}

/// Exactly one bank per address-space owner. Only the platform can supply
/// the bytes. No user pointer or mapping is involved. A failed transfer
/// requires the caller to stop that renderer before any new submission.
#[derive(Default)]
pub struct ContextBank {
    records: Vec<Record>,
}

impl ContextBank {
    pub fn select(
        &mut self,
        key: &GraphicsGroup,
        lane: u32,
        bytes: usize,
        mut transfer: impl FnMut(Transfer<'_>) -> Result<()>,
    ) -> Result<()> {
        if !(1..=LANES).contains(&lane) || bytes == 0 || !key.live() {
            return Err(22);
        }
        self.records.retain(|r| r.key.live());
        if let Some(r) = self.records.iter().find(|r| r.lane == Some(lane)) {
            return if r.key.0.ptr_eq(&key.0) {
                Ok(())
            } else {
                Err(5)
            };
        }
        if let Some(r) = self.records.iter_mut().find(|r| r.key.0.ptr_eq(&key.0)) {
            r.save(bytes, &mut transfer)?;
            if r.saved.len() != bytes {
                return Err(5);
            }
            transfer(Transfer::Restore(lane, &r.saved))?;
            r.lane = Some(lane);
        } else {
            // Reserve before the first doorbell. A later channel close
            // cannot return ENOMEM or safely discard a sibling's context.
            // Both allocations precede any transfer or residency change.
            let mut saved = Vec::new();
            saved.try_reserve_exact(bytes).map_err(|_| 12)?;
            saved.resize(bytes, 0);
            self.records.try_reserve(1).map_err(|_| 12)?;
            self.records.push(Record {
                key: key.clone(),
                lane: Some(lane),
                saved,
            });
        }
        Ok(())
    }

    pub fn retire(
        &mut self,
        lane: u32,
        bytes: usize,
        mut transfer: impl FnMut(Transfer<'_>) -> Result<()>,
    ) -> Result<()> {
        self.records.retain(|r| r.key.live());
        if let Some(r) = self.records.iter_mut().find(|r| r.lane == Some(lane)) {
            r.save(bytes, &mut transfer)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn switches_follow_siblings_across_pairs_and_preserve_an_unrelated_group() {
        let a = Rc::new(());
        let b = Rc::new(());
        let ka = GraphicsGroup::from_group(&a);
        let kb = GraphicsGroup::from_group(&b);
        let mut bank = ContextBank::default();
        let mut images = [[0; 5]; LANES as usize];
        let mut copies = 0;
        fn transfer<'a>(
            images: &'a mut [[u8; 5]],
            copies: &'a mut i32,
        ) -> impl FnMut(Transfer<'_>) -> Result<()> + 'a {
            move |t| {
                *copies += 1;
                match t {
                    Transfer::Save(l, buf) => buf.copy_from_slice(&images[l as usize - 1]),
                    Transfer::Restore(l, buf) => images[l as usize - 1].copy_from_slice(buf),
                }
                Ok(())
            }
        }
        bank.select(&ka, 1, 5, |_| unreachable!()).unwrap();
        bank.select(&ka, 1, 5, |_| unreachable!()).unwrap();
        bank.select(&kb, 2, 5, |_| unreachable!()).unwrap();
        images[0] = [1, 2, 3, 4, 5];
        images[1] = [99; 5];
        assert_eq!(bank.select(&ka, 2, 5, |_| unreachable!()), Err(5));
        bank.select(&ka, 4, 5, transfer(&mut images, &mut copies))
            .unwrap();
        assert_eq!(images[3], images[0]);
        images[3][2] = 80;
        bank.select(&ka, 1, 5, transfer(&mut images, &mut copies))
            .unwrap();
        assert_eq!(images[0], [1, 2, 80, 4, 5]);
        assert_eq!(copies, 4);
        bank.retire(4, 5, |_| unreachable!()).unwrap();
        bank.retire(1, 5, transfer(&mut images, &mut copies))
            .unwrap();
        images[0].fill(0);
        bank.select(&ka, 6, 5, transfer(&mut images, &mut copies))
            .unwrap();
        assert_eq!(images[5], [1, 2, 80, 4, 5]);
        assert_eq!(images[1], [99; 5]);
        assert_eq!(copies, 6);
        drop(a);
        bank.retire(6, 5, |_| unreachable!()).unwrap();
        let new = Rc::new(());
        bank.select(&GraphicsGroup::from_group(&new), 6, 5, |_| unreachable!())
            .unwrap();
        assert_eq!(bank.select(&ka, 6, 5, |_| unreachable!()), Err(22));
        assert_eq!(bank.records.len(), 2);
    }

    #[test]
    fn failed_reservation_leaves_the_lane_unclaimed_and_retryable() {
        let mut bank = ContextBank::default();
        let group = Rc::new(());
        let key = GraphicsGroup::from_group(&group);
        assert_eq!(
            bank.select(&key, 1, usize::MAX, |_| unreachable!()),
            Err(12)
        );
        assert!(bank.records.is_empty());
        bank.select(&key, 1, 64, |_| unreachable!()).unwrap();
        let before = bank.records[0].saved.as_ptr();
        bank.retire(1, 64, |op| match op {
            Transfer::Save(1, b) => {
                assert_eq!(b.as_ptr(), before);
                Ok(())
            }
            _ => unreachable!(),
        })
        .unwrap();
    }

    #[test]
    fn a_failed_transfer_never_publishes_a_partial_context() {
        let mut bank = ContextBank::default();
        let group = Rc::new(());
        let key = GraphicsGroup::from_group(&group);
        for lane in [0, LANES + 1] {
            assert_eq!(bank.select(&key, lane, 5, |_| unreachable!()), Err(22));
        }
        bank.select(&key, 1, 5, |_| unreachable!()).unwrap();
        assert_eq!(bank.select(&key, 2, 5, |_| Err(16)), Err(16));
        assert_eq!(bank.records[0].lane, Some(1));
        assert_eq!(
            bank.select(&key, 2, 5, |op| match op {
                Transfer::Save(1, b) => {
                    b.fill(6);
                    Ok(())
                }
                Transfer::Restore(2, b) => {
                    assert_eq!(b, [6; 5]);
                    Err(5)
                }
                _ => unreachable!(),
            }),
            Err(5)
        );
        assert_eq!(bank.records[0].lane, None);
        assert_eq!(bank.select(&key, 2, 4, |_| unreachable!()), Err(5));
    }
}
