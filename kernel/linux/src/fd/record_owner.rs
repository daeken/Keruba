//! An unpublished table has no classic record-lock owner. Bind the
//! generation exactly once when publishing it into the resource pool.

macro_rules! record_owner_source {
    ($step:ident) => {
        $step! {
            pub fn try_bind_record_owner(&mut self, key: (usize, u64)) -> (ok: bool)
            [
                ensures
                    ok == (key.1 != 0 && old(self).record_owner.is_none()),
                    ok ==> *final(self) == old(self).bound(key),
                    !ok ==> *final(self) == *old(self),
            ]
            {
                if key.1 == 0 || self.record_owner.is_some() {
                    return false;
                }
                self.record_owner = Some(key);
                true
            }
        }
    };
}
