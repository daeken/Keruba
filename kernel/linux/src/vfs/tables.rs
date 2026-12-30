//! Fixed VFS namespace arrays. Disk builds keep them in kernel BSS.
//! Hosted disk builds own equally sized arrays outside the test stack.
//! RAM-only builds retain the smaller inline arrays.
use super::{DirectoryEntry, Inode, MAX_DIRENTS, MAX_INODES, Name, info};

pub(super) type Inodes<'a> = Table<'a, Inode, { MAX_INODES + info::SLOTS }>;
pub(super) type Entries<'a> = Table<'a, Option<DirectoryEntry>, { MAX_DIRENTS + info::SLOTS }>;
pub(super) type Detached<'a> = Table<'a, Name, MAX_INODES>;

#[cfg(feature = "disk")]
pub(super) type Attributes<'a> = Table<'a, Option<crate::ext4::Attributes>, MAX_INODES>;

#[cfg(not(feature = "disk"))]
pub(super) type Table<'a, T, const N: usize> = [T; N];

#[cfg(all(feature = "disk", not(target_os = "none")))]
mod hosted {
    extern crate alloc;
    pub(crate) type Table<'a, T, const N: usize> = alloc::boxed::Box<[T; N]>;

    pub(crate) fn filled<T: Copy, const N: usize>(value: T) -> Table<'static, T, N> {
        let items = alloc::vec![value; N].into_boxed_slice();
        match items.try_into() {
            Ok(array) => array,
            Err(_) => unreachable!("allocated exactly N slots"),
        }
    }
}
#[cfg(all(feature = "disk", not(target_os = "none")))]
pub(super) use hosted::{Table, filled};

#[cfg(all(feature = "disk", target_os = "none"))]
pub(super) type Table<'a, T, const N: usize> = &'a mut [T; N];

#[cfg(all(feature = "disk", target_os = "none"))]
pub struct DiskTables {
    // Empty inode slots still contain a nonzero parent generation. Deferring
    // their construction keeps the raw image free of repeated empty slots.
    inodes: core::mem::MaybeUninit<[Inode; MAX_INODES + info::SLOTS]>,
    entries: [Option<DirectoryEntry>; MAX_DIRENTS + info::SLOTS],
    detached: [Name; MAX_INODES],
    attrs: [Option<crate::ext4::Attributes>; MAX_INODES],
}

#[cfg(all(feature = "disk", target_os = "none"))]
const _: () = assert!(core::mem::size_of::<DiskTables>() <= 1024 * 1024);

#[cfg(all(feature = "disk", target_os = "none"))]
impl DiskTables {
    pub const EMPTY: Self = Self {
        inodes: core::mem::MaybeUninit::uninit(),
        entries: [None; MAX_DIRENTS + info::SLOTS],
        detached: [Name::EMPTY; MAX_INODES],
        attrs: [None; MAX_INODES],
    };

    pub(super) fn reset(&mut self) -> (Inodes<'_>, Entries<'_>, Detached<'_>, Attributes<'_>) {
        let inodes = self.inodes.write([Inode::EMPTY; MAX_INODES + info::SLOTS]);
        self.entries.fill(None);
        self.detached.fill(Name::EMPTY);
        self.attrs.fill(None);
        (
            inodes,
            &mut self.entries,
            &mut self.detached,
            &mut self.attrs,
        )
    }
}
