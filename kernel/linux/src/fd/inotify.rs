//! An inotify instance belongs to an open description, shared by dup and fork.
use super::*;

impl Files {
    pub fn inotify_init(
        &mut self,
        fds: &mut Fds,
        limit: FileLimit,
        fs: &mut Vfs<'_>,
        flags: u32,
    ) -> Result<i32> {
        if flags & !(O_NONBLOCK | O_CLOEXEC) != 0 {
            return Err(EINVAL);
        }
        self.check_install(fds, limit)?;
        let id = fs.inotify_init()?;
        let result = self.install_named(
            fds,
            limit,
            Target::Event(EventTarget::Inotify(id)),
            flags,
            flags & O_CLOEXEC != 0,
            None,
        );
        if result.is_err() {
            fs.inotify_close(id)?;
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vfs::{ROOT, inotify};

    #[test]
    fn duplicate_and_fork_share_queue_until_the_last_description_closes() {
        let mut fs = Vfs::new(&mut []);
        let mut files = Files::new();
        let mut parent = Fds::new();
        let fd = files
            .inotify_init(
                &mut parent,
                FileLimit::INITIAL,
                &mut fs,
                O_NONBLOCK | O_CLOEXEC,
            )
            .unwrap();
        let alias = files
            .dup_min(&mut parent, FileLimit::INITIAL, fd, 0, false)
            .unwrap();
        let mut child = files.fork(&parent).unwrap();
        let Target::Event(EventTarget::Inotify(id)) = files.target(&child, alias).unwrap() else {
            panic!("inotify fd");
        };
        let watch = fs.inotify_add(id, ROOT, inotify::CREATE).unwrap();
        assert_eq!(files.getfd(&child, fd), Ok(FD_CLOEXEC));
        assert_eq!(files.getfd(&child, alias), Ok(0));
        files.close_all(&mut parent, &mut fs, |_| {}).unwrap();
        fs.mkdir(ROOT, b"child", 0o755, 0).unwrap();
        assert!(fs.inotify_ready(id));
        files.close(&mut child, fd, &mut fs, |_| {}).unwrap();
        let mut record = [0; inotify::MAX_EVENT_SIZE];
        assert_eq!(fs.inotify_first(id, &mut record), Ok(32));
        assert_eq!(i32::from_le_bytes(record[..4].try_into().unwrap()), watch);
        files.close(&mut child, alias, &mut fs, |_| {}).unwrap();
        assert_eq!(fs.inotify_first(id, &mut record), Err(EBADF));
        let new = files
            .inotify_init(&mut parent, FileLimit::INITIAL, &mut fs, 0)
            .unwrap();
        assert_eq!(
            files.target(&parent, new),
            Ok(Target::Event(EventTarget::Inotify(id)))
        );
        assert!(!fs.inotify_ready(id));
    }
}
