//! Small initrds keep the namespace inline. Larger initrds and disk
//! builds borrow their arrays from BSS, or use boxes in hosted tests.
//! The archive-only profile needs no disk tables or writeback buffers.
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

#[cfg(all(keruba_separate_tables, any(test, target_os = "none")))]
pub(super) const TABLES_BUDGET: usize = if cfg!(feature = "server-root") {
    70 * 1024 * 1024
} else if cfg!(feature = "large-root") {
    7 * 1024 * 1024
} else {
    1024 * 1024
};

#[cfg(not(keruba_separate_tables))]
pub(super) type Table<'a, T, const N: usize> = [T; N];

#[cfg(all(keruba_separate_tables, not(target_os = "none")))]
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
#[cfg(all(keruba_separate_tables, not(target_os = "none")))]
pub(super) use hosted::{Table, filled};

#[cfg(all(keruba_separate_tables, target_os = "none"))]
pub(super) type Table<'a, T, const N: usize> = &'a mut [T; N];

#[cfg(all(keruba_separate_tables, target_os = "none"))]
pub(super) struct Ready<'a> {
    pub inodes: Inodes<'a>,
    pub entries: Entries<'a>,
    pub proc_names: ProcNames<'a>,
    pub detached: Detached<'a>,
    #[cfg(feature = "disk")]
    pub disk_attrs: Attributes<'a>,
    #[cfg(feature = "large-root")]
    pub directory_slots: DirectorySlots<'a>,
    #[cfg(feature = "disk")]
    pub notifications: Notifications<'a>,
}

#[cfg(all(keruba_separate_tables, target_os = "none"))]
pub struct KernelTables {
    // Empty inode slots still contain a nonzero parent generation. Deferring
    // their construction keeps the raw image free of repeated empty slots.
    inodes: core::mem::MaybeUninit<[Inode; MAX_INODES + info::SLOTS]>,
    entries: [Option<DirectoryEntry>; MAX_DIRENTS],
    proc_names: [info::ProcName; info::SLOTS],
    detached: [Name; MAX_INODES],
    #[cfg(feature = "disk")]
    attrs: [Option<crate::ext4::Attributes>; MAX_INODES],
    #[cfg(feature = "disk")]
    notifications: [super::inotify::State; 1],
    #[cfg(feature = "large-root")]
    directory_slots: [super::namespace::SlotLinks; super::namespace::SLOTS],
}

#[cfg(all(keruba_separate_tables, target_os = "none"))]
const _: () = assert!(core::mem::size_of::<KernelTables>() <= TABLES_BUDGET);

#[cfg(all(keruba_separate_tables, target_os = "none"))]
impl KernelTables {
    pub const EMPTY: Self = Self {
        inodes: core::mem::MaybeUninit::uninit(),
        entries: [None; MAX_DIRENTS],
        proc_names: [info::ProcName::EMPTY; info::SLOTS],
        detached: [Name::EMPTY; MAX_INODES],
        #[cfg(feature = "disk")]
        attrs: [None; MAX_INODES],
        #[cfg(feature = "disk")]
        notifications: [super::inotify::State::EMPTY],
        #[cfg(feature = "large-root")]
        directory_slots: [super::namespace::SlotLinks::EMPTY; super::namespace::SLOTS],
    };

    pub(super) fn reset(&mut self) -> Ready<'_> {
        let inodes = self.inodes.write([Inode::EMPTY; MAX_INODES + info::SLOTS]);
        self.entries.fill(None);
        self.proc_names.fill(info::ProcName::EMPTY);
        self.detached.fill(Name::EMPTY);
        #[cfg(feature = "disk")]
        {
            self.attrs.fill(None);
            self.notifications.fill(super::inotify::State::EMPTY);
        }
        #[cfg(feature = "large-root")]
        self.directory_slots
            .fill(super::namespace::SlotLinks::EMPTY);
        Ready {
            inodes,
            entries: &mut self.entries,
            proc_names: &mut self.proc_names,
            detached: &mut self.detached,
            #[cfg(feature = "disk")]
            disk_attrs: &mut self.attrs,
            #[cfg(feature = "large-root")]
            directory_slots: &mut self.directory_slots,
            #[cfg(feature = "disk")]
            notifications: &mut self.notifications,
        }
    }
}
