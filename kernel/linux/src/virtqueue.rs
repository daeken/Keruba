//! Checked FIFO cursor for the eight-entry VirtIO split ring.

macro_rules! virtqueue_source {
    ($data:ident, $methods:ident) => {
        $data! {
            pub(super) const QUEUE_SIZE: usize = 8;

            #[derive(Debug, PartialEq, Eq)]
            pub(super) enum Invalid {
                Full,
                Index,
                Identity,
                Counter,
                Length,
                Header,
            }

            /// Monotonic positions with the low bits sent to the wire.
            pub(super) struct Cursor {
                posted: u64,
                completed: u64,
            }
        }

        $methods! {
            impl Cursor {
                pub(super) fn new() -> (out: Self)
                [
                    ensures out.posted == 0, out.completed == 0, valid(&out),
                ]
                {
                    Self { posted: 0, completed: 0 }
                }

                pub(super) fn is_idle(&self) -> (out: bool)
                [
                    ensures out == (self.posted == self.completed),
                ]
                {
                    self.posted == self.completed
                }

                fn head(sequence: u64) -> (out: usize)
                [
                    ensures out as int == position(sequence as int), out < QUEUE_SIZE,
                ]
                {
                    (sequence % QUEUE_SIZE as u64) as usize
                }

                fn index(sequence: u64) -> (out: u16)
                [
                    ensures out as int == wire_index(sequence as int),
                ]
                {
                    (sequence % (u16::MAX as u64 + 1)) as u16
                }

                pub(super) fn reserve(&mut self, capacity: usize) -> (out: Result<(usize, u16), Invalid>)
                [
                    requires
                        valid(old(self)),
                        capacity == 1 || capacity == QUEUE_SIZE,
                        depth(old(self)) <= capacity as int,
                    ensures
                        out == reservation(old(self), capacity),
                        valid(final(self)),
                        depth(final(self)) <= capacity as int,
                        final(self).completed == old(self).completed,
                        final(self).posted as int == old(self).posted as int + if out.is_ok() { 1int } else { 0int },
                        out.is_ok() ==> forall|sequence: int|
                            old(self).completed as int <= sequence < old(self).posted as int
                            ==> #[trigger] position(sequence) != position(old(self).posted as int),
                ]
                {
                    if self.posted - self.completed >= capacity as u64 {
                        return Err(Invalid::Full);
                    }
                    let head = Self::head(self.posted);
                    let Some(posted) = self.posted.checked_add(1) else {
                        return Err(Invalid::Counter);
                    };
                    self.posted = posted;
                    Ok((head, Self::index(self.posted)))
                }

                pub(super) fn observe(&self, published: u16) -> (out: Result<Option<usize>, Invalid>)
                [
                    requires valid(self),
                    ensures out == observation(self, published),
                ]
                {
                    let delta = published.wrapping_sub(Self::index(self.completed)) as u64;
                    if delta > self.posted - self.completed {
                        return Err(Invalid::Index);
                    }
                    if delta == 0 {
                        Ok(None)
                    } else {
                        Ok(Some(Self::head(self.completed)))
                    }
                }

                pub(super) fn retire(&mut self, id: u32) -> (out: Result<usize, Invalid>)
                [
                    requires valid(old(self)),
                    ensures
                        out == retirement(old(self), id),
                        valid(final(self)),
                        final(self).posted == old(self).posted,
                        final(self).completed as int == old(self).completed as int + if out.is_ok() { 1int } else { 0int },
                ]
                {
                    let head = Self::head(self.completed);
                    if self.completed == self.posted || id != head as u32 {
                        return Err(Invalid::Identity);
                    }
                    self.completed += 1;
                    Ok(head)
                }
            }
        }
    };
}

macro_rules! cursor_data {
    ($($item:tt)*) => { $($item)* };
}

macro_rules! cursor_methods {
    (impl $ty:ident {
        $($(#[$attr:meta])* $vis:vis fn $name:ident ($($args:tt)*) -> ($result:ident : $ret:ty)
        [$($contracts:tt)*] $body:block)*
    }) => {
        impl $ty {
            $($(#[$attr])* $vis fn $name($($args)*) -> $ret $body)*
        }
    };
}

virtqueue_source!(cursor_data, cursor_methods);

#[cfg(test)]
impl Cursor {
    /// Set up an empty queue close to a wire-index or counter boundary.
    pub(super) fn empty_at(sequence: u64) -> Self {
        Self {
            posted: sequence,
            completed: sequence,
        }
    }
}
