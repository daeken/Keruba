//! Shared open descriptions for the bounded tmpfs filesystem contexts.
use super::{EBADF, EINVAL, ENFILE, EventTarget, Fds, FileLimit, Files, Result, Target};
use crate::vfs::{Node, Vfs, tmpfs::Options};

pub(super) const CONTEXTS: usize = 8;

#[derive(Clone, Copy)]
pub enum Phase {
    Configure,
    Created(Node),
    Mounted(Node),
}

pub struct Context {
    pub options: Options,
    pub phase: Phase,
    pub readonly: Option<bool>,
    source: [u8; 255],
    source_len: u8,
}

impl Context {
    fn new() -> Self {
        Self {
            options: Options::default(),
            phase: Phase::Configure,
            readonly: None,
            source: [0; 255],
            source_len: 0,
        }
    }

    pub fn source(&self) -> &[u8] {
        &self.source[..usize::from(self.source_len)]
    }

    pub fn set_source(&mut self, label: &[u8]) -> Result<()> {
        let length = u8::try_from(label.len()).map_err(|_| 36)?;
        self.source[..label.len()].copy_from_slice(label);
        self.source_len = length;
        Ok(())
    }
}

impl Files {
    pub fn fsopen_tmpfs(&mut self, fds: &mut Fds, limit: FileLimit, cloexec: bool) -> Result<i32> {
        self.check_install(fds, limit)?;
        let id = self
            .mount_contexts
            .iter()
            .position(Option::is_none)
            .ok_or(ENFILE)?;
        let fd = self.install_named(
            fds,
            limit,
            Target::Event(EventTarget::MountContext(id)),
            2,
            cloexec,
            None,
        )?;
        self.mount_contexts[id] = Some(Context::new());
        Ok(fd)
    }

    pub fn mount_context(&self, fds: &Fds, fd: i32) -> Result<&Context> {
        let Target::Event(EventTarget::MountContext(id)) = self.target(fds, fd)? else {
            return Err(EINVAL);
        };
        self.mount_contexts[id].as_ref().ok_or(EBADF)
    }

    pub fn mount_context_mut(&mut self, fds: &Fds, fd: i32) -> Result<&mut Context> {
        let Target::Event(EventTarget::MountContext(id)) = self.target(fds, fd)? else {
            return Err(EINVAL);
        };
        self.mount_contexts[id].as_mut().ok_or(EBADF)
    }

    pub(super) fn close_mount_context(&mut self, id: usize, fs: &mut Vfs<'_>) -> Result<()> {
        let context = self.mount_contexts[id].take().ok_or(EBADF)?;
        if let Phase::Created(root) | Phase::Mounted(root) = context.phase {
            fs.release(root)?;
        }
        Ok(())
    }

    pub fn has_tmpfs_writers(&self, fs: &Vfs<'_>, root: Node) -> bool {
        self.ofds.iter().flatten().any(|ofd| {
            matches!(ofd.flags & super::O_ACCMODE, 1 | 2)
                && matches!(ofd.target, Target::File(node) if fs.tmpfs_for(node).is_some_and(|m| m.root == root))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duplicated_and_forked_context_pins_its_superblock_until_last_close() {
        let mut arena = [0; 4096];
        let mut fs = Vfs::new(&mut arena);
        let mut files = Files::new();
        let mut parent = Fds::new();
        let fd = files
            .fsopen_tmpfs(&mut parent, FileLimit::INITIAL, true)
            .unwrap();
        let alias = files.dup(&mut parent, FileLimit::INITIAL, fd).unwrap();
        let root = fs
            .create_detached_tmpfs(b"private", Options::default())
            .unwrap();
        files.mount_context_mut(&parent, alias).unwrap().phase = Phase::Created(root);
        let mut child = files.fork(&parent).unwrap();
        files.close_all(&mut parent, &mut fs, |_| {}).unwrap();
        assert!(
            matches!(files.mount_context(&child, fd).unwrap().phase, Phase::Created(node) if node == root)
        );
        files.close_exec(&mut child, &mut fs, |_| {}).unwrap();
        assert!(fs.stat(root).is_ok());
        files.close(&mut child, alias, &mut fs, |_| {}).unwrap();
        assert!(fs.stat(root).is_err());
        let new = files
            .fsopen_tmpfs(&mut child, FileLimit::INITIAL, false)
            .unwrap();
        assert!(matches!(
            files.mount_context(&child, new).unwrap().phase,
            Phase::Configure
        ));
    }
}
