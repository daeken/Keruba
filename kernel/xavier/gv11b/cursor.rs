//! Software cursor and per-slot release values for one serialized CE2 stream.

macro_rules! gv11b_cursor_source {
    ($data:ident, $methods:ident) => {
        $data! {
            pub(super) const ENTRIES: u32 = 128;

            #[derive(Clone, Copy, Debug, Eq, PartialEq)]
            pub(super) struct Cursor {
                pub(super) index: u32,
                pub(super) fence: u32,
            }
        }

        $methods! {
            impl Cursor {
                pub(super) fn start() -> (out: Self)
                [ensures out.index == 0, out.fence == 0,]
                {
                    Self { index: 0, fence: 0 }
                }

                pub(super) fn words(self) -> (out: [u32; 3])
                [ensures out@[0] == self.index, out@[1] == self.index, out@[2] == self.fence,]
                {
                    [self.index, self.index, self.fence]
                }

                // An odd seed keeps every release distinct from the initial zero.
                pub(super) fn token(seed: u32, slot: u32) -> (out: u32)
                [ensures out == release(seed, slot),]
                {
                    seed ^ (slot << 1)
                }

                pub(super) fn next(self, seed: u32) -> (out: Self)
                [
                    requires self.index < ENTRIES,
                    ensures out.index as int == (self.index as int + 1) % ENTRIES as int,
                        out.index < ENTRIES, out.fence == release(seed, self.index),
                ]
                {
                    Self {
                        index: (self.index + 1) % ENTRIES,
                        fence: Self::token(seed, self.index),
                    }
                }

                pub(super) fn complete(self, next: Self, sample: [u32; 3]) -> (out: Option<bool>)
                [ensures out == observation(self, next, sample),]
                {
                    let [get, put, fence] = sample;
                    if (get != self.index && get != next.index)
                        || put != next.index
                        || (fence != self.fence && fence != next.fence)
                    {
                        return None;
                    }
                    Some(get == next.index && fence == next.fence)
                }
            }
        }
    };
}

macro_rules! data {
    ($($item:tt)*) => { $($item)* };
}

macro_rules! methods {
    (impl $ty:ident {
        $($vis:vis fn $name:ident ($($args:tt)*) -> ($out:ident : $ret:ty)
        [$($contract:tt)*] $body:block)*
    }) => {
        impl $ty {
            $($vis fn $name($($args)*) -> $ret $body)*
        }
    };
}

gv11b_cursor_source!(data, methods);
