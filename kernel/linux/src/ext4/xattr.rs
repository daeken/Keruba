//! Inline `user.*` extended attributes in 256-byte ext4 inodes with a
//! 32-byte extra inode area. The owning inode covers this tail with its CRC.

pub(crate) const TAIL_OFFSET: usize = 160;
pub(crate) const TAIL_SIZE: usize = 96;

const MAGIC: u32 = 0xea02_0000;
const HEADER: usize = 4;
const ENTRY_HEADER: usize = 16;
const END_MARKER: usize = 4;
const ALIGN: usize = 4;
const USER_INDEX: u8 = 1;
const USER_PREFIX: &[u8] = b"user.";
const NAME_MAX: usize = 255;
const VALUE_MAX: usize = 65_536;
const MAX_ENTRIES: usize = (TAIL_SIZE - HEADER - END_MARKER) / (ENTRY_HEADER + ALIGN);
const CREATE: u32 = 1;
const REPLACE: u32 = 2;

const EIO: i32 = 5;
const E2BIG: i32 = 7;
const EEXIST: i32 = 17;
const EINVAL: i32 = 22;
const ENOSPC: i32 = 28;
const ERANGE: i32 = 34;
const ENODATA: i32 = 61;
const EOPNOTSUPP: i32 = 95;

#[derive(Clone, Copy)]
pub(crate) struct Attributes {
    bytes: [u8; TAIL_SIZE],
}

#[derive(Clone, Copy)]
struct Entry<'a> {
    suffix: &'a [u8],
    value: &'a [u8],
    hash: u32,
    next: usize,
    value_span: Option<(usize, usize)>,
}

impl Attributes {
    pub(crate) const EMPTY: Self = Self {
        bytes: [0; TAIL_SIZE],
    };

    /// Validate the inode body layout and retain the original bytes.
    pub(crate) fn decode(tail: &[u8]) -> Result<Self, i32> {
        let attrs = Self {
            bytes: tail.try_into().map_err(|_| EOPNOTSUPP)?,
        };
        match read32(&attrs.bytes, 0) {
            0 => return Ok(attrs),
            MAGIC => {}
            _ => return Err(EIO),
        }

        let mut prior: [Option<Entry<'_>>; MAX_ENTRIES] = [None; MAX_ENTRIES];
        let mut first_value = TAIL_SIZE;
        let mut table_end = HEADER;
        for (index, record) in attrs.entries().enumerate() {
            let record = record?;
            *prior.get_mut(index).ok_or(EIO)? = Some(record);
            for earlier in prior[..index].iter().flatten() {
                if earlier.suffix == record.suffix
                    || overlaps(earlier.value_span, record.value_span)
                {
                    return Err(EIO);
                }
            }
            if let Some((start, _)) = record.value_span {
                first_value = first_value.min(start);
            }
            table_end = record.next;
        }
        if table_end + END_MARKER > first_value {
            return Err(EIO);
        }
        Ok(attrs)
    }

    pub(crate) fn encode(&self, tail: &mut [u8]) -> Result<(), i32> {
        if tail.len() != TAIL_SIZE {
            return Err(EOPNOTSUPP);
        }
        tail.copy_from_slice(&self.bytes);
        Ok(())
    }

    pub(crate) fn is_empty(&self) -> bool {
        read32(&self.bytes, 0) == 0 || read32(&self.bytes, HEADER) == 0
    }

    pub(crate) fn get(&self, name: &[u8]) -> Result<&[u8], i32> {
        self.find(user_suffix(name)?)?.ok_or(ENODATA)
    }

    /// Write NUL-separated full names. An empty destination queries the size.
    pub(crate) fn list(&self, dest: &mut [u8]) -> Result<usize, i32> {
        let mut len = 0;
        for record in self.entries() {
            len += USER_PREFIX.len() + record?.suffix.len() + 1;
        }
        if dest.is_empty() {
            return Ok(len);
        }
        if dest.len() < len {
            return Err(ERANGE);
        }

        let mut pos = 0;
        for record in self.entries() {
            let suffix = record?.suffix;
            let name = pos + USER_PREFIX.len();
            let end = name + suffix.len();
            dest[pos..name].copy_from_slice(USER_PREFIX);
            dest[name..end].copy_from_slice(suffix);
            dest[end] = 0;
            pos = end + 1;
        }
        Ok(len)
    }

    pub(crate) fn set(&mut self, name: &[u8], value: &[u8], flags: u32) -> Result<(), i32> {
        if flags & !(CREATE | REPLACE) != 0 {
            return Err(EINVAL);
        }
        let suffix = user_suffix(name)?;
        if value.len() > VALUE_MAX {
            return Err(E2BIG);
        }
        match self.find(suffix)? {
            Some(_) if flags & CREATE != 0 => return Err(EEXIST),
            None if flags & REPLACE != 0 => return Err(ENODATA),
            Some(old) if old == value => return Ok(()),
            _ => {}
        }
        self.rewrite(suffix, Some(value))
    }

    pub(crate) fn remove(&mut self, name: &[u8]) -> Result<(), i32> {
        let suffix = user_suffix(name)?;
        if self.find(suffix)?.is_none() {
            return Err(ENODATA);
        }
        self.rewrite(suffix, None)
    }

    fn find(&self, suffix: &[u8]) -> Result<Option<&[u8]>, i32> {
        for record in self.entries() {
            let record = record?;
            if record.suffix == suffix {
                return Ok(Some(record.value));
            }
        }
        Ok(None)
    }

    fn rewrite(&mut self, suffix: &[u8], replacement: Option<&[u8]>) -> Result<(), i32> {
        let mut builder = Builder::new();
        let mut remaining = replacement;
        for record in self.entries() {
            let record = record?;
            if record.suffix == suffix {
                if let Some(value) = remaining.take() {
                    builder.push(suffix, value, 0)?;
                }
            } else {
                builder.push(record.suffix, record.value, record.hash)?;
            }
        }
        if let Some(value) = remaining {
            builder.push(suffix, value, 0)?;
        }
        *self = builder.attrs;
        Ok(())
    }

    fn entries(&self) -> impl Iterator<Item = Result<Entry<'_>, i32>> {
        let mut pos = (read32(&self.bytes, 0) == MAGIC).then_some(HEADER);
        core::iter::from_fn(move || {
            let at = pos.take()?;
            let result = self.entry_at(at).transpose()?;
            if let Ok(record) = &result {
                pos = Some(record.next);
            }
            Some(result)
        })
    }

