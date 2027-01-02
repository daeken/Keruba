//! The runtime alias tag carries both the exact frame and permitted access.
//! Its two kind bits distinguish anonymous, read-only file, writable file
//! and immutable text entries.
use super::Perm;

// GPU mappings can also be read-only for the entire VMA lifetime. On
// GV11B the DMA aperture has at most 26 bits of 4 KiB page indices.
#[cfg(keruba_gv11b_gr)]
const GPU_READONLY: u32 = 1 << 27;
#[cfg(keruba_gv11b_gr)]
const FRAME_MASK: u32 = GPU_READONLY - 1;
#[cfg(not(keruba_gv11b_gr))]
const FRAME_MASK: u32 = (1 << 28) - 1;
const READ: u32 = 1 << 28;
const WRITE: u32 = 1 << 29;
#[cfg(any(keruba_file_alias, test))]
const FILE: u32 = 1 << 30;
#[cfg(any(keruba_file_alias, test))]
const MAY_WRITE: u32 = 1 << 31;
// The file write bit without the file bit represents immutable text.
#[cfg(feature = "server-root")]
const TEXT: u32 = MAY_WRITE;
const EXECUTE: u32 = READ | WRITE;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Entry(u32);

impl Entry {
    pub(super) const EMPTY: Self = Self(0);

    pub(super) fn new(frame: usize, perm: Perm) -> Self {
        assert_ne!(perm, Perm::Execute);
        Self::encode(frame, perm, 0)
    }

    #[cfg(keruba_gv11b_gr)]
    pub(super) fn gpu(frame: usize, perm: Perm, may_write: bool) -> Self {
        assert!(perm != Perm::Execute && (may_write || perm != Perm::Write));
        Self::encode(frame, perm, if may_write { 0 } else { GPU_READONLY })
    }

    fn encode(frame: usize, perm: Perm, kind: u32) -> Self {
        assert!(frame < FRAME_MASK as usize);
        let tag = match perm {
            Perm::None => 0,
            Perm::Read => READ,
            Perm::Write => WRITE,
            Perm::Execute => EXECUTE,
        };
        Self((frame as u32 + 1) | tag | kind)
    }

    #[cfg(feature = "server-root")]
    pub(super) fn text(frame: usize, perm: Perm) -> Self {
        assert!(perm != Perm::Write);
        Self::encode(frame, perm, TEXT)
    }

    #[cfg(feature = "server-root")]
    pub(super) fn is_text(self) -> bool {
        self.0 & (FILE | MAY_WRITE) == TEXT
    }

    #[cfg(any(keruba_file_alias, test))]
    pub(super) fn file(frame: usize, perm: Perm, writable: bool) -> Self {
        Self(Self::new(frame, perm).0 | FILE | (u32::from(writable) * MAY_WRITE))
    }

    #[cfg(any(keruba_file_alias, test))]
    pub(super) fn is_file(self) -> bool {
        self.0 & FILE != 0
    }

    #[cfg(any(keruba_file_alias, test))]
    pub(super) fn writable(self) -> bool {
        self.is_file() && self.0 & MAY_WRITE != 0
    }

    pub(super) fn index(self) -> usize {
        (self.0 & FRAME_MASK) as usize - 1
    }

    pub(super) fn perm(self) -> Perm {
        match self.0 & (READ | WRITE) {
            0 => Perm::None,
            READ => Perm::Read,
            WRITE => Perm::Write,
            EXECUTE => Perm::Execute,
            _ => unreachable!("invalid shared permission"),
        }
    }

    pub(super) fn with_perm(self, perm: Perm) -> Self {
        assert!(self.allows(perm));
        let kind = self.0 & !(FRAME_MASK | READ | WRITE);
        Self::encode(self.index(), perm, kind)
    }

    pub(super) fn allows(self, perm: Perm) -> bool {
        #[cfg(keruba_gv11b_gr)]
        if self.0 & GPU_READONLY != 0 {
            return matches!(perm, Perm::Read | Perm::None);
        }
        #[cfg(feature = "server-root")]
        if self.is_text() {
            return super::retirement::permitted(true, perm);
        }
        #[cfg(any(keruba_file_alias, test))]
        if self.is_file() && perm == Perm::Write {
            return self.writable();
        }
        perm != Perm::Execute
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn anonymous_and_file_entries_cannot_gain_execute_permission() {
        let frame = 1 << 26;
        let anonymous = Entry::new(frame, Perm::Write);
        let read_only = Entry::file(frame + 1, Perm::Read, false);
        let may_write = Entry::file(frame + 2, Perm::None, true);
        assert!(!anonymous.allows(Perm::Execute));
        assert!(!read_only.allows(Perm::Write));
        assert!(!may_write.allows(Perm::Execute));
        assert!(may_write.with_perm(Perm::Write).writable());
        assert_eq!(read_only.with_perm(Perm::None).index(), frame + 1);
    }

    #[cfg(feature = "server-root")]
    #[test]
    fn text_decodes_high_frame_without_file_rights_and_cannot_gain_write() {
        let frame = FRAME_MASK as usize - 1;
        let text = Entry::text(frame, Perm::Execute);
        assert!(text.is_text());
        assert!(!text.is_file());
        assert!(!text.writable());
        assert!(!text.allows(Perm::Write));
        assert_eq!(text.perm(), Perm::Execute);
        for perm in [Perm::None, Perm::Read, Perm::Execute] {
            let alias = text.with_perm(perm);
            assert_eq!(alias.index(), frame);
            assert_eq!(alias.perm(), perm);
            assert!(alias.is_text());
            assert!(!alias.allows(Perm::Write));
        }
    }
}
