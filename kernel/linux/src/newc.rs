//! Bounded parser for an uncompressed, ASCII `newc` initramfs.

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Truncated,
    InvalidHeader,
    InvalidName,
    Unsupported,
    Rejected,
    TrailingData,
}

pub struct Entry<'a> {
    pub path: &'a [u8],
    pub data: &'a [u8],
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
    pub major: u32,
    pub minor: u32,
}

fn hex(bytes: &[u8]) -> Result<u32, Error> {
    let mut value = 0u32;
    for &b in bytes {
        let digit = match b {
            b'0'..=b'9' => b - b'0',
            b'a'..=b'f' => b - b'a' + 10,
            b'A'..=b'F' => b - b'A' + 10,
            _ => return Err(Error::InvalidHeader),
        };
        value = value
            .checked_mul(16)
            .and_then(|v| v.checked_add(digit as u32))
            .ok_or(Error::InvalidHeader)?;
    }
    Ok(value)
}

fn padded(bytes: &[u8], end: usize) -> Result<usize, Error> {
    let aligned = end.checked_add(3).ok_or(Error::Truncated)? & !3;
    let padding = bytes.get(end..aligned).ok_or(Error::Truncated)?;
    if padding.iter().any(|&b| b != 0) {
        return Err(Error::InvalidHeader);
    }
    Ok(aligned)
}

fn path(mut name: &[u8]) -> Result<&[u8], Error> {
    while name.starts_with(b"./") {
        name = &name[2..];
    }
    if name == b"." {
        return Ok(&[]);
    }
    if name.is_empty() || name[0] == b'/' {
        return Err(Error::InvalidName);
    }
    for part in name.split(|&b| b == b'/') {
        if part.is_empty() || part == b"." || part == b".." {
            return Err(Error::InvalidName);
        }
    }
    Ok(name)
}

