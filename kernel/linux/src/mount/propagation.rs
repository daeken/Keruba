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

impl Mounts {
    pub(crate) fn is_shared(&self, id: u64) -> bool {
        id != 0 && self.shared.contains(&id)
    }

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
        self.set_shared(selected.id, shared);
        if flags & REC != 0 {
            let roots = [Some(ROOT), fs.ext4_root(), fs.proc_root(), self.pts];
            for other in roots
                .into_iter()
                .flatten()
                .chain(fs.tmpfs_mounts().map(|m| m.root))
            {
                if other != root && fs.directory_within(other, root) {
                    self.set_shared(fs.mount_identity(other, self.pts).id, shared);
                }
            }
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
}