    fn entry_at(&self, at: usize) -> Result<Option<Entry<'_>>, i32> {
        let tail = self.bytes.get(at..).ok_or(EIO)?;
        if tail.len() < END_MARKER {
            return Err(EIO);
        }
        if read32(tail, 0) == 0 {
            return Ok(None);
        }
        if tail.len() < ENTRY_HEADER {
            return Err(EIO);
        }
        if tail[1] != USER_INDEX || read32(tail, 4) != 0 {
            return Err(EOPNOTSUPP);
        }
        let name_len = usize::from(tail[0]);
        let entry_len = ENTRY_HEADER + name_len.next_multiple_of(ALIGN);
        if name_len == 0 || entry_len + END_MARKER > tail.len() {
            return Err(EIO);
        }
        let suffix = &tail[ENTRY_HEADER..ENTRY_HEADER + name_len];
        if suffix.contains(&0) {
            return Err(EIO);
        }

        let size = read32(tail, 8);
        let (value, value_span) = if size == 0 {
            (&self.bytes[..0], None)
        } else {
            // In an inode body e_value_offs is relative to the first entry.
            let relative = usize::from(read16(tail, 2));
            if size > TAIL_SIZE as u32 || !relative.is_multiple_of(ALIGN) {
                return Err(EIO);
            }
            let start = HEADER + relative;
            let size = size as usize;
            let end = start + size.next_multiple_of(ALIGN);
            if end > TAIL_SIZE {
                return Err(EIO);
            }
            (&self.bytes[start..start + size], Some((start, end)))
        };
        Ok(Some(Entry {
            suffix,
            value,
            hash: read32(tail, 12),
            next: at + entry_len,
            value_span,
        }))
    }
}

struct Builder {
    attrs: Attributes,
    next_entry: usize,
    next_value: usize,
}

impl Builder {
    fn new() -> Self {
        Self {
            attrs: Attributes::EMPTY,
            next_entry: HEADER,
            next_value: TAIL_SIZE,
        }
    }

