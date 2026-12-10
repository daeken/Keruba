//! Standalone host realization of ADR 0002; no production bootstrap or API.
#![cfg(test)]
#![forbid(unsafe_code)]

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

const NAME_MAX: usize = 31;
const FILE_MAX: usize = 256;
const READ: u8 = 1;
const WRITE: u8 = 2;
const REVOKE_SELF: u8 = 4;
const IO: u8 = READ | WRITE;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Error {
    Stale,
    Denied,
    Invalid,
    Exists,
    NotFound,
    NoSpace,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Root {
    A = 0,
    B = 1,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Principal {
    Primary,
    Peer,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Scope {
    instance: u64,
    root: Root,
    holder: Principal,
}

// Exactly one non-recycled file incarnation can exist per (instance, root).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FileId {
    instance: u64,
    root: Root,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DirId {
    PrimaryA,
    PrimaryAWithoutRevoke,
    PrimaryB,
    PeerB,
}

#[derive(Clone, Copy)]
enum Open {
    Create,
    Lookup,
}

impl DirId {
    // Immutable fixture manifest. IDs are never reassigned during an instance.
    fn scope(self, instance: u64) -> Scope {
        let (root, holder) = match self {
            Self::PrimaryA | Self::PrimaryAWithoutRevoke => (Root::A, Principal::Primary),
            Self::PrimaryB => (Root::B, Principal::Primary),
            Self::PeerB => (Root::B, Principal::Peer),
        };
        Scope {
            instance,
            root,
            holder,
        }
    }

    fn allows(self, op: Open) -> bool {
        match self {
            Self::PrimaryA | Self::PrimaryAWithoutRevoke => true,
            Self::PrimaryB => matches!(op, Open::Create),
            Self::PeerB => matches!(op, Open::Lookup),
        }
    }

    fn ceiling(self) -> u8 {
        match self {
            Self::PrimaryAWithoutRevoke => READ, // Negative fixture: cannot issue a file grant.
            Self::PrimaryB => READ | REVOKE_SELF,
            Self::PrimaryA | Self::PeerB => IO | REVOKE_SELF,
        }
    }
}

#[derive(Clone, Copy)]
struct DirGrant {
    scope: Scope,
    id: DirId,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FileGrant {
    scope: Scope,
    slot: usize,
    generation: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Record {
    scope: Scope,
    object: FileId,
    source: DirId,
    rights: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Slot {
    Free(u64),
    Live(u64, Record),
    Retired,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Name {
    len: usize,
    bytes: [u8; NAME_MAX],
}

impl Name {
    fn checked(component: &[u8]) -> Result<Self, Error> {
        if component.is_empty()
            || component.len() > NAME_MAX
            || component == b"."
            || component == b".."
            || component.iter().any(|b| matches!(b, 0 | b'/'))
        {
            return Err(Error::Invalid);
        }
        let len = component.len();
        let mut bytes = [0; NAME_MAX];
        bytes[..len].copy_from_slice(component);
        Ok(Self { len, bytes })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct File {
    id: FileId,
    name: Name,
    len: usize,
    bytes: [u8; FILE_MAX],
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct RootState {
    file: Option<File>,
    slots: [Slot; 2],
}

impl RootState {
    const EMPTY: Self = Self {
        file: None,
        slots: [Slot::Free(1); 2],
    };
}

#[derive(Debug, PartialEq, Eq)]
struct Readout {
    len: usize,
    bytes: [u8; FILE_MAX],
}

#[derive(Debug, PartialEq, Eq)]
struct Complete;

struct Store {
    instance: u64,
    roots: [RootState; 2],
}

struct BootGrants {
    primary_a: DirGrant,
    primary_a_without_revoke: DirGrant,
    primary_b: DirGrant,
    peer_b: DirGrant,
}

// Relaxed is sufficient for distinct ids: only this atomic's modification order
// matters. A bootstrap is not an admission and has no contention progress claim.
static NEXT_INSTANCE: AtomicU64 = AtomicU64::new(1);

fn issue_instance(counter: &AtomicU64) -> Result<u64, Error> {
    counter
        .try_update(Relaxed, Relaxed, |id| id.checked_add(1))
        .map_err(|_| Error::NoSpace)
}

impl Store {
    fn bootstrap() -> Result<(Self, BootGrants), Error> {
        let instance = issue_instance(&NEXT_INSTANCE)?;
        let mint = |id: DirId| DirGrant {
            scope: id.scope(instance),
            id,
        };
        Ok((
            Self {
                instance,
                roots: [RootState::EMPTY, RootState::EMPTY],
            },
            BootGrants {
                primary_a: mint(DirId::PrimaryA),
                primary_a_without_revoke: mint(DirId::PrimaryAWithoutRevoke),
                primary_b: mint(DirId::PrimaryB),
                peer_b: mint(DirId::PeerB),
            },
        ))
    }

    // Private fixture entries, not request inputs. The entry has the exclusive
    // store borrow, no callbacks, and no way to select a different principal.
    fn enter_primary(&mut self) -> Entry<'_> {
        Entry {
            store: self,
            caller: Principal::Primary,
        }
    }

    fn enter_peer(&mut self) -> Entry<'_> {
        Entry {
            store: self,
            caller: Principal::Peer,
        }
    }
}

struct Entry<'a> {
    store: &'a mut Store,
    caller: Principal,
}

impl Entry<'_> {
    fn check_scope(&self, at: Root, scope: Scope) -> Result<(), Error> {
        if scope.instance != self.store.instance {
            return Err(Error::Stale);
        }
        if scope.root != at || scope.holder != self.caller {
            return Err(Error::Denied);
        }
        Ok(())
    }

    fn create(
        &mut self,
        at: Root,
        dir: DirGrant,
        name: &[u8],
        want: u8,
    ) -> Result<FileGrant, Error> {
        self.open(at, dir, name, want, Open::Create)
    }

    fn lookup(
        &mut self,
        at: Root,
        dir: DirGrant,
        name: &[u8],
        want: u8,
    ) -> Result<FileGrant, Error> {
        self.open(at, dir, name, want, Open::Lookup)
    }

    fn open(
        &mut self,
        at: Root,
        dir: DirGrant,
        component: &[u8],
        want: u8,
        op: Open,
    ) -> Result<FileGrant, Error> {
        self.check_scope(at, dir.scope)?;
        if dir.id.scope(self.store.instance) != dir.scope {
            return Err(Error::Stale);
        }
        if !dir.id.allows(op) {
            return Err(Error::Denied);
        }
        let name = Name::checked(component)?;
        if want == 0 || want & !IO != 0 {
            return Err(Error::Invalid);
        }
        // The ceiling constrains the entire issued grant, not just `want`.
        let issued = want | REVOKE_SELF;
        if issued & !dir.id.ceiling() != 0 {
            return Err(Error::Denied);
        }
        let root = &mut self.store.roots[at as usize];
        let object = match (op, &root.file) {
            (Open::Create, Some(file)) if file.name == name => return Err(Error::Exists),
            (Open::Create, Some(_)) => return Err(Error::NoSpace),
            (Open::Create, None) => FileId {
                instance: self.store.instance,
                root: at,
            },
            (Open::Lookup, Some(file)) if file.name == name => file.id,
            (Open::Lookup, _) => return Err(Error::NotFound),
        };
        let (slot, generation) = root
            .slots
            .iter()
            .enumerate()
            .find_map(|(i, slot)| match *slot {
                Slot::Free(generation) => Some((i, generation)),
                _ => None,
            })
            .ok_or(Error::NoSpace)?;

        // Commit: all request checks and reservations are finished under the
        // same borrow; these assignments cannot fail with the checked indices.
        if matches!(op, Open::Create) {
            root.file = Some(File {
                id: object,
                name,
                len: 0,
                bytes: [0; FILE_MAX],
            });
        }
        root.slots[slot] = Slot::Live(
            generation,
            Record {
                scope: dir.scope,
                object,
                source: dir.id,
                rights: issued,
            },
        );
        Ok(FileGrant {
            scope: dir.scope,
            slot,
            generation,
        })
    }

    // Internal only: no reference to a file or slot escapes a transition.
    fn check_file(
        &mut self,
        at: Root,
        token: FileGrant,
        required: u8,
    ) -> Result<(&mut File, &mut Slot), Error> {
        self.check_scope(at, token.scope)?;
        let RootState { file, slots } = &mut self.store.roots[at as usize];
        let slot = slots.get_mut(token.slot).ok_or(Error::Stale)?;
        let Slot::Live(generation, record) = *slot else {
            return Err(Error::Stale);
        };
        let file = file.as_mut().ok_or(Error::Stale)?;
        if generation != token.generation
            || record.scope != token.scope
            || record.object != file.id
            || record.source.scope(self.store.instance) != record.scope
        {
            return Err(Error::Stale);
        }
        if record.rights & required != required {
            return Err(Error::Denied);
        }
        Ok((file, slot))
    }

    fn read(
        &mut self,
        at: Root,
        token: FileGrant,
        offset: u64,
        count: u64,
    ) -> Result<Readout, Error> {
        let (file, _) = self.check_file(at, token, READ)?;
        let (start, end) = io_bounds(offset, count)?;
        let len = end.min(file.len).saturating_sub(start);
        let mut bytes = [0; FILE_MAX];
        bytes[..len].copy_from_slice(&file.bytes[start..start + len]);
        Ok(Readout { len, bytes })
    }

    fn write(
        &mut self,
        at: Root,
        token: FileGrant,
        offset: u64,
        bytes: &[u8],
    ) -> Result<usize, Error> {
        let (file, _) = self.check_file(at, token, WRITE)?;
        let count = u64::try_from(bytes.len()).map_err(|_| Error::Invalid)?;
        let (start, end) = io_bounds(offset, count)?;
        if start > file.len {
            return Err(Error::Invalid);
        }
        file.bytes[start..end].copy_from_slice(bytes);
        file.len = file.len.max(end);
        Ok(bytes.len())
    }

    fn revoke(&mut self, at: Root, token: FileGrant) -> Result<Complete, Error> {
        let (_, slot) = self.check_file(at, token, REVOKE_SELF)?;
        *slot = match token.generation.checked_add(1) {
            Some(next) => Slot::Free(next),
            None => Slot::Retired,
        };
        Ok(Complete)
    }
}

fn io_bounds(offset: u64, count: u64) -> Result<(usize, usize), Error> {
    let end = offset
        .checked_add(count)
        .filter(|end| *end <= FILE_MAX as u64)
        .ok_or(Error::Invalid)?;
    Ok((offset as usize, end as usize))
}

mod tests;
