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

/// The two proc files enumerate the same mounts. mountinfo splits options
/// for the mount point from options for the underlying filesystem.
struct Row<'a> {
    root: Node,
    source: &'a [u8],
    kind: &'static [u8],
    readonly: bool,
    flags: usize,
    atime: &'static [u8],
    quota: Option<&'a tmpfs::Mount>,
}

impl Window<'_> {
    fn row(
        &mut self,
        fs: &Vfs<'_>,
        mounts: &crate::mount::Mounts,
        info: bool,
        row: Row<'_>,
    ) -> Result<()> {
        let pts = mounts.pts();
        let access: &[u8] = if row.readonly { b"ro" } else { b"rw" };
        if info {
            let m = fs.mount_identity(row.root, pts);
            // The parent of the namespace root is outside this view.
            let parent = if row.root == ROOT {
                0
            } else {
                fs.mount_identity(fs.chdir(row.root, b"..")?, pts).id
            };
            self.number(m.id as usize, 10);
            self.put(b" ");
            self.number(parent as usize, 10);
            self.put(b" ");
            self.number(m.major as usize, 10);
            self.put(b":");
            self.number(m.minor as usize, 10);
            self.put(b" / ");
            self.path(fs, row.root)?;
        } else {
            self.escaped(row.source);
            self.put(b" ");
            self.path(fs, row.root)?;
            self.put(b" ");
            self.put(row.kind);
        }
        self.put(b" ");
        self.put(access);
        self.flags(row.flags);
        self.put(row.atime);
        if info {
            #[cfg(feature = "large-root")]
            {
                let id = fs.mount_identity(row.root, pts).id;
                if mounts.is_shared(id) {
                    self.put(b" shared:");
                    self.number(id as usize, 10);
                }
            }
            self.put(b" - ");
            self.put(row.kind);
            self.put(b" ");
            self.escaped(row.source);
            self.put(b" ");
            self.put(access);
        }
        if let Some(m) = row.quota {
            if let Some(kib) = m.pages.checked_mul(PAGE / 1024) {
                self.put(b",size=");
                self.number(kib, 10);
                self.put(b"k");
            } else {
                self.put(b",nr_blocks=");
                self.number(m.pages, 10);
            }
            self.put(b",nr_inodes=");
            self.number(m.inodes, 10);
            self.put(b",mode=");
            self.number(m.mode as usize, 8);
        }
        self.put(if info { b"\n" } else { b" 0 0\n" });
        Ok(())
    }
}

