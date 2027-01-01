//! The payload cell is either published or privately owned. Successful
//! compare/exchange moves ownership into a noncopyable permit. No code
//! outside this module can obtain a permit or touch an uninitialized cell.
use core::{
    cell::UnsafeCell,
    mem::MaybeUninit,
    sync::atomic::{AtomicUsize, Ordering::SeqCst},
};

#[cfg(test)]
#[path = "exchange_tests.rs"]
mod tests;

macro_rules! exchange_source {
    ($data:ident, $methods:ident, $snapshot:ident) => {
        $data! {
            const EMPTY: usize = 0;
            const REQUEST: usize = 1;
            const RESPONSE: usize = 2;
            const HELD: usize = 3;

            #[must_use]
            pub(super) struct Work<'a, T> {
                permit: Permit<'a, T>,
                pub value: T,
            }
        }

        $methods! {
            impl [T] Exchange<T> {
                fn claim(&self, expected: usize) -> (out: Option<Permit<'_, T>>)
                [
                    requires self.wf(), expected == EMPTY || expected == REQUEST || expected == RESPONSE,
                    ensures match out {
                        Some(permit) => {
                            &&& permit.slot == self
                            &&& permit.wf()
                            &&& permit.origin@ == expected
                            &&& permit.matches_claim()
                        },
                        None => true,
                    },
                ]
                {
                    // Avoid a write transaction while polling a busy worker.
                    if self.phase() != expected {
                        return None;
                    }
                    self.acquire_if(expected)
                }

                pub fn empty(&self) -> (out: bool)
                [requires self.wf(),]
                {
                    self.phase() == EMPTY
                }

                pub fn returned(&self) -> (out: bool)
                [requires self.wf(),]
                {
                    self.phase() == RESPONSE
                }

                pub fn post(&self, value: T) -> (posted: bool)
                [requires self.wf(),]
                {
                    let Some(mut permit) = self.claim(EMPTY) else {
                        return false;
                    };
                    let publication = $snapshot!(Some(value));
                    permit.put(value);
                    permit.publish(REQUEST, publication);
                    true
                }

                pub fn begin(&self) -> (taken: Option<Work<'_, T>>)
                [
                    requires self.wf(),
                    ensures match taken {
                        None => true,
                        Some(w) => w.ready() && w.permit.slot == self
                            && w.permit.claimed@ == Some(w.value),
                    },
                ]
                {
                    let mut permit = self.claim(REQUEST)?;
                    let value = permit.take();
                    Some(Work { permit, value })
                }

                pub fn collect(&self) -> (answer: Option<T>)
                [requires self.wf(),]
                {
                    let mut permit = self.claim(RESPONSE)?;
                    let value = permit.take();
                    permit.publish(EMPTY, $snapshot!(Some(value)));
                    Some(value)
                }
            }
        }

        $methods! {
            impl ['a, T] Work<'a, T> {
                pub fn finish(self) -> (result: Release<T>)
                [
                    requires self.ready(),
                    ensures
                        result@.phase == RESPONSE,
                        result@.cell == self.permit.slot.cell.id(),
                        result@.value == Some(self.value),
                ]
                {
                    let Work { mut permit, value } = self;
                    let publication = $snapshot!(Some(value));
                    permit.put(value);
                    permit.publish(RESPONSE, publication)
                }
            }
        }
    };
}

macro_rules! data {
    ($($item:tt)*) => { $($item)* };
}
macro_rules! methods {
    (impl [$($params:tt)*] $ty:ty {
        $($vis:vis fn $name:ident ($($args:tt)*) -> ($result:ident : $ret:ty)
        [$($contracts:tt)*] $body:block)*
    }) => {
        impl<$($params)*> $ty {
            $($vis fn $name($($args)*) -> $ret $body)*
        }
    };
}

macro_rules! erase_snapshot {
    ($($value:tt)*) => {
        ()
    };
}

// The verifier carries the published value and the identity of the
// cell past the release store. Native code carries no extra payload.
type Release<T> = core::marker::PhantomData<fn() -> T>;

exchange_source!(data, methods, erase_snapshot);

pub(super) struct Exchange<T> {
    state: AtomicUsize,
    cell: UnsafeCell<MaybeUninit<T>>,
}

struct Permit<'a, T> {
    slot: &'a Exchange<T>,
}

// SAFETY: only a successful transition to HELD creates a permit. There
// is no transition from HELD except publication by that permit's owner.
// The only use of a T on a new CPU is an exclusive move out of the cell.
unsafe impl<T: Send> Sync for Exchange<T> {}

impl<T> Exchange<T> {
    pub const fn new() -> Self {
        Self {
            state: AtomicUsize::new(EMPTY),
            cell: UnsafeCell::new(MaybeUninit::uninit()),
        }
    }

    fn phase(&self) -> usize {
        self.state.load(SeqCst)
    }

    fn acquire_if(&self, expected: usize) -> Option<Permit<'_, T>> {
        assert!(matches!(expected, EMPTY | REQUEST | RESPONSE));
        if self
            .state
            .compare_exchange(expected, HELD, SeqCst, SeqCst)
            .is_ok()
        {
            Some(Permit { slot: self })
        } else {
            None
        }
    }
}

impl<T> Permit<'_, T> {
    fn put(&mut self, value: T) {
        // SAFETY: the unique permit has an uninitialized cell from EMPTY
        // or a preceding take. No other access is possible while held.
        unsafe { (*self.slot.cell.get()).write(value) };
    }

    fn take(&mut self) -> T {
        // SAFETY: only REQUEST and RESPONSE permit taking. Each publishes
        // exactly one initialized value before the successful claim.
        unsafe { (*self.slot.cell.get()).assume_init_read() }
    }

    fn publish(self, next: usize, _: ()) -> Release<T> {
        self.slot.state.store(next, SeqCst);
        core::marker::PhantomData
    }
}
