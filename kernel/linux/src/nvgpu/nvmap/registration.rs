//! Numeric admission of an explicit R32 FROM_VA byte range.
macro_rules! registration_source {
    ($step:ident) => {
        $step! {
            pub(super) fn rounded(address: u64, short: u32, wide: u64, supported: bool)
                -> (out: Result<u64, i32>)
            [
                ensures
                    out == admission(address, short, wide, supported),
                    match out {
                        Ok(bytes) => covers(address, requested(short, wide), bytes),
                        Err(_) => true,
                    },
            ]
            {
                let page = 4096u64;
                if address == 0 || !address.is_multiple_of(page) {
                    return Err(22); // EINVAL
                }
                let size = if short != 0 { short as u64 } else { wide };
                if size == 0 || !supported {
                    // The implicit length to the VMA end is unsupported.
                    return Err(95); // EOPNOTSUPP
                }
                let bytes = size.checked_next_multiple_of(page).ok_or(75)?;
                address.checked_add(bytes).ok_or(75)?;
                Ok(bytes)
            }
        }
    };
}

macro_rules! runnable {
    ($vis:vis fn $name:ident ($($args:tt)*) -> ($out:ident : $ret:ty)
        [$($contract:tt)*] $body:block) => {
        $vis fn $name($($args)*) -> $ret $body
    };
}

registration_source!(runnable);