    fn push(&mut self, suffix: &[u8], value: &[u8], hash: u32) -> Result<(), i32> {
        let next = self.next_entry + ENTRY_HEADER + suffix.len().next_multiple_of(ALIGN);
        let value_at = self
            .next_value
            .checked_sub(value.len().next_multiple_of(ALIGN))
            .ok_or(ENOSPC)?;
        if next + END_MARKER > value_at {
            return Err(ENOSPC);
        }
        let buf = &mut self.attrs.bytes;
        put32(buf, 0, MAGIC);
        let entry = &mut buf[self.next_entry..next];
        entry[0] = suffix.len() as u8;
        entry[1] = USER_INDEX;
        if !value.is_empty() {
            put16(entry, 2, (value_at - HEADER) as u16);
        }
        put32(entry, 8, value.len() as u32);
        put32(entry, 12, hash);
        entry[ENTRY_HEADER..ENTRY_HEADER + suffix.len()].copy_from_slice(suffix);
        buf[value_at..value_at + value.len()].copy_from_slice(value);
        self.next_entry = next;
        self.next_value = value_at;
        Ok(())
    }
}

fn user_suffix(name: &[u8]) -> Result<&[u8], i32> {
    if name.is_empty() || name.len() > NAME_MAX {
        return Err(ERANGE);
    }
    if name.contains(&0) {
        return Err(EINVAL);
    }
    let suffix = name.strip_prefix(USER_PREFIX).ok_or(EOPNOTSUPP)?;
    if suffix.is_empty() {
        return Err(EINVAL);
    }
    Ok(suffix)
}

fn overlaps(left: Option<(usize, usize)>, right: Option<(usize, usize)>) -> bool {
    left.zip(right)
        .is_some_and(|((start, end), (other_start, other_end))| {
            start < other_end && other_start < end
        })
}

fn read16(bytes: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([bytes[at], bytes[at + 1]])
}

