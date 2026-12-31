//! Fixed VFS namespace arrays. Disk builds keep them in kernel BSS.
//! Hosted disk builds own equally sized arrays outside the test stack.
//! RAM-only builds retain the smaller inline arrays.
use super::{DirectoryEntry, Inode, MAX_DIRENTS, MAX_INODES, Name, info};

pub(super) type Inodes<'a> = Table<'a, Inode, { MAX_INODES + info::SLOTS }>;
pub(super) type Entries<'a> = Table<'a, Option<DirectoryEntry>, MAX_DIRENTS>;
pub(super) type ProcNames<'a> = Table<'a, info::ProcName, { info::SLOTS }>;
pub(super) type Detached<'a> = Table<'a, Name, MAX_INODES>;

#[cfg(feature = "disk")]
pub(super) type Attributes<'a> = Table<'a, Option<crate::ext4::Attributes>, MAX_INODES>;

#[cfg(feature = "disk")]
pub(super) type Notifications<'a> = Table<'a, super::inotify::State, 1>;

#[cfg(feature = "large-root")]
pub(super) type DirectorySlots<'a> =
    Table<'a, super::namespace::SlotLinks, { super::namespace::SLOTS }>;

#[cfg(all(feature = "disk", not(feature = "large-root"), target_os = "none"))]
type DirectorySlots<'a> = ();

#[cfg(all(feature = "disk", any(test, target_os = "none")))]
pub(super) const DISK_TABLES_BUDGET: usize = if cfg!(feature = "server-root") {
    70 * 1024 * 1024
} else if cfg!(feature = "large-root") {
    7 * 1024 * 1024
} else {
    1024 * 1024
};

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
    entries: [Option<DirectoryEntry>; MAX_DIRENTS],
    proc_names: [info::ProcName; info::SLOTS],
    detached: [Name; MAX_INODES],
    attrs: [Option<crate::ext4::Attributes>; MAX_INODES],
    notifications: [super::inotify::State; 1],
    #[cfg(feature = "large-root")]
    directory_slots: [super::namespace::SlotLinks; super::namespace::SLOTS],
}

#[cfg(all(feature = "disk", target_os = "none"))]
const _: () = assert!(core::mem::size_of::<DiskTables>() <= DISK_TABLES_BUDGET);

#[cfg(all(feature = "disk", target_os = "none"))]
impl DiskTables {
    pub const EMPTY: Self = Self {
        inodes: core::mem::MaybeUninit::uninit(),
        entries: [None; MAX_DIRENTS],
        proc_names: [info::ProcName::EMPTY; info::SLOTS],
        detached: [Name::EMPTY; MAX_INODES],
        attrs: [None; MAX_INODES],
        notifications: [super::inotify::State::EMPTY],
        #[cfg(feature = "large-root")]
        directory_slots: [super::namespace::SlotLinks::EMPTY; super::namespace::SLOTS],
    };

    pub(super) fn reset(
        &mut self,
    ) -> (
        Inodes<'_>,
        Entries<'_>,
        ProcNames<'_>,
        Detached<'_>,
        Attributes<'_>,
        DirectorySlots<'_>,
        Notifications<'_>,
    ) {
        let inodes = self.inodes.write([Inode::EMPTY; MAX_INODES + info::SLOTS]);
        self.entries.fill(None);
        self.proc_names.fill(info::ProcName::EMPTY);
        self.detached.fill(Name::EMPTY);
        self.attrs.fill(None);
        self.notifications.fill(super::inotify::State::EMPTY);
        #[cfg(feature = "large-root")]
        self.directory_slots
            .fill(super::namespace::SlotLinks::EMPTY);
        (
            inodes,
            &mut self.entries,
            &mut self.proc_names,
            &mut self.detached,
            &mut self.attrs,
            #[cfg(feature = "large-root")]
            &mut self.directory_slots,
            #[cfg(not(feature = "large-root"))]
            (),
            &mut self.notifications,
        )
    }
}
