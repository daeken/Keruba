//! The three select bitmaps use 64-bit little-endian words on both ABIs.
//! Probe each descriptor once, but count it in every set where it is ready.
use super::{POLLERR, POLLHUP, POLLIN, POLLOUT, Result, fd};

const _: () = assert!(fd::MAX_FDS.is_multiple_of(64));
type Sets = [[u8; fd::MAX_FDS / 8]; 3];
pub(super) const EMPTY: Sets = [[0; fd::MAX_FDS / 8]; 3];

pub(super) fn filter(
    nfds: usize,
    input: &Sets,
    mut query: impl FnMut(i32) -> Result<u16>,
) -> Result<(usize, Sets)> {
    let mut output = EMPTY;
    let mut count = 0;
    for fd in 0..nfds {
        let byte = fd / 8;
        let bit = 1 << (fd % 8);
        if (input[0][byte] | input[1][byte] | input[2][byte]) & bit == 0 {
            continue;
        }
        let ready = query(fd as i32)?;
        for (i, mask) in [POLLIN | POLLHUP | POLLERR, POLLOUT | POLLERR, 2]
            .iter()
            .enumerate()
        {
            if input[i][byte] & bit != 0 && ready & mask != 0 {
                output[i][byte] |= bit;
                count += 1
            }
        }
    }
    Ok((count, output))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn end_of_word_and_count_per_set() {
        let mut input = EMPTY;
        input[0][0] = 1;
        input[0][7] = 0x80;
        input[1][7] = 0x80;
        let mut probes = 0;
        let (count, result) = filter(64, &input, |fd| {
            probes += 1;
            match fd {
                0 => Ok(POLLHUP),
                63 => Ok(POLLERR),
                _ => panic!("unselected descriptor"),
            }
        })
        .unwrap();
        assert_eq!((probes, count, result), (2, 3, input));
        assert_eq!(filter(0, &input, |_| panic!()), Ok((0, EMPTY)));
        assert_eq!(filter(64, &input, |_| Err(9)), Err(9));
    }

    #[cfg(feature = "server-root")]
    #[test]
    fn multiple_words_and_partial_last_word() {
        let mut input = EMPTY;
        input[0][8] = 1;
        input[1][31] = 0x80;
        input[2][23] = 0x80;
        assert_eq!(
            filter(256, &input, |fd| match fd {
                64 => Ok(POLLIN),
                191 => Ok(2),
                255 => Ok(POLLOUT),
                _ => panic!("unselected descriptor"),
            }),
            Ok((3, input))
        );
        let mut truncated = input;
        truncated[1][31] = 0;
        assert_eq!(
            filter(255, &input, |fd| {
                assert!(fd < 255);
                Ok(u16::MAX)
            }),
            Ok((2, truncated))
        );
    }
}
