//! Narrow, RAM-backed pseudo-filesystem mounts. Each task retains its own
//! executable. Descriptor links always use the calling task's open file table.
use crate::{Kernel, State};
use keruba_linux::{
    fd::Target,
    vfs::{self, DirectoryEntry, Node, ROOT, Result, S_IFCHR, info::Info},
};

#[derive(Default)]
pub(crate) struct Mounts {
    pts: Option<Node>,
}
pub(crate) struct ProcLink {
    pub target: Target,
    pub entry: Option<DirectoryEntry>,
}

const BUSY: i32 = 16;
const UNSUPPORTED: i32 = 95;

impl Kernel<'_> {
    pub(crate) fn mount(&mut self, a: [usize; 6]) -> Result<usize> {
        let mut name = [0; 4096];
        let mut kind = [0; 32];
        let n = self.cstr(a[1], &mut name)?;
        let k = self.cstr(a[2], &mut kind)?;
        let root = self.fs.chdir(self.task().cwd, &name[..n])?;
        let flags = a[3] as u32;
        let flags = if flags & 0xffff0000 == 0xc0ed0000 {
            flags & 0xffff
        } else {
            flags
        };
        if flags & !0x8000 != 0 {
            return Err(UNSUPPORTED);
        }
        let mut data = [0; 256];
        let len = if a[4] != 0 {
            self.cstr(a[4], &mut data)?
        } else {
            0
        };
        let options = &data[..len];
        if self.fs.next_dirent(root, 2)?.is_some() {
            return Err(BUSY);
        }
        match &kind[..k] {
            b"proc" => {
                if !options.is_empty() {
                    return Err(UNSUPPORTED);
                }
                self.fs.mount_proc(root)?;
                for (slot, task) in self.tasks.iter().enumerate() {
                    if task.state != State::Free {
                        self.fs.publish_task(slot, task.pid);
                    }
                }
                self.fs.set_caller(self.current);
            }
            b"devpts" => {
                if self.mounts.pts.is_some() {
                    return Err(BUSY);
                }
                if root != self.fs.chdir(ROOT, b"/dev/pts")? {
                    return Err(UNSUPPORTED);
                }
                if !options.split(|b| *b == b',').all(|s| {
                    matches!(
                        s,
                        b"" | b"mode=0620" | b"mode=620" | b"ptmxmode=0666" | b"ptmxmode=666"
                    )
                }) {
                    return Err(UNSUPPORTED);
                }
                let public = options
                    .split(|b| *b == b',')
                    .any(|o| o.starts_with(b"ptmxmode="));
                self.fs.insert_newc(vfs::NewcEntry {
                    path: b"dev/pts/ptmx",
                    data: &[],
                    mode: S_IFCHR | if public { 0o666 } else { 0 },
                    uid: 0,
                    gid: 0,
                    major: 5,
                    minor: 2,
                })?;
                self.mounts.pts = Some(root);
            }
            _ => return Err(19),
        }
        Ok(0)
    }
    pub(crate) fn mount_root(&self, node: Node) -> bool {
        self.mounts.pts == Some(node) || self.fs.proc_root() == Some(node)
    }
    /// Only the final path component can be a magic link in this subset.
    pub(crate) fn proc_link(&self, base: Node, path: &[u8]) -> Result<Option<ProcLink>> {
        if self.fs.proc_root().is_none() {
            return Ok(None);
        }
        let (parent, name) = match path.iter().rposition(|b| *b == b'/') {
            Some(k) => {
                let Ok(dir) = self.fs.chdir(base, &path[..=k]) else {
                    return Ok(None);
                };
                (dir, &path[k + 1..])
            }
            None => (base, path),
        };
        let info = self.fs.info(parent)?;
        if let Some(Info::Process(slot)) = info {
            let (node, entry) = match name {
                b"exe" => {
                    // info() checked the directory's generation. All tasks in
                    // this profile share the trusted root identity. Exit drops
                    // the entry even while the zombie still has a directory.
                    let entry = self.tasks[slot].exe.ok_or(2)?;
                    (entry.node(), Some(entry))
                }
                b"cwd" if slot == self.current => (self.task().cwd, None),
                b"root" if slot == self.current => (ROOT, None),
                _ => return Ok(None),
            };
            return Ok(Some(ProcLink {
                target: Target::File(node),
                entry,
            }));
        }
        if info != Some(Info::Descriptors(self.current)) {
            return Ok(None);
        }
        if name.is_empty()
            || (name.len() > 1 && name[0] == b'0')
            || !name.iter().all(u8::is_ascii_digit)
        {
            return Ok(None);
        }
        let fd = name
            .iter()
            .try_fold(0i32, |num, b| {
                num.checked_mul(10)?.checked_add(i32::from(b - b'0'))
            })
            .ok_or(2)?;
        let target = self.fd_target(fd).map_err(|_| 2)?;
        let entry = self
            .files
            .opened_link(&self.task().fds, fd)
            .map_err(|_| 2)?;
        Ok(Some(ProcLink { target, entry }))
    }
    pub(crate) fn proc_name(&self, link: &ProcLink, out: &mut [u8]) -> Result<usize> {
        if let Some(entry) = &link.entry {
            return self.fs.path_of_entry(entry, out);
        }
        let (label, number) = match link.target {
            Target::File(n) | Target::Pty { node: n, .. } => return self.fs.path_of(n, out),
            Target::Console => {
                let path = b"/dev/console";
                out.get_mut(..path.len()).ok_or(36)?.copy_from_slice(path);
                return Ok(path.len());
            }
            Target::PipeRead(id) | Target::PipeWrite(id) => (b"pipe:[".as_slice(), id + 1),
            Target::Socket(id) => (b"socket:[".as_slice(), id + 1),
        };
        let mut digits = [0; 20];
        let mut at = digits.len();
        let mut value = number;
        loop {
            at -= 1;
            digits[at] = b'0' + (value % 10) as u8;
            value /= 10;
            if value == 0 {
                break;
            }
        }
        let end = label.len() + digits.len() - at;
        if end >= out.len() {
            return Err(36);
        }
        out[..label.len()].copy_from_slice(label);
        out[label.len()..end].copy_from_slice(&digits[at..]);
        out[end] = b']';
        Ok(end + 1)
    }
}
