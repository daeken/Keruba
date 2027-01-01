//! The unified cgroup2 namespace. Task membership and control file values
//! are supplied by the dispatcher, which owns the live task table.
use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Field {
    Controllers,
    SubtreeControl,
    Procs,
    Events,
    Type,
    Threads,
    Kill,
}

const FIELDS: [Field; 7] = [
    Field::Controllers,
    Field::SubtreeControl,
    Field::Procs,
    Field::Events,
    Field::Type,
    Field::Threads,
    Field::Kill,
];

impl Field {
    fn name(self) -> &'static [u8] {
        match self {
            Self::Controllers => b"cgroup.controllers",
            Self::SubtreeControl => b"cgroup.subtree_control",
            Self::Procs => b"cgroup.procs",
            Self::Events => b"cgroup.events",
            Self::Type => b"cgroup.type",
            Self::Threads => b"cgroup.threads",
            Self::Kill => b"cgroup.kill",
        }
    }

    pub fn readable(self) -> bool {
        self != Self::Kill
    }

    pub fn writable(self) -> bool {
        !matches!(self, Self::Controllers | Self::Events)
    }

    fn mode(self) -> u32 {
        match self {
            Self::Controllers | Self::Events => 0o444,
            Self::Kill => 0o200,
            _ => 0o644,
        }
    }
}

