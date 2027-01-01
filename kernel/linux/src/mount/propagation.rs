//! Shared/private state in the one supported mount namespace. No bind
//! replicas or namespace copies exist, so each shared mount has a peer
//! group of one. Its mount ID gives that group a unique, stable number.
use super::{MS_SILENT, Mounts, Node, ROOT, Result, vfs::Vfs};

pub(super) const REC: usize = 1 << 14;
const UNBINDABLE: usize = 1 << 17;
const PRIVATE: usize = 1 << 18;
const SLAVE: usize = 1 << 19;
const SHARED: usize = 1 << 20;
pub(super) const TYPES: usize = SHARED | PRIVATE | SLAVE | UNBINDABLE;

#[cfg(all(test, keruba_dynamic_disk))]
std::thread_local! {
    static FAIL_SHARED_RESERVATION: core::cell::Cell<bool> = const { core::cell::Cell::new(false) };
}

impl Mounts {
    pub(crate) fn is_shared(&self, id: u64) -> bool {
        id != 0 && self.shared.contains(&id)
    }

    #[cfg(keruba_dynamic_disk)]
    pub(crate) fn reserve_shared(&mut self, additional: usize) -> Result<()> {
        if additional <= self.shared.capacity() - self.shared.len() {
            return Ok(());
        }
        #[cfg(test)]
        if FAIL_SHARED_RESERVATION.with(|fail| fail.replace(false)) {
            return Err(12);
        }
        self.shared
            .try_reserve(additional)
            .or_else(|_| self.shared.try_reserve_exact(additional))
            .map_err(|_| 12)
    }

    #[cfg(keruba_dynamic_disk)]
    pub(crate) fn set_shared(&mut self, id: u64, shared: bool) {
        assert_ne!(id, 0);
        if let Some(index) = self.shared.iter().position(|&entry| entry == id) {
            if !shared {
                self.shared.swap_remove(index);
                if self.shared.is_empty() {
                    self.shared = Default::default();
                }
            }
        } else if shared {
            // Every caller reserves all needed slots before changing state.
            assert!(self.shared.len() < self.shared.capacity());
            self.shared.push(id);
        }
    }

    #[cfg(not(keruba_dynamic_disk))]
    pub(crate) fn set_shared(&mut self, id: u64, shared: bool) {
        assert_ne!(id, 0);
        if let Some(entry) = self.shared.iter_mut().find(|entry| **entry == id) {
            if !shared {
                *entry = 0;
            }
        } else if shared {
            // One slot per possible live mount. Unmount and detach always
            // discard the id before a replacement can take its place.
            *self
                .shared
                .iter_mut()
                .find(|entry| **entry == 0)
                .expect("mount count") = id;
        }
    }

    pub(super) fn attach_tmpfs(
        &mut self,
        fs: &mut Vfs<'_>,
        root: Node,
        covered: Node,
    ) -> Result<()> {
        let shared = self.is_shared(fs.mount_identity(covered, self.pts).id);
        #[cfg(keruba_dynamic_disk)]
        if shared {
            self.reserve_shared(1)?;
        }
        fs.attach_tmpfs(root, covered)?;
        if shared {
            self.set_shared(fs.mount_identity(root, self.pts).id, true);
        }
        self.changed();
        Ok(())
    }

    pub(super) fn detach_tmpfs(&mut self, fs: &mut Vfs<'_>, root: Node) -> Result<()> {
        let id = fs.mount_identity(root, self.pts).id;
        fs.detach_tmpfs(root)?;
        self.set_shared(id, false);
        self.changed();
        Ok(())
    }

