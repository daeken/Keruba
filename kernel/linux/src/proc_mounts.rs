//! Render the current mount table directly into the requested read window.
//! Byte names need not be UTF-8 and escapes can straddle reads.
use keruba_linux::vfs::{Node, ROOT, Result, Vfs};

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
        w.put(b" proc ro 0 0\n");
    }
    if let Some(root) = pts {
        w.put(b"devpts ");
        w.path(fs, root)?;
        w.put(b" devpts rw 0 0\n");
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
}
