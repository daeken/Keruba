//! Render the current mount table directly into the requested read window.
//! Byte names need not be UTF-8 and escapes can straddle reads.
use keruba_linux::{
    layout::PAGE,
    vfs::{MS_NODEV, MS_NOEXEC, MS_NOSUID, Node, ROOT, Result, Vfs, tmpfs},
};

struct Window<'a> {
    skip: u64,
    out: &'a mut [u8],
    written: usize,
}
impl Window<'_> {
    fn put(&mut self, bytes: &[u8]) {
        let skip = self.skip.min(bytes.len() as u64) as usize;
        self.skip -= skip as u64;
        let n = (bytes.len() - skip).min(self.out.len() - self.written);
        self.out[self.written..self.written + n].copy_from_slice(&bytes[skip..skip + n]);
        self.written += n;
    }
    fn escaped(&mut self, path: &[u8]) {
        for &b in path {
            match b {
                b' ' | b'\t' | b'\n' | b'\\' | b'#' => self.put(&[
                    b'\\',
                    b'0' + (b >> 6),
                    b'0' + ((b >> 3) & 7),
                    b'0' + (b & 7),
                ]),
                _ => self.put(&[b]),
            }
        }
    }
    fn path(&mut self, fs: &Vfs<'_>, node: Node) -> Result<()> {
        let mut buf = [0; 4096];
        let len = fs.getcwd(node, &mut buf)?;
        self.escaped(&buf[..len - 1]);
        Ok(())
    }

    fn flags(&mut self, flags: usize) {
        for (flag, option) in [
            (MS_NOSUID, b",nosuid".as_slice()),
            (MS_NODEV, b",nodev"),
            (MS_NOEXEC, b",noexec"),
        ] {
            if flags & flag != 0 {
                self.put(option);
            }
        }
    }

    fn number(&mut self, mut value: usize, radix: usize) {
        let mut digits = [0; 24];
        let mut index = digits.len();
        loop {
            index -= 1;
            digits[index] = b'0' + (value % radix) as u8;
            value /= radix;
            if value == 0 {
                break;
            }
        }
        self.put(&digits[index..]);
    }
}

pub(super) fn read(
    fs: &Vfs<'_>,
    pts: Option<Node>,
    offset: u64,
    bytes: &mut [u8],
) -> Result<usize> {
    let mut w = Window {
        skip: offset,
        out: bytes,
        written: 0,
    };
    if fs.ext4_root() != Some(ROOT) {
        w.put(b"rootfs / tmpfs rw 0 0\n");
    }
    if let Some(root) = fs.ext4_root() {
        w.put(if root == ROOT {
            b"/dev/root "
        } else {
            b"/dev/vda "
        });
        w.path(fs, root)?;
        w.put(if fs.readonly_ext4(root) {
            b" ext4 ro,relatime 0 0\n"
        } else {
            b" ext4 rw,relatime 0 0\n"
        });
    }
    if let Some(proc) = fs.proc_root() {
        w.put(b"proc ");
        w.path(fs, proc)?;
        w.put(b" proc ro");
        w.flags(fs.proc_flags());
        w.put(b" 0 0\n");
    }
    if let Some(root) = pts {
        w.put(b"devpts ");
        w.path(fs, root)?;
        w.put(b" devpts rw 0 0\n");
    }
    for mount in fs.tmpfs_mounts() {
        w.escaped(mount.source());
        w.put(b" ");
        w.path(fs, mount.root)?;
        w.put(match mount.kind {
            tmpfs::Kind::Tmpfs => b" tmpfs",
            tmpfs::Kind::Devtmpfs => b" devtmpfs",
            tmpfs::Kind::Sysfs => b" sysfs",
            tmpfs::Kind::Cgroup2 => b" cgroup2",
        });
        w.put(if mount.readonly() { b" ro" } else { b" rw" });
        w.flags(mount.flags);
        w.put(if mount.flags & tmpfs::MS_NOATIME != 0 {
            b",noatime"
        } else if mount.flags & tmpfs::MS_STRICTATIME != 0 {
            b",strictatime"
        } else {
            b",relatime"
        });
        if matches!(mount.kind, tmpfs::Kind::Sysfs | tmpfs::Kind::Cgroup2) {
            w.put(b" 0 0\n");
            continue;
        }
        w.put(b",size=");
        w.number(mount.pages * (PAGE / 1024), 10);
        w.put(b"k,nr_inodes=");
        w.number(mount.inodes, 10);
        w.put(b",mode=");
        w.number(mount.mode as usize, 8);
        w.put(b" 0 0\n");
    }
    Ok(w.written)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn short_reads_can_split_octal_escapes() {
        let mut fs = Vfs::new(&mut []);
        let node = fs.mkdir(ROOT, b"p \t#\\\n\xff", 0o755, 0).unwrap();
        fs.mount_proc(node).unwrap();
        let expected = b"rootfs / tmpfs rw 0 0\nproc /p\\040\\011\\043\\134\\012\xff proc ro 0 0\n";
        let mut bytes = [0; 7];
        for i in 0..=expected.len() {
            let n = read(&fs, None, i as u64, &mut bytes).unwrap();
            assert_eq!(&bytes[..n], &expected[i..(i + 7).min(expected.len())]);
        }
        assert_eq!(read(&fs, None, u64::MAX, &mut bytes), Ok(0));
    }

    #[test]
    fn proc_mount_reports_selected_flags() {
        let mut fs = Vfs::new(&mut []);
        let root = fs.mkdir(ROOT, b"proc", 0o755, 0).unwrap();
        fs.mount_proc_flags(root, MS_NOSUID | MS_NODEV | MS_NOEXEC)
            .unwrap();
        let mut bytes = [0; 128];
        let n = read(&fs, None, 0, &mut bytes).unwrap();
        assert_eq!(
            &bytes[..n],
            b"rootfs / tmpfs rw 0 0\nproc /proc proc ro,nosuid,nodev,noexec 0 0\n"
        );
    }
}
