//! Per-open pathname constraints used by openat2.
use super::{EINVAL, ELOOP, Node, ROOT, Result, Vfs, info::Info};

const EAGAIN: i32 = 11;
const EXDEV: i32 = 18;
const EOPNOTSUPP: i32 = 95;

const NO_XDEV: u64 = 0x01;
const NO_MAGICLINKS: u64 = 0x02;
const NO_SYMLINKS: u64 = 0x04;
const BENEATH: u64 = 0x08;
const IN_ROOT: u64 = 0x10;
const CACHED: u64 = 0x20;
const VALID: u64 = NO_XDEV | NO_MAGICLINKS | NO_SYMLINKS | BENEATH | IN_ROOT | CACHED;

#[derive(Clone, Copy, Default)]
pub struct Resolve {
    flags: u64,
    pts: Option<Node>,
}

impl Resolve {
    pub fn new(flags: u64, pts: Option<Node>) -> Result<Self> {
        if flags & !VALID != 0 || flags & (BENEATH | IN_ROOT) == (BENEATH | IN_ROOT) {
            return Err(EINVAL);
        }
        // The namespace lookup does not provide a cache-only contract.
        if flags & CACHED != 0 {
            return Err(EAGAIN);
        }
        Ok(Self { flags, pts })
    }

    pub fn in_root(self) -> bool {
        self.flags & IN_ROOT != 0
    }

    pub fn unrestricted(self) -> bool {
        self.flags == 0
    }

    pub(super) fn absolute(self, base: Node) -> Result<Node> {
        if self.flags & BENEATH != 0 {
            return Err(EXDEV);
        }
        Ok(if self.in_root() { base } else { ROOT })
    }

    pub(super) fn parent(self, base: Node, current: Node, parent: Node) -> Result<Node> {
        if current == base {
            if self.flags & BENEATH != 0 {
                return Err(EXDEV);
            }
            if self.in_root() {
                return Ok(base);
            }
        }
        Ok(parent)
    }

    pub(super) fn check_mount(self, fs: &Vfs<'_>, current: Node, next: Node) -> Result<()> {
        if self.flags & NO_XDEV == 0 || current == next {
            return Ok(());
        }
        #[cfg(feature = "disk")]
        let crosses =
            fs.mount_identity(current, self.pts).id != fs.mount_identity(next, self.pts).id;
        #[cfg(not(feature = "disk"))]
        let crosses = {
            let proc = |node: Node| node.special() || fs.proc_root() == Some(node);
            let pts = |node| {
                self.pts
                    .is_some_and(|p| node == p || fs.inode(node).is_ok_and(|i| i.parent == p))
            };
            proc(current) != proc(next) || pts(current) != pts(next)
        };
        if crosses { Err(EXDEV) } else { Ok(()) }
    }

    pub(super) fn check_symlink(self) -> Result<()> {
        if self.flags & NO_SYMLINKS != 0 {
            Err(ELOOP)
        } else {
            Ok(())
        }
    }

    pub(super) fn check_magic(
        self,
        fs: &Vfs<'_>,
        parent: Node,
        name: &[u8],
        follow: bool,
    ) -> Result<()> {
        if self.unrestricted() || !parent.special() {
            return Ok(());
        }
        let magic = match fs.info(parent)? {
            Some(Info::Process(_)) => matches!(name, b"exe" | b"cwd" | b"root"),
            Some(Info::Descriptors(_)) => {
                (name.len() == 1 || name.first().is_some_and(|&b| b != b'0'))
                    && name.iter().all(u8::is_ascii_digit)
            }
            _ => false,
        };
        if !magic {
            return Ok(());
        }
        if follow && self.flags & (NO_MAGICLINKS | NO_SYMLINKS | BENEATH | IN_ROOT) != 0 {
            return Err(ELOOP);
        }
        // These aliases are handled as virtual descriptors rather than VFS inodes.
        Err(EOPNOTSUPP)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        layout::PAGE,
        vfs::{ENOENT, OpenOptions},
    };

