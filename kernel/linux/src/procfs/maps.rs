//! Render CPU mapping runs directly into the requested procfs read window.
use crate::{
    Kernel,
    memory::{MapAttrs, Perm},
};
use core::{fmt, fmt::Write, ops::Range};
use keruba_linux::vfs::{Node, Result, Vfs};

struct Window<'a> {
    skip: u64,
    out: &'a mut [u8],
    used: usize,
}

impl Window<'_> {
    fn put(&mut self, bytes: &[u8]) {
        let skip = self.skip.min(bytes.len() as u64) as usize;
        self.skip -= skip as u64;
        let n = (self.out.len() - self.used).min(bytes.len() - skip);
        self.out[self.used..self.used + n].copy_from_slice(&bytes[skip..skip + n]);
        self.used += n;
    }

    fn path(&mut self, path: &[u8]) {
        self.put(b" ");
        // proc_pid_maps escapes embedded newlines and preserves other filename bytes.
        for (i, part) in path.split(|&b| b == b'\n').enumerate() {
            if i != 0 {
                self.put(b"\\012");
            }
            self.put(part);
        }
    }
}

impl Write for Window<'_> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        self.put(s.as_bytes());
        Ok(())
    }
}

fn follows(range: &Range<usize>, attrs: MapAttrs, start: usize, next: MapAttrs) -> bool {
    if range.end != start || attrs.perm != next.perm || attrs.shared != next.shared {
        return false;
    }
    match (attrs.file, next.file) {
        (None, None) => true,
        (Some((node, offset)), Some((next_node, next_offset))) => {
            node == next_node && offset.checked_add(range.len()) == Some(next_offset)
        }
        _ => false,
    }
}

pub(super) fn read(k: &Kernel<'_>, task: usize, offset: u64, out: &mut [u8]) -> Result<usize> {
    let target = &k.tasks[task];
    if target.group != k.task().group {
        return Err(13);
    }
    if matches!(
        target.state,
        crate::State::Zombie(_) | crate::State::LeaderExited(_)
    ) {
        return Ok(0);
    }
    if target.mm != k.task().mm {
        return Err(13);
    }
    render(
        k.memory.map_pieces(k.space()),
        &k.fs,
        k.mounts.pts(),
        offset,
        out,
    )
}