fn read32(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

fn put16(bytes: &mut [u8], at: usize, value: u16) {
    bytes[at..at + 2].copy_from_slice(&value.to_le_bytes());
}

fn put32(bytes: &mut [u8], at: usize, value: u32) {
    bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_raw_ibody_records_and_uses_offsets_relative_to_the_first_entry() {
        let mut raw = [0; TAIL_SIZE];
        raw[..4].copy_from_slice(&[0, 0, 2, 0xea]);
        raw[4..24].copy_from_slice(&[
            4, 1, 88, 0, 0, 0, 0, 0, 3, 0, 0, 0, 0, 0, 0, 0, b't', b'e', b's', b't',
        ]);
        raw[30] = 0x5a;
        raw[92..95].copy_from_slice(b"abc");

        let mut attrs = Attributes::decode(&raw).unwrap();
        assert_eq!(attrs.get(b"user.test"), Ok(b"abc".as_slice()));
        let mut encoded = [0; TAIL_SIZE];
        attrs.encode(&mut encoded).unwrap();
        assert_eq!(encoded, raw);
        attrs.set(b"user.blank", b"", 0).unwrap();
        attrs.encode(&mut encoded).unwrap();
        let reopened = Attributes::decode(&encoded).unwrap();
        assert_eq!(reopened.get(b"user.test"), Ok(b"abc".as_slice()));
        assert_eq!(reopened.get(b"user.blank"), Ok(b"".as_slice()));
    }

    #[test]
    fn lists_multiple_names_and_leaves_a_short_destination_untouched() {
        let mut attrs = Attributes::EMPTY;
        assert!(attrs.is_empty());
        assert_eq!(attrs.list(&mut []), Ok(0));
        attrs.set(b"user.one", b"first", CREATE).unwrap();
        attrs.set(b"user.two", b"", CREATE).unwrap();
        attrs.set(b"user.one", b"changed", REPLACE).unwrap();
        let names = b"user.one\0user.two\0";
        let mut dest = [0x55; 32];
        assert_eq!(attrs.list(&mut []), Ok(names.len()));
        assert_eq!(attrs.list(&mut dest[..names.len() - 1]), Err(ERANGE));
        assert_eq!(dest, [0x55; 32]);
        assert_eq!(attrs.list(&mut dest), Ok(names.len()));
        assert_eq!(&dest[..names.len()], names);
        assert_eq!(dest[names.len()], 0x55);
        assert_eq!(attrs.get(b"user.one"), Ok(b"changed".as_slice()));
        assert_eq!(attrs.get(b"user.two"), Ok(b"".as_slice()));
        attrs.remove(b"user.one").unwrap();
        assert_eq!(attrs.get(b"user.one"), Err(ENODATA));
        assert_eq!(attrs.get(b"user.two"), Ok(b"".as_slice()));
        attrs.remove(b"user.two").unwrap();
        assert!(attrs.is_empty());
        assert_eq!(attrs.bytes, Attributes::EMPTY.bytes);
    }

    #[test]
    fn accepts_the_exact_inline_capacity_and_keeps_failed_edits_retryable() {
        let mut attrs = Attributes::EMPTY;
        attrs.set(b"user.a", &[0x33; 68], 0).unwrap();
        let before = attrs.bytes;
        assert_eq!(attrs.set(b"user.a", &[0x55; 69], REPLACE), Err(ENOSPC));
        assert_eq!(attrs.set(b"user.b", b"", CREATE), Err(ENOSPC));
        assert_eq!(attrs.bytes, before);
        attrs.set(b"user.a", &[0x44; 68], REPLACE).unwrap();
        assert_eq!(attrs.get(b"user.a"), Ok([0x44; 68].as_slice()));
        attrs.set(b"user.a", b"small", REPLACE).unwrap();
        attrs.set(b"user.b", b"", CREATE).unwrap();
        assert_eq!(attrs.get(b"user.b"), Ok(b"".as_slice()));
        assert!(Attributes::decode(&attrs.bytes).is_ok());
    }

    #[test]
    fn create_replace_and_remove_report_linux_errors() {
        let mut attrs = Attributes::EMPTY;
        assert_eq!(attrs.set(b"user.a", b"a", REPLACE), Err(ENODATA));
        assert_eq!(attrs.set(b"user.a", b"a", CREATE | REPLACE), Err(ENODATA));
        assert_eq!(attrs.remove(b"user.a"), Err(ENODATA));
        assert_eq!(attrs.set(b"user.a", b"a", 4), Err(EINVAL));
        assert_eq!(attrs.set(b"security.a", b"a", 0), Err(EOPNOTSUPP));
        assert_eq!(attrs.set(b"user.", b"a", 0), Err(EINVAL));
        assert_eq!(attrs.get(b""), Err(ERANGE));
        assert_eq!(attrs.get(&[b'a'; NAME_MAX + 1]), Err(ERANGE));
        assert_eq!(attrs.get(b"user.a\0b"), Err(EINVAL));
        attrs.set(b"user.a", b"a", CREATE).unwrap();
        assert_eq!(attrs.set(b"user.a", b"b", CREATE), Err(EEXIST));
        assert_eq!(attrs.set(b"user.a", b"b", CREATE | REPLACE), Err(EEXIST));
        assert_eq!(attrs.get(b"user.a"), Ok(b"a".as_slice()));
    }

    #[test]
    fn rejects_bad_layouts_and_unsupported_external_values_or_namespaces() {
        let mut attrs = Attributes::EMPTY;
        attrs.set(b"user.a", b"one", 0).unwrap();
        attrs.set(b"user.b", b"two", 0).unwrap();
        let original = attrs.bytes;
        let first = HEADER;
        let second = HEADER + ENTRY_HEADER + ALIGN;

        let mut bad = original;
        put16(&mut bad, first + 2, 0);
        assert!(matches!(Attributes::decode(&bad), Err(EIO)));
        bad = original;
        put16(&mut bad, first + 2, u16::MAX);
        assert!(matches!(Attributes::decode(&bad), Err(EIO)));
        bad = original;
        let first_value = read16(&bad, first + 2);
        put16(&mut bad, second + 2, first_value);
        assert!(matches!(Attributes::decode(&bad), Err(EIO)));
        bad = original;
        bad[second + ENTRY_HEADER] = b'a';
        assert!(matches!(Attributes::decode(&bad), Err(EIO)));
        bad = original;
        put32(&mut bad, first + 4, 42);
        assert!(matches!(Attributes::decode(&bad), Err(EOPNOTSUPP)));
        bad = original;
        bad[first + 1] = 6;
        assert!(matches!(Attributes::decode(&bad), Err(EOPNOTSUPP)));
        assert!(matches!(
            Attributes::decode(&bad[..TAIL_SIZE - 1]),
            Err(EOPNOTSUPP)
        ));
    }
}
