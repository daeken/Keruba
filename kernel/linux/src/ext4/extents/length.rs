//! Encode and decode the ext4 extent record's 16-bit ee_len field.

macro_rules! extent_length_source {
    ($item:ident) => {
        $item! { const UNWRITTEN_BIAS: u16 = 32768; }

        $item! {
            /// The largest run of this kind that one extent record can represent.
            pub(super) fn maximum(unwritten: bool) -> (result: u16)
            [ensures result as int == limit(unwritten),]
            {
                if unwritten { UNWRITTEN_BIAS - 1 } else { UNWRITTEN_BIAS }
            }
        }

        $item! {
            /// Encode a run with a length in `1..=maximum(unwritten)`.
            pub(super) fn encode(len: u16, unwritten: bool) -> (raw: u16)
            [requires valid_length(len as int, unwritten),
             ensures represents(raw, len, unwritten),]
            {
                if unwritten { UNWRITTEN_BIAS + len } else { len }
            }
        }

        $item! {
            /// Decode the length and unwritten flag. The raw value zero is invalid.
            pub(super) fn decode(raw: u16) -> (result: Option<(u16, bool)>)
            [ensures match result {
                Some((len, unwritten)) => represents(raw, len, unwritten),
                None => raw == 0,
            },]
            {
                if raw == 0 {
                    None
                } else if raw <= UNWRITTEN_BIAS {
                    Some((raw, false))
                } else {
                    Some((raw - UNWRITTEN_BIAS, true))
                }
            }
        }
    };
}

macro_rules! plain_item {
    ($(#[$attr:meta])* $vis:vis fn $name:ident ($($args:tt)*) -> ($result:ident : $ret:ty)
        [$($contract:tt)*] $body:block) => {
        $(#[$attr])*
        $vis fn $name($($args)*) -> $ret $body
    };
    ($($item:tt)*) => { $($item)* };
}

extent_length_source!(plain_item);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_and_the_initialized_unwritten_boundary() {
        assert_eq!(maximum(false), 32768);
        assert_eq!(maximum(true), 32767);
        assert_eq!(decode(0), None);
        assert_eq!(decode(32767), Some((32767, false)));
        assert_eq!(decode(32768), Some((32768, false)));
        assert_eq!(decode(32769), Some((1, true)));
        assert_eq!(decode(u16::MAX), Some((32767, true)));
        assert_eq!(encode(maximum(false), false), 32768);
        assert_eq!(encode(maximum(true), true), u16::MAX);
    }

    #[test]
    fn every_nonzero_record_length_round_trips() {
        for raw in 1..=u16::MAX {
            let (len, unwritten) = decode(raw).unwrap();
            assert!((1..=maximum(unwritten)).contains(&len));
            assert_eq!(unwritten, raw > 32768);
            assert_eq!(encode(len, unwritten), raw);
        }
    }
}