fn render(
    pieces: impl Iterator<Item = (Range<usize>, MapAttrs)>,
    fs: &Vfs<'_>,
    pts: Option<Node>,
    offset: u64,
    out: &mut [u8],
) -> Result<usize> {
    let mut window = Window {
        skip: offset,
        out,
        used: 0,
    };
    let mut pieces = pieces.peekable();
    while window.used < window.out.len() {
        let Some((mut range, attrs)) = pieces.next() else {
            break;
        };
        while let Some((next, _)) =
            pieces.next_if(|(next, a)| follows(&range, attrs, next.start, *a))
        {
            range.end = next.end;
        }
        let perms = match attrs.perm {
            Perm::None => "---",
            Perm::Read => "r--",
            Perm::Write => "rw-",
            Perm::Execute => "r-x",
        };
        let share = if attrs.shared { 's' } else { 'p' };
        let (offset, major, minor, inode) = if let Some((node, offset)) = attrs.file {
            let mount = fs.mount_identity(node, pts);
            (offset, mount.major, mount.minor, fs.stat(node)?.ino)
        } else {
            (0, 0, 0, 0)
        };
        write!(
            window,
            "{:08x}-{:08x} {perms}{share} {offset:08x} {major:02x}:{minor:02x} {inode}",
            range.start, range.end
        )
        .expect("infallible maps window");
        if let Some((node, _)) = attrs.file {
            let mut path = [0; 4096];
            if let Ok(n) = fs.path_of(node, &mut path) {
                window.path(&path[..n]);
            }
        }
        window.put(b"\n");
    }
    Ok(window.used)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::test_bank;
    use keruba_linux::{
        layout::PAGE,
        vfs::{ROOT, info::Info},
    };

    #[test]
    fn proc_maps_tracks_self_and_partial_unmap_across_short_reads() {
        let mut arena = [0; PAGE];
        let mut fs = Vfs::new(&mut arena);
        let proc_dir = fs.mkdir(ROOT, b"proc", 0o555, 0).unwrap();
        fs.mount_proc(proc_dir).unwrap();
        fs.publish_task(0, 1);
        fs.set_caller(0);
        let node = fs.lookup(ROOT, b"/proc/self/maps", true).unwrap();
        assert_eq!(fs.info(node), Ok(Some(Info::Maps(0))));
        let mut memory = test_bank();
        let mut space = memory.space().unwrap();
        memory.activate(&space);
        let base = crate::vm::START + 8 * PAGE;
        memory
            .map_anonymous(&mut space, base..base + 4 * PAGE, Perm::None, false)
            .unwrap();
        memory
            .protect(&mut space, base + PAGE, base + 2 * PAGE, Perm::Write)
            .unwrap();
        memory
            .unmap(&mut space, base + 2 * PAGE, base + 3 * PAGE)
            .unwrap();
        memory
            .map_shared_anonymous(
                &mut space,
                base + 4 * PAGE..base + 5 * PAGE,
                Perm::Read,
                false,
            )
            .unwrap();
        for i in 0..56 {
            let at = base + (6 + i * 2) * PAGE;
            memory
                .map_anonymous(&mut space, at..at + PAGE, Perm::None, false)
                .unwrap();
        }
        let mut full = [0; 8192];
        let read =
            |offset, out: &mut [u8]| render(memory.map_pieces(&space), &fs, None, offset, out);
        let count = read(0, &mut full).unwrap();
        assert!(count > 2048);
        let lines = std::str::from_utf8(&full[..count]).unwrap();
        let expected = |at, pages, perm| {
            let start = base + at * PAGE;
            std::format!(
                "{start:08x}-{:08x} {perm} 00000000 00:00 0",
                start + pages * PAGE
            )
        };
        for (page, perm) in [(0, "---p"), (1, "rw-p"), (3, "---p"), (4, "r--s")] {
            assert!(
                lines.lines().any(|line| line == expected(page, 1, perm)),
                "{lines}"
            );
        }
        let mut prior_end = 0;
        for line in lines.lines() {
            let (start, end) = line
                .split_whitespace()
                .next()
                .unwrap()
                .split_once('-')
                .unwrap();
            let start = usize::from_str_radix(start, 16).unwrap();
            let end = usize::from_str_radix(end, 16).unwrap();
            assert!(prior_end <= start && start < end);
            assert!(!(start <= base + 2 * PAGE && base + 2 * PAGE < end));
            prior_end = end;
        }
        for offset in [1, 31, 2047, count - 1, count, count + 10] {
            let mut chunk = [0; 23];
            let n = read(offset as u64, &mut chunk).unwrap();
            let off = offset.min(count);
            assert_eq!(&chunk[..n], &full[off..(off + 23).min(count)]);
        }

        memory.destroy(space);
        memory.assert_drained();
    }

    #[test]
    fn proc_maps_retains_file_offset_and_escapes_newlines_in_paths() {
        let mut ram = [0; PAGE];
        let mut fs = Vfs::new(&mut ram);
        let node = fs.mkdir(ROOT, b"a\nb", 0o700, 0).unwrap();
        let attrs = |offset| MapAttrs {
            perm: Perm::Read,
            shared: true,
            file: Some((node, offset)),
        };
        let pieces = [
            (PAGE..2 * PAGE, attrs(PAGE)),
            (2 * PAGE..3 * PAGE, attrs(2 * PAGE)),
            (3 * PAGE..4 * PAGE, attrs(0)),
        ];
        let mut out = [0; 512];
        let n = render(pieces.into_iter(), &fs, None, 0, &mut out).unwrap();
        let mut lines = std::str::from_utf8(&out[..n]).unwrap().lines();
        let first = lines.next().unwrap();
        let second = lines.next().unwrap();
        assert!(first.starts_with("00001000-00003000 r--s 00001000 "));
        assert!(second.starts_with("00003000-00004000 r--s 00000000 "));
        assert!(first.ends_with(r" /a\012b") && second.ends_with(r" /a\012b"));
        assert!(lines.next().is_none());
    }
}
