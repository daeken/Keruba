//! Linux LP64 mmsghdr addressing and UDP batch completion.
//!
//! The kernel and the linked Verus suite use the same executable code below.

macro_rules! datagram_batch_source {
    ($item:ident, $scan:ident, $facts:ident) => {
        $item! {
            type Result<T> = core::result::Result<T, i32>;
            const MMSG_SIZE: usize = 64;
            const LENGTH_OFFSET: usize = 56;
            const LIMIT: usize = 1024;
        }

        $item! {
            pub(super) fn message_address(base: usize, index: usize)
                -> (out: Result<(usize, usize)>)
            [ensures address_result(base, index, out),]
            {
                let Some(offset) = index.checked_mul(MMSG_SIZE) else { return Err(14); };
                let Some(address) = base.checked_add(offset) else { return Err(14); };
                let Some(result) = address.checked_add(LENGTH_OFFSET) else { return Err(14); };
                Ok((address, result))
            }
        }

        $scan! {
            pub(super) fn send_batch<S: SendOne>(requested: usize, send: &mut S)
                -> (out: Result<usize>)
            [requires old(send).calls().len() == 0,
             ensures batch_result(batch_count(requested), final(send).calls(), out),]
            {
                let count = (requested as u32 as usize).min(LIMIT);
                let mut index = 0;
            }
            while [index < count]
            [invariant
                count as int == batch_count(requested),
                index <= count,
                send.calls().len() == index,
                successful_prefix(send.calls(), index as int),
             decreases count - index,]
            {
                $facts!(snapshot previous, send);
                // Return progress after a failed entry to avoid replaying completed entries.
                let outcome = send.send_one(index);
                if let Err(error) = outcome {
                    return if index == 0 { Err(error) } else { Ok(index) };
                }
                $facts!(
                    append_successful_call(previous@, index, outcome);
                );
                index += 1;
            }
            { Ok(count) }
        }
    };
}

macro_rules! native_item {
    ($vis:vis fn $name:ident ($($args:tt)*) -> ($out:ident : $ret:ty)
        [$($contract:tt)*] $body:block) => {
        $vis fn $name($($args)*) -> $ret $body
    };
    ($($items:item)*) => { $($items)* };
}

macro_rules! native_scan {
    ($vis:vis fn $name:ident <$op:ident : $bound:ident> ($($args:tt)*) -> ($out:ident : $ret:ty)
        [$($contract:tt)*] { $($init:tt)* }
        while [$($condition:tt)*] [$($invariants:tt)*] $body:block { $($finish:tt)* }) => {
        $vis fn $name<$op: $bound>($($args)*) -> $ret {
            $($init)*
            while $($condition)* $body
            $($finish)*
        }
    };
}

pub(super) trait SendOne {
    fn send_one(&mut self, index: usize) -> Result<()>;
}

impl<F: FnMut(usize) -> Result<()>> SendOne for F {
    fn send_one(&mut self, index: usize) -> Result<()> {
        self(index)
    }
}

macro_rules! native_facts {
    ($($tokens:tt)*) => {};
}

datagram_batch_source!(native_item, native_scan, native_facts);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lp64_message_address_uses_the_linux_stride_and_result_offset() {
        assert_eq!(message_address(0x1000, 0), Ok((0x1000, 0x1038)));
        assert_eq!(message_address(0x1000, 1), Ok((0x1040, 0x1078)));
        assert_eq!(message_address(0x1000, 1023), Ok((0x10fc0, 0x10ff8)));
    }

    #[test]
    fn message_address_rejects_overflow_at_each_operation() {
        assert_eq!(
            message_address(usize::MAX - 56, 0),
            Ok((usize::MAX - 56, usize::MAX))
        );
        assert_eq!(message_address(usize::MAX - 55, 0), Err(14));
        assert_eq!(message_address(usize::MAX - 63, 1), Err(14));
        assert_eq!(message_address(0, usize::MAX / 64 + 1), Err(14));
    }

    #[test]
    fn batch_uses_the_low_u32_count_and_caps_calls_at_1024() {
        assert_eq!(send_batch(0, &mut |_| unreachable!()), Ok(0));
        assert_eq!(send_batch(1 << 32, &mut |_| unreachable!()), Ok(0));
        for (requested, expected) in [(1023, 1023), (1024, 1024), (1025, 1024), ((1 << 32) + 2, 2)]
        {
            let mut calls = 0;
            assert_eq!(
                send_batch(requested, &mut |index| {
                    assert_eq!(index, calls);
                    calls += 1;
                    Ok(())
                }),
                Ok(expected)
            );
            assert_eq!(calls, expected);
        }
    }

    #[test]
    fn batch_stops_at_the_first_error_and_preserves_only_completed_progress() {
        for error in [11, 14, 90] {
            for failed in [0, 1, 1023] {
                let mut calls = 0;
                let result = send_batch(2048, &mut |index| {
                    assert_eq!(index, calls);
                    calls += 1;
                    if index == failed { Err(error) } else { Ok(()) }
                });
                assert_eq!(result, if failed == 0 { Err(error) } else { Ok(failed) });
                assert_eq!(calls, failed + 1);
            }
        }
    }

    #[test]
    fn an_address_failure_after_one_valid_entry_returns_partial_progress() {
        let base = usize::MAX - 63;
        let mut sends = 0;
        assert_eq!(
            send_batch(3, &mut |index| {
                let (_, result) = message_address(base, index)?;
                assert_eq!(result, usize::MAX - 7);
                sends += 1;
                Ok(())
            }),
            Ok(1)
        );
        assert_eq!(sends, 1);
    }
}