/// Entries borrow the archive. `add` returns false if the consumer cannot admit
/// an entry. An explicit root directory is delivered as `.` so its metadata
/// can be applied to the already allocated root.
pub fn unpack<'a>(bytes: &'a [u8], mut add: impl FnMut(Entry<'a>) -> bool) -> Result<(), Error> {
    let mut pos = 0usize;
    loop {
        let end = pos.checked_add(110).ok_or(Error::Truncated)?;
        let h = bytes.get(pos..end).ok_or(Error::Truncated)?;
        if &h[..6] != b"070701" {
            return Err(Error::InvalidHeader);
        }
        // Validate every numeric field, including fields this profile ignores.
        let mut fields = [0u32; 13];
        for (i, field) in fields.iter_mut().enumerate() {
            *field = hex(&h[6 + i * 8..14 + i * 8])?;
        }
        let [
            _,
            mode,
            uid,
            gid,
            nlink,
            _,
            size,
            _,
            _,
            major,
            minor,
            namesize,
            check,
        ] = fields;
        if check != 0 || namesize == 0 {
            return Err(Error::InvalidHeader);
        }
        let name_end = end.checked_add(namesize as usize).ok_or(Error::Truncated)?;
        let name = bytes.get(end..name_end).ok_or(Error::Truncated)?;
        if name.last() != Some(&0) || name[..name.len() - 1].contains(&0) {
            return Err(Error::InvalidName);
        }
        let name = &name[..name.len() - 1];
        let data_start = padded(bytes, name_end)?;
        let data_end = data_start
            .checked_add(size as usize)
            .ok_or(Error::Truncated)?;
        let data = bytes.get(data_start..data_end).ok_or(Error::Truncated)?;
        pos = padded(bytes, data_end)?;
        if name == b"TRAILER!!!" {
            if size != 0 {
                return Err(Error::InvalidHeader);
            }
            return if bytes[pos..].iter().all(|&b| b == 0) {
                Ok(())
            } else {
                Err(Error::TrailingData)
            };
        }
        let path = path(name)?;
        let kind = mode & 0o170000;
        match kind {
            0o040000 if nlink >= 1 && size == 0 => {}
            0o100000 | 0o120000 if nlink == 1 => {}
            0o020000 if nlink == 1 && size == 0 => {}
            #[cfg(feature = "disk")]
            0o060000
                if nlink == 1
                    && size == 0
                    && major == crate::vfs::disk::VDA_MAJOR
                    && minor == 0 => {}
            _ => return Err(Error::Unsupported),
        }
        if path.is_empty() && kind != 0o040000 {
            return Err(Error::InvalidName);
        }
        if !add(Entry {
            path: if path.is_empty() { b"." } else { path },
            data,
            mode,
            uid,
            gid,
            major,
            minor,
        }) {
            return Err(Error::Rejected);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn record(name: &[u8], mode: u32, nlink: u32, data: &[u8]) -> Vec<u8> {
        let f = [
            1,
            mode,
            0,
            0,
            nlink,
            0,
            data.len() as u32,
            0,
            0,
            0,
            0,
            name.len() as u32 + 1,
            0,
        ];
        let mut v = b"070701".to_vec();
        for n in f {
            v.extend_from_slice(format!("{n:08x}").as_bytes());
        }
        v.extend_from_slice(name);
        v.push(0);
        while !v.len().is_multiple_of(4) {
            v.push(0);
        }
        v.extend_from_slice(data);
        while !v.len().is_multiple_of(4) {
            v.push(0);
        }
        v
    }
    fn archive(name: &[u8], mode: u32, nlink: u32, data: &[u8]) -> Vec<u8> {
        let mut v = record(name, mode, nlink, data);
        v.extend(record(b"TRAILER!!!", 0, 1, b""));
        while !v.len().is_multiple_of(512) {
            v.push(0);
        }
        v
    }
    #[test]
    fn valid_archive_and_root() {
        let mut v = record(b".", 0o40755, 2, b"");
        v.extend(archive(b"./bin/init", 0o100755, 1, b"hello"));
        let mut count = 0;
        assert_eq!(
            unpack(&v, |e| {
                count += 1;
                if count == 1 {
                    assert_eq!(e.path, b".");
                    assert_eq!(e.mode, 0o40755);
                } else {
                    assert_eq!(e.path, b"bin/init");
                    assert_eq!(e.data, b"hello");
                }
                true
            }),
            Ok(())
        );
        assert_eq!(count, 2);
    }
    #[test]
    fn invalid_paths_links_and_truncation() {
        for name in [b"../a".as_slice(), b"/a", b"a/../b", b"a//b"] {
            assert_eq!(
                unpack(&archive(name, 0o100644, 1, b""), |_| true),
                Err(Error::InvalidName)
            );
        }
        assert_eq!(
            unpack(&archive(b"x", 0o100644, 2, b""), |_| true),
            Err(Error::Unsupported)
        );
        let v = archive(b"x", 0o100644, 1, b"data");
        let trailer_end =
            record(b"x", 0o100644, 1, b"data").len() + record(b"TRAILER!!!", 0, 1, b"").len();
        for n in 0..trailer_end {
            assert!(
                unpack(&v[..n], |_| true).is_err(),
                "accepted truncation at {n}"
            );
        }
        let mut v = v;
        *v.last_mut().unwrap() = 1;
        assert_eq!(unpack(&v, |_| true), Err(Error::TrailingData));
    }
    #[test]
    fn consumer_rejection_and_bad_hex() {
        let mut v = archive(b"x", 0o100644, 1, b"");
        assert_eq!(unpack(&v, |_| false), Err(Error::Rejected));
        v[8] = b'g';
        assert_eq!(unpack(&v, |_| true), Err(Error::InvalidHeader));
    }
    #[test]
    fn symlink_character_device_and_malformed_padding() {
        let mut v = record(b"link", 0o120777, 1, b"busybox");
        let mut dev = record(b"dev/null", 0o020666, 1, b"");
        dev[78..86].copy_from_slice(b"00000001");
        dev[86..94].copy_from_slice(b"00000003");
        v.extend(dev);
        v.extend(record(b"TRAILER!!!", 0, 1, b""));
        let mut seen = 0;
        assert_eq!(
            unpack(&v, |e| {
                seen += 1;
                if e.path == b"link" {
                    assert_eq!(e.data, b"busybox");
                } else {
                    assert_eq!((e.major, e.minor), (1, 3));
                }
                true
            }),
            Ok(())
        );
        assert_eq!(seen, 2);
        let mut v = archive(b"x", 0o100644, 1, b"a");
        v[113] = 1; // data starts at 112; byte 113 is data padding.
        assert_eq!(unpack(&v, |_| true), Err(Error::InvalidHeader));
    }
}