impl Vfs<'_> {
    pub fn cgroup_root(&self) -> Option<Node> {
        self.tmpfs_mounts()
            .find(|mount| mount.kind == tmpfs::Kind::Cgroup2)
            .map(|mount| mount.root)
    }

    pub fn cgroup_group(&self, node: Node) -> bool {
        self.tmpfs_for(node)
            .is_some_and(|mount| mount.kind == tmpfs::Kind::Cgroup2)
            && self.dir(node).is_ok_and(|inode| inode.metadata.nlink != 0)
    }

    pub fn cgroup_parent(&self, group: Node) -> Option<Node> {
        let mount = self.tmpfs_for(group)?;
        let inode = self.dir(group).ok()?;
        (mount.kind == tmpfs::Kind::Cgroup2 && mount.root != group && inode.metadata.nlink != 0)
            .then_some(inode.parent)
    }

    /// An open control file retains its identity after its group is removed.
    /// Check cgroup_group on the owner before operating on a live group.
    pub fn cgroup_file(&self, node: Node) -> Option<(Node, Field)> {
        let inode = self.inode(node).ok()?;
        Some((inode.parent, inode.cgroup_field?))
    }

    /// Publish a populated-state change made by the task dispatcher.
    pub fn notify_cgroup_events(&mut self, group: Node) {
        if self.cgroup_group(group)
            && let Some(events) = self.child(group, Field::Events.name())
        {
            self.notify_file(events, inotify::MODIFY, None);
        }
    }

    pub fn mount_cgroup2(&mut self, covered: Node, flags: usize) -> Result<()> {
        if self.cgroup_root().is_some() {
            return Err(EBUSY);
        }
        let serial = self.last_entry;
        self.mount_tmpfs(
            covered,
            b"cgroup2",
            flags,
            tmpfs::Options::parse(b"mode=0755")?,
        )?;
        let root = self.tmpfs_covering(covered).expect("just mounted").root;
        let result = self
            .set_tmpfs_kind(root, tmpfs::Kind::Cgroup2)
            .and_then(|()| self.populate_cgroup(root, false));
        if let Err(error) = result {
            self.umount_tmpfs(root)?;
            self.last_entry = serial;
            return Err(error);
        }
        Ok(())
    }

    pub(super) fn add_cgroup(&mut self, parent: Node, name: Name, metadata: Stat) -> Result<Node> {
        if name.bytes().contains(&b'\n') {
            return Err(EINVAL);
        }
        let before = *self.dir(parent)?;
        let serial = self.last_entry;
        let group = self.add_entry(parent, name, metadata, &[])?;
        if let Err(error) = self.populate_cgroup(group, true) {
            let slot = self
                .entry_index(parent, name.bytes())
                .expect("created group");
            let entry = self.entry(slot).copied().expect("created group entry");
            self.remove_entry(slot, entry, true);
            self.inodes[usize::from(parent.index)] = before;
            self.last_entry = serial;
            return Err(error);
        }
        Ok(group)
    }

    fn populate_cgroup(&mut self, group: Node, nonroot: bool) -> Result<()> {
        let metadata = self.dir(group)?.metadata;
        for field in FIELDS {
            if !nonroot && matches!(field, Field::Events | Field::Type | Field::Kill) {
                continue;
            }
            let node = self.add_entry(
                group,
                Name::new(field.name())?,
                Stat {
                    mode: S_IFREG | field.mode(),
                    uid: metadata.uid,
                    gid: metadata.gid,
                    ..Stat::default()
                },
                &[],
            )?;
            self.inodes[usize::from(node.index)].cgroup_field = Some(field);
        }
        Ok(())
    }

    pub(super) fn group_has_children(&self, group: Node) -> bool {
        self.regular_entry_slots_from(group, 0).any(|slot| {
            self.entry(slot)
                .copied()
                .is_some_and(|entry| self.cgroup_file(entry.node).is_none())
        })
    }

    pub(super) fn remove_cgroup_files(&mut self, group: Node) {
        for field in FIELDS {
            if let Some(slot) = self.entry_index(group, field.name())
                && let Some(entry) = self.entry(slot).copied()
                && self.cgroup_file(entry.node) == Some((group, field))
            {
                self.remove_entry(slot, entry, false);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mount(fs: &mut Vfs<'_>) -> Node {
        let covered = fs.mkdir(ROOT, b"cgroup", 0o755, 0).unwrap();
        fs.mount_cgroup2(covered, MS_NOSUID | MS_NODEV | MS_NOEXEC)
            .unwrap();
        fs.cgroup_root().unwrap()
    }

    #[test]
    fn groups_publish_managed_files_with_the_expected_permissions() {
        let mut fs = Vfs::new(&mut []);
        let root = mount(&mut fs);
        assert_eq!(fs.lookup(ROOT, b"/cgroup", true), Ok(root));
        assert_eq!(fs.statfs(root).unwrap().magic, 0x63677270);
        assert_eq!(fs.mkdir(root, b"broken\nline", 0o755, 0), Err(EINVAL));
        let group = fs.mkdir(root, b"system.slice", 0o755, 0).unwrap();

        for field in FIELDS {
            let child = fs.lookup(group, field.name(), true).unwrap();
            assert_eq!(fs.cgroup_file(child), Some((group, field)));
            assert_eq!(fs.stat(child).unwrap().mode, S_IFREG | field.mode());
            assert_eq!(fs.stat(child).unwrap().size, 0);
            assert!(!fs.cgroup_group(child));
            let root_control = fs.lookup(root, field.name(), true);
            match field {
                Field::Events | Field::Type | Field::Kill => {
                    assert_eq!(root_control, Err(ENOENT));
                }
                _ => assert_eq!(fs.cgroup_file(root_control.unwrap()), Some((root, field))),
            }
        }

        let proc = fs
            .open(
                group,
                b"cgroup.procs",
                OpenOptions {
                    write: true,
                    truncate: true,
                    ..OpenOptions::default()
                },
            )
            .unwrap();
        assert_eq!(fs.write(proc, 0, b"1", false), Err(ENXIO));
        assert_eq!(fs.truncate(proc, 1), Err(ENXIO));
        fs.release(proc).unwrap();
        for (field, options) in [
            (
                Field::Controllers,
                OpenOptions {
                    write: true,
                    ..OpenOptions::default()
                },
            ),
            (
                Field::Kill,
                OpenOptions {
                    read: true,
                    ..OpenOptions::default()
                },
            ),
        ] {
            assert_eq!(fs.open(group, field.name(), options), Err(EACCES));
        }
        assert_eq!(fs.unlink(group, b"cgroup.procs", false), Err(EPERM));
        assert_eq!(fs.link(proc, group, b"alias"), Err(EPERM));
        assert_eq!(fs.symlink(b"cgroup.procs", group, b"alias"), Err(EPERM));
        let other = fs.mkdir(ROOT, b"other", 0o755, 0).unwrap();
        assert_eq!(fs.mount_cgroup2(other, 0), Err(EBUSY));
    }

    #[test]
    fn removal_detaches_only_empty_groups_and_never_retargets_an_open_control() {
        let mut fs = Vfs::new(&mut []);
        let root = mount(&mut fs);
        let parent = fs.mkdir(root, b"parent", 0o755, 0).unwrap();
        let child = fs.mkdir(parent, b"child", 0o755, 0).unwrap();
        let sibling = fs.mkdir(parent, b"sibling", 0o755, 0).unwrap();
        assert_eq!(fs.unlink(root, b"parent", true), Err(EBUSY));
        assert_eq!(fs.rename(parent, b"child", parent, b"renamed"), Err(EPERM));
        assert_eq!(
            fs.exchange(parent, b"child", parent, b"sibling"),
            Err(EINVAL)
        );
        assert!(fs.cgroup_group(sibling));
        let events = fs
            .open(
                child,
                b"cgroup.events",
                OpenOptions {
                    read: true,
                    ..OpenOptions::default()
                },
            )
            .unwrap();
        fs.unlink(parent, b"child", true).unwrap();
        assert_eq!(fs.cgroup_file(events), Some((child, Field::Events)));
        assert!(!fs.cgroup_group(child));
        let next = fs.mkdir(parent, b"child", 0o755, 0).unwrap();
        assert_ne!(child, next);
        assert_eq!(fs.cgroup_file(events), Some((child, Field::Events)));
        assert_eq!(fs.umount_tmpfs(root), Err(EBUSY));
        fs.release(events).unwrap();
        fs.unlink(parent, b"child", true).unwrap();
        fs.unlink(parent, b"sibling", true).unwrap();
        fs.unlink(root, b"parent", true).unwrap();
        fs.umount_tmpfs(root).unwrap();
        assert_eq!(fs.cgroup_root(), None);
    }

    #[test]
    fn quota_failure_rolls_back_the_directory_and_all_its_controls() {
        let mut fs = Vfs::new(&mut []);
        let covered = fs.mkdir(ROOT, b"cgroup", 0o755, 0).unwrap();
        fs.mount_tmpfs(
            covered,
            b"cgroup2",
            0,
            tmpfs::Options::parse(b"nr_inodes=8").unwrap(),
        )
        .unwrap();
        let root = fs.tmpfs_covering(covered).unwrap().root;
        fs.set_tmpfs_kind(root, tmpfs::Kind::Cgroup2).unwrap();
        fs.populate_cgroup(root, false).unwrap();
        let before = fs.stat(root).unwrap();
        let available = fs.statfs(root).unwrap().free_files;
        let serial = fs.last_entry;
        fs.set_now(Timespec { sec: 42, nsec: 0 });
        assert_eq!(fs.mkdir(root, b"cannot-fit", 0o755, 0), Err(ENOSPC));
        assert_eq!(fs.lookup(root, b"cannot-fit", true), Err(ENOENT));
        assert_eq!(fs.stat(root), Ok(before));
        assert_eq!(fs.statfs(root).unwrap().free_files, available);
        assert_eq!(fs.last_entry, serial);
        assert!(!fs.group_has_children(root));
        fs.umount_tmpfs(root).unwrap();
        assert_eq!(fs.lookup(ROOT, b"/cgroup", true), Ok(covered));
    }
}