    #[test]
    fn beneath_and_in_root_scope_dotdot_and_absolute_links() {
        let mut ram = [0; 2 * PAGE];
        let mut fs = Vfs::new(&mut ram);
        let boundary = fs.mkdir(ROOT, b"boundary", 0o755, 0).unwrap();
        let inside = fs.mkdir(boundary, b"inside", 0o755, 0).unwrap();
        fs.mkdir(ROOT, b"outside", 0o755, 0).unwrap();
        fs.symlink(b"/inside", boundary, b"absolute").unwrap();
        fs.symlink(b"../outside", boundary, b"escape").unwrap();
        let lookup = |path: &[u8], flags: u64| {
            let resolve = Resolve::new(flags, None).unwrap();
            fs.lookup_named_resolved(boundary, path, true, resolve)
                .map(|(node, _)| node)
        };
        assert_eq!(lookup(b"inside/../inside/", BENEATH), Ok(inside));
        for path in [
            b"../outside".as_slice(),
            b"/outside",
            b"absolute",
            b"escape",
        ] {
            assert_eq!(lookup(path, BENEATH), Err(EXDEV));
        }
        assert_eq!(lookup(b"/inside/", IN_ROOT), Ok(inside));
        assert_eq!(lookup(b"absolute/", IN_ROOT), Ok(inside));
        assert_eq!(lookup(b"/../../inside", IN_ROOT), Ok(inside));
        assert_eq!(lookup(b"escape", IN_ROOT), Err(ENOENT));

        let create = OpenOptions {
            create: true,
            ..OpenOptions::default()
        };
        let resolve = Resolve::new(BENEATH, None).unwrap();
        let outside = fs.open_named_resolved(boundary, b"../unwanted", create, resolve);
        assert!(matches!(outside, Err(EXDEV)));
        assert_eq!(fs.lookup(ROOT, b"unwanted", true), Err(ENOENT));
    }

    #[test]
    fn ordinary_and_proc_magic_links_follow_different_rules() {
        let mut ram = [0; PAGE];
        let mut fs = Vfs::new(&mut ram);
        let real = fs.mkdir(ROOT, b"real", 0o755, 0).unwrap();
        fs.symlink(b"real", ROOT, b"link").unwrap();
        let magic_only = Resolve::new(NO_MAGICLINKS, None).unwrap();
        let all_links = Resolve::new(NO_SYMLINKS, None).unwrap();
        assert_eq!(
            fs.lookup_named_resolved(ROOT, b"link/", true, magic_only)
                .unwrap()
                .0,
            real
        );
        assert!(matches!(
            fs.lookup_named_resolved(ROOT, b"link/", false, all_links),
            Err(ELOOP)
        ));

        let path_only = OpenOptions {
            path_only: true,
            nofollow: true,
            ..OpenOptions::default()
        };
        let (link, _) = fs
            .open_named_resolved(ROOT, b"link", path_only, all_links)
            .unwrap();
        assert_eq!(fs.readlink(link), Ok(b"real".as_slice()));
        fs.release(link).unwrap();

        let proc = fs.mkdir(ROOT, b"proc", 0o755, 0).unwrap();
        fs.mount_proc(proc).unwrap();
        fs.publish_task(0, 1);
        fs.set_caller(0);
        assert!(
            fs.lookup_named_resolved(ROOT, b"proc/self/status", true, magic_only)
                .is_ok()
        );
        for path in [
            b"proc/self/exe".as_slice(),
            b"proc/self/fd/0/extra",
            b"proc/1/root/real",
        ] {
            assert!(matches!(
                fs.lookup_named_resolved(ROOT, path, true, magic_only),
                Err(ELOOP)
            ));
        }
        assert!(matches!(
            fs.lookup_named_resolved(ROOT, b"proc/self/exe", false, magic_only),
            Err(EOPNOTSUPP)
        ));
    }

    #[test]
    fn mount_checks_apply_when_entering_and_leaving_a_mount() {
        let mut fs = Vfs::new(&mut []);
        let proc = fs.mkdir(ROOT, b"proc", 0o755, 0).unwrap();
        fs.mount_proc(proc).unwrap();
        let resolve = Resolve::new(NO_XDEV, None).unwrap();
        assert!(matches!(
            fs.lookup_named_resolved(ROOT, b"proc/../", true, resolve),
            Err(EXDEV)
        ));
        assert!(matches!(
            fs.lookup_named_resolved(proc, b"../", true, resolve),
            Err(EXDEV)
        ));
        assert!(
            fs.lookup_named_resolved(proc, b"uptime", true, resolve)
                .is_ok()
        );
    }
}