pub(super) fn read(
    fs: &Vfs<'_>,
    mounts: &crate::mount::Mounts,
    offset: u64,
    bytes: &mut [u8],
    info: bool,
) -> Result<usize> {
    let mut w = Window {
        skip: offset,
        out: bytes,
        written: 0,
    };
    let pts = mounts.pts();
    let mut emit = |row| w.row(fs, mounts, info, row);
    if fs.ext4_root() != Some(ROOT) {
        emit(Row {
            root: ROOT,
            source: b"rootfs",
            kind: b"tmpfs",
            readonly: false,
            flags: 0,
            atime: b"",
            quota: None,
        })?;
    }
    if let Some(root) = fs.ext4_root() {
        emit(Row {
            root,
            source: if root == ROOT {
                b"/dev/root"
            } else {
                b"/dev/vda"
            },
            kind: b"ext4",
            readonly: fs.readonly_ext4(root),
            flags: 0,
            atime: b",relatime",
            quota: None,
        })?;
    }
    if let Some(root) = fs.proc_root() {
        emit(Row {
            root,
            source: b"proc",
            kind: b"proc",
            readonly: fs.proc_readonly(),
            flags: fs.proc_flags(),
            atime: b"",
            quota: None,
        })?;
    }
    if let Some(root) = pts {
        emit(Row {
            root,
            source: b"devpts",
            kind: b"devpts",
            readonly: false,
            flags: mounts.pts_flags,
            atime: b"",
            quota: None,
        })?;
    }
    for m in fs.tmpfs_mounts() {
        emit(Row {
            root: m.root,
            source: m.source(),
            kind: match m.kind {
                tmpfs::Kind::Tmpfs => b"tmpfs",
                tmpfs::Kind::Devtmpfs => b"devtmpfs",
                tmpfs::Kind::Sysfs => b"sysfs",
                tmpfs::Kind::Cgroup2 => b"cgroup2",
            },
            readonly: m.readonly(),
            flags: m.flags,
            atime: if m.flags & tmpfs::MS_NOATIME != 0 {
                b",noatime"
            } else if m.flags & tmpfs::MS_STRICTATIME != 0 {
                b",strictatime"
            } else {
                b",relatime"
            },
            quota: matches!(m.kind, tmpfs::Kind::Tmpfs | tmpfs::Kind::Devtmpfs).then_some(m),
        })?;
    }
    Ok(w.written)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mount::Mounts;

    #[cfg(feature = "large-root")]
    #[test]
    fn nested_mountinfo_matches_statx_and_supports_short_reads() {
        let mut ram = [0; 8 * PAGE];
        let mut fs = Vfs::new(&mut ram);
        let proc = fs.mkdir(ROOT, b"p q", 0o755, 0).unwrap();
        fs.mount_proc_flags(proc, MS_NOEXEC).unwrap();
        fs.publish_task(0, 1);
        let entry = fs.lookup(proc, b"1/mountinfo", true).unwrap();
        assert_eq!(
            fs.info(entry),
            Ok(Some(keruba_linux::vfs::info::Info::MountInfo))
        );
        let sys = fs.mkdir(ROOT, b"sys", 0o755, 0).unwrap();
        fs.mount_sysfs(sys, MS_NODEV, 1).unwrap();
        let covered = fs.chdir(ROOT, b"/sys/fs/cgroup").unwrap();
        fs.mount_cgroup2(covered, MS_NOSUID).unwrap();
        let group = fs.chdir(ROOT, b"/sys/fs/cgroup").unwrap();
        let file = fs.lookup(group, b"cgroup.procs", true).unwrap();
        let m = fs.mount_identity(group, None);
        assert!(m.root);
        assert_eq!(m.id, 21);
        assert_eq!(m.minor, 5);
        assert_eq!(fs.mount_identity(file, None).id, m.id);
        assert!(!fs.mount_identity(file, None).root);
        let expected = b"1 0 0:1 / / rw - tmpfs rootfs rw\n\
3 1 0:2 / /p\\040q rw,noexec - proc proc rw\n\
20 1 0:4 / /sys ro,nodev,relatime - sysfs sysfs ro\n\
21 20 0:5 / /sys/fs/cgroup rw,nosuid,relatime - cgroup2 cgroup2 rw\n";
        let mut bytes = [0; 11];
        let mounts = Mounts::default();
        for i in 0..=expected.len() {
            let n = read(&fs, &mounts, i as u64, &mut bytes, true).unwrap();
            assert_eq!(
                &bytes[..n],
                &expected[i..(i + bytes.len()).min(expected.len())]
            );
        }
    }

    #[cfg(feature = "large-root")]
    #[test]
    fn singleton_peer_groups_only_appear_in_mountinfo() {
        let fs = Vfs::new(&mut []);
        let mut mounts = Mounts::default();
        #[cfg(keruba_dynamic_disk)]
        mounts.reserve_shared(1).unwrap();
        mounts.set_shared(1, true);
        let mut buf = [0; 256];
        let n = read(&fs, &mounts, 0, &mut buf, true).unwrap();
        assert_eq!(&buf[..n], b"1 0 0:1 / / rw shared:1 - tmpfs rootfs rw\n");
        let n = read(&fs, &mounts, 0, &mut buf, false).unwrap();
        assert_eq!(&buf[..n], b"rootfs / tmpfs rw 0 0\n");
        mounts.set_shared(1, false);
        let n = read(&fs, &mounts, 0, &mut buf, true).unwrap();
        assert_eq!(&buf[..n], b"1 0 0:1 / / rw - tmpfs rootfs rw\n");
    }

    #[cfg(all(feature = "large-root", keruba_dynamic_disk))]
    #[test]
    fn proc_on_tmpfs_reports_its_parent_and_escaped_path() {
        let mut fs = Vfs::new_disk_heap(|| (64 << 20, 64 << 20));
        let cover = fs.mkdir(ROOT, b"run", 0o755, 0).unwrap();
        fs.mount_tmpfs(cover, b"tmpfs", 0, tmpfs::Options::default())
            .unwrap();
        let run = fs.chdir(ROOT, b"run").unwrap();
        let proc = fs.mkdir(run, b"inner proc", 0o755, 0).unwrap();
        fs.mount_proc_flags(proc, MS_NOEXEC).unwrap();

        let mut bytes = [0; 1024];
        let mounts = Mounts::default();
        let n = read(&fs, &mounts, 0, &mut bytes, true).unwrap();
        assert!(
            bytes[..n]
                .split(|&byte| byte == b'\n')
                .any(|line| line == b"3 20 0:2 / /run/inner\\040proc rw,noexec - proc proc rw")
        );
        let n = read(&fs, &mounts, 0, &mut bytes, false).unwrap();
        assert!(
            bytes[..n]
                .split(|&byte| byte == b'\n')
                .any(|line| line == b"proc /run/inner\\040proc proc rw,noexec 0 0")
        );
    }

    #[cfg(all(feature = "large-root", keruba_dynamic_disk))]
    #[test]
    fn mount_options_report_resolved_percentages_and_wide_block_limits() {
        let mut fs = Vfs::new_disk_heap(|| ((33 * PAGE) as u64, (7 * PAGE) as u64));
        let percent = fs.mkdir(ROOT, b"percent", 0o755, 0).unwrap();
        let wide = fs.mkdir(ROOT, b"wide", 0o755, 0).unwrap();
        fs.mount_tmpfs(
            percent,
            b"tmpfs",
            0,
            tmpfs::Options::parse(b"size=25%").unwrap(),
        )
        .unwrap();
        let option = format!("nr_blocks={}", usize::MAX);
        fs.mount_tmpfs(
            wide,
            b"tmpfs",
            0,
            tmpfs::Options::parse(option.as_bytes()).unwrap(),
        )
        .unwrap();
        let mut bytes = [0; 1024];
        for info in [false, true] {
            let n = read(&fs, &Mounts::default(), 0, &mut bytes, info).unwrap();
            let contents = core::str::from_utf8(&bytes[..n]).unwrap();
            assert!(contents.lines().any(|line| line.contains("/percent ")
                && line.contains("size=36k,nr_inodes=0")));
            let blocks = format!("{option},nr_inodes=0");
            assert!(
                contents
                    .lines()
                    .any(|line| line.contains("/wide ") && line.contains(&blocks))
            );
        }
    }

    #[test]
    fn short_reads_can_split_octal_escapes() {
        let mut fs = Vfs::new(&mut []);
        let node = fs.mkdir(ROOT, b"p \t#\\\n\xff", 0o755, 0).unwrap();
        fs.mount_proc(node).unwrap();
        let expected = b"rootfs / tmpfs rw 0 0\nproc /p\\040\\011\\043\\134\\012\xff proc rw 0 0\n";
        let mut bytes = [0; 7];
        for i in 0..=expected.len() {
            let n = read(&fs, &Mounts::default(), i as u64, &mut bytes, false).unwrap();
            assert_eq!(&bytes[..n], &expected[i..(i + 7).min(expected.len())]);
        }
        assert_eq!(
            read(&fs, &Mounts::default(), u64::MAX, &mut bytes, false),
            Ok(0)
        );
    }

    #[test]
    fn proc_mount_reports_selected_flags() {
        use keruba_linux::vfs::MS_RDONLY;

        let mut fs = Vfs::new(&mut []);
        let root = fs.mkdir(ROOT, b"proc", 0o755, 0).unwrap();
        let flags = MS_NOSUID | MS_NODEV | MS_NOEXEC;
        fs.mount_proc_flags(root, flags).unwrap();
        let mut bytes = [0; 128];
        let n = read(&fs, &Mounts::default(), 0, &mut bytes, false).unwrap();
        assert!(!fs.statfs(root).unwrap().readonly);
        assert_eq!(fs.statfs(root).unwrap().flags, flags as u64);
        assert_eq!(
            &bytes[..n],
            b"rootfs / tmpfs rw 0 0\nproc /proc proc rw,nosuid,nodev,noexec 0 0\n"
        );
        fs.umount_proc(root).unwrap();
        fs.mount_proc_flags(root, flags | MS_RDONLY).unwrap();
        let n = read(&fs, &Mounts::default(), 0, &mut bytes, false).unwrap();
        assert!(fs.statfs(root).unwrap().readonly);
        assert_eq!(fs.statfs(root).unwrap().flags, flags as u64);
        assert_eq!(
            &bytes[..n],
            b"rootfs / tmpfs rw 0 0\nproc /proc proc ro,nosuid,nodev,noexec 0 0\n"
        );
    }
}