    pub(super) fn propagation(&mut self, fs: &Vfs<'_>, root: Node, flags: usize) -> Result<usize> {
        let mode = flags & TYPES;
        if mode.count_ones() != 1 || flags & !(TYPES | REC | MS_SILENT) != 0 {
            return Err(22);
        }
        if !matches!(mode, PRIVATE | SHARED) {
            return Err(95);
        }
        let selected = fs.mount_identity(root, self.pts);
        if !selected.root || fs.on_detached_tmpfs(root) {
            return Err(22);
        }
        let shared = mode == SHARED;
        let pts = self.pts;
        let targets = || {
            let descendants = (flags & REC != 0)
                .then(|| {
                    [Some(ROOT), fs.ext4_root(), fs.proc_root(), pts]
                        .into_iter()
                        .flatten()
                        .chain(fs.tmpfs_mounts().map(|mount| mount.root))
                        .filter(move |&other| other != root && fs.directory_within(other, root))
                        .map(|other| fs.mount_identity(other, pts).id)
                })
                .into_iter()
                .flatten();
            core::iter::once(selected.id).chain(descendants)
        };

        #[cfg(keruba_dynamic_disk)]
        if shared {
            let additional = targets().filter(|&id| !self.is_shared(id)).count();
            self.reserve_shared(additional)?;
        }
        for id in targets() {
            self.set_shared(id, shared);
        }
        self.changed();
        Ok(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use keruba_linux::vfs::tmpfs::Options;

    #[test]
    fn recursive_and_single_changes_keep_groups_independent() {
        let mut fs = Vfs::new(&mut []);
        let a = fs.mkdir(ROOT, b"a", 0o755, 0).unwrap();
        fs.mount_tmpfs(a, b"tmpfs", 0, Options::parse(b"").unwrap())
            .unwrap();
        let top = fs.lookup(ROOT, b"a", true).unwrap();
        let nested = fs.mkdir(top, b"p", 0o755, 0).unwrap();
        fs.mount_tmpfs(nested, b"inner", 0, Options::parse(b"").unwrap())
            .unwrap();
        let inner = fs.lookup(top, b"p", true).unwrap();
        let inner_id = fs.mount_identity(inner, None).id;
        let mut mounts = Mounts::default();
        let id = fs.mount_identity(top, None).id;
        assert_eq!(mounts.propagation(&fs, ROOT, SHARED | REC), Ok(0));
        assert!(mounts.is_shared(1) && mounts.is_shared(id) && mounts.is_shared(inner_id));
        assert_eq!(mounts.propagation(&fs, top, PRIVATE), Ok(0));
        assert!(mounts.is_shared(1) && !mounts.is_shared(id) && mounts.is_shared(inner_id));
        assert_eq!(mounts.propagation(&fs, top, PRIVATE | REC), Ok(0));
        assert!(mounts.is_shared(1) && !mounts.is_shared(id) && !mounts.is_shared(inner_id));
        assert_eq!(mounts.epoch, 3);
        let ordinary = fs.mkdir(ROOT, b"ordinary", 0o755, 0).unwrap();
        assert_eq!(mounts.propagation(&fs, ordinary, SHARED), Err(22));
        assert_eq!(mounts.propagation(&fs, ROOT, SHARED | PRIVATE), Err(22));
        assert_eq!(mounts.propagation(&fs, ROOT, SHARED | 1), Err(22));
        assert_eq!(mounts.propagation(&fs, ROOT, SLAVE), Err(95));
        assert_eq!(mounts.epoch, 3);
        assert!(mounts.is_shared(1));
    }
    #[cfg(keruba_dynamic_disk)]
    #[test]
    fn recursive_propagation_scales_and_reserves_before_changing_mounts() {
        let mut fs = Vfs::new_disk_heap(|| (64 << 20, 64 << 20));
        let family_cover = fs.mkdir(ROOT, b"family", 0o755, 0).unwrap();
        fs.mount_tmpfs(family_cover, b"family", 0, Options::default())
            .unwrap();
        let family = fs.chdir(ROOT, b"family").unwrap();
        let outside_cover = fs.mkdir(ROOT, b"outside", 0o755, 0).unwrap();
        fs.mount_tmpfs(outside_cover, b"outside", 0, Options::default())
            .unwrap();
        let outside = fs.chdir(ROOT, b"outside").unwrap();
        let outside_id = fs.mount_identity(outside, None).id;
        let mut family_ids = vec![fs.mount_identity(family, None).id];
        for n in 0..40 {
            let name = format!("m{n}");
            let cover = fs.mkdir(family, name.as_bytes(), 0o755, 0).unwrap();
            fs.mount_tmpfs(cover, name.as_bytes(), 0, Options::default())
                .unwrap();
            let mounted = fs.chdir(family, name.as_bytes()).unwrap();
            family_ids.push(fs.mount_identity(mounted, None).id);
        }

        let mut mounts = Mounts::default();
        mounts.propagation(&fs, ROOT, SHARED).unwrap();
        FAIL_SHARED_RESERVATION.with(|fail| fail.set(true));
        assert_eq!(mounts.propagation(&fs, family, SHARED | REC), Err(12));
        assert_eq!(mounts.epoch, 1);
        assert!(family_ids.iter().all(|&id| !mounts.is_shared(id)));
        assert!(mounts.is_shared(1));
        assert!(!mounts.is_shared(outside_id));

        assert_eq!(mounts.propagation(&fs, family, SHARED | REC), Ok(0));
        assert!(family_ids.iter().all(|&id| mounts.is_shared(id)));
        assert!(!mounts.is_shared(outside_id));
        assert_eq!(mounts.propagation(&fs, family, PRIVATE | REC), Ok(0));
        assert!(family_ids.iter().all(|&id| !mounts.is_shared(id)));
        assert!(mounts.is_shared(1));
        assert_eq!(mounts.epoch, 3);
    }

    #[cfg(keruba_dynamic_disk)]
    #[test]
    fn detached_mount_inherits_only_after_attachment_and_releases_its_group() {
        let mut fs = Vfs::new_disk_heap(|| (64 << 20, 64 << 20));
        let covered = fs.mkdir(ROOT, b"target", 0o755, 0).unwrap();
        let detached = fs
            .create_detached_tmpfs(b"private", Options::default())
            .unwrap();
        let id = fs.mount_identity(detached, None).id;
        let mut mounts = Mounts::default();
        mounts.propagation(&fs, ROOT, SHARED).unwrap();
        mounts.shared.shrink_to_fit();
        assert_eq!(mounts.shared.len(), mounts.shared.capacity());
        FAIL_SHARED_RESERVATION.with(|fail| fail.set(true));
        assert_eq!(mounts.attach_tmpfs(&mut fs, detached, covered), Err(12));
        assert_eq!(mounts.epoch, 1);
        assert!(fs.on_detached_tmpfs(detached));
        assert_eq!(fs.chdir(ROOT, b"target"), Ok(covered));
        assert!(!mounts.is_shared(id));

        mounts.attach_tmpfs(&mut fs, detached, covered).unwrap();
        assert!(mounts.is_shared(id));
        assert_eq!(fs.chdir(ROOT, b"target"), Ok(detached));
        assert_eq!(mounts.detach_tmpfs(&mut fs, detached), Ok(()));
        assert!(!mounts.is_shared(id));
        assert!(fs.on_detached_tmpfs(detached));
        assert_eq!(fs.chdir(ROOT, b"target"), Ok(covered));
        fs.release(detached).unwrap();

        let replacement = fs
            .create_detached_tmpfs(b"replacement", Options::default())
            .unwrap();
        let replacement_id = fs.mount_identity(replacement, None).id;
        assert_ne!(replacement_id, id);
        assert!(!mounts.is_shared(replacement_id));
        mounts.attach_tmpfs(&mut fs, replacement, covered).unwrap();
        assert!(mounts.is_shared(replacement_id));
        assert!(!mounts.is_shared(id));
    }
}
