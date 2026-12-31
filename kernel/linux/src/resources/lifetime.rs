//! Lifetime transitions for one slot in the CPU 0 resource pool.

macro_rules! resource_entry_source {
    ($data:ident, $step:ident) => {
        $data! {
            pub(super) struct Entry<T, const LIMIT: usize> {
                pub(super) generation: u64,
                pub(super) refs: usize,
                pub(super) value: Option<T>,
            }
        }

        $step! {
            [const] pub(super) fn empty() -> (out: Self)
            [ensures out.valid(), out.generation == 0, out.refs == 0, out.value.is_none(),]
            {
                Self { generation: 0, refs: 0, value: None }
            }
        }

        $step! {
            [] pub(super) fn next_generation(&self) -> (out: Option<u64>)
            [
                ensures
                    out.is_some() == (self.refs == 0 && self.generation < u64::MAX),
                    out.is_some() ==> out.unwrap() as int == self.generation as int + 1,
            ]
            {
                if self.refs != 0 {
                    return None;
                }
                self.generation.checked_add(1)
            }
        }

        $step! {
            [] pub(super) fn live_key(&self, generation: u64) -> (out: bool)
            [ensures out == self.contains_key(generation),]
            {
                self.generation == generation && self.refs > 0
            }
        }

        $step! {
            [] pub(super) fn get(&self, generation: u64) -> (out: Option<&T>)
            [
                requires self.valid(),
                ensures
                    out.is_some() == self.contains_key(generation),
                    out.is_some() ==> *out.unwrap() == self.value.unwrap(),
            ]
            {
                if self.generation != generation {
                    return None;
                }
                self.value.as_ref()
            }
        }

        $step! {
            [] pub(super) fn put(&mut self, generation: u64, value: T) -> (out: ())
            [
                requires
                    old(self).valid(),
                    LIMIT > 0,
                    old(self).refs == 0,
                    generation as int == old(self).generation as int + 1,
                ensures
                    final(self).valid(),
                    final(self).generation == generation,
                    final(self).generation > old(self).generation,
                    final(self).refs == 1,
                    final(self).value == Some(value),
            ]
            {
                assert!(self.refs == 0 && self.value.is_none());
                assert!(self.next_generation() == Some(generation));
                self.generation = generation;
                self.refs = 1;
                self.value = Some(value);
            }
        }

        $step! {
            [] pub(super) fn share(&mut self, generation: u64) -> (out: ())
            [
                requires
                    old(self).valid(),
                    old(self).contains_key(generation),
                    old(self).refs < LIMIT,
                ensures
                    final(self).valid(),
                    final(self).generation == old(self).generation,
                    final(self).refs as int == old(self).refs as int + 1,
                    final(self).value == old(self).value,
            ]
            {
                assert!(self.live_key(generation));
                assert!(self.refs < LIMIT);
                self.refs += 1;
            }
        }

        $step! {
            [] pub(super) fn release(&mut self, generation: u64) -> (out: Option<T>)
            [
                requires old(self).valid(), old(self).contains_key(generation),
                ensures
                    final(self).valid(),
                    final(self).generation == old(self).generation,
                    final(self).refs as int == old(self).refs as int - 1,
                    out.is_some() == (old(self).refs == 1),
                    old(self).refs == 1 ==> out == old(self).value && final(self).value.is_none(),
                    old(self).refs > 1 ==> final(self).value == old(self).value,
            ]
            {
                assert!(self.live_key(generation));
                self.refs -= 1;
                if self.refs == 0 {
                    let retired = self.value.take();
                    assert!(retired.is_some(), "last reference");
                    retired
                } else {
                    None
                }
            }
        }
    };
}

macro_rules! runtime_data {
    ($item:item) => {
        $item
    };
}

macro_rules! runtime_step {
    ([$($qual:tt)*] $vis:vis fn $name:ident ($($args:tt)*) -> ($out:ident : $ret:ty)
        [$($contract:tt)*] $body:block) => {
        impl<T, const LIMIT: usize> Entry<T, LIMIT> {
            $vis $($qual)* fn $name($($args)*) -> $ret $body
        }
    };
}

resource_entry_source!(runtime_data, runtime_step);
