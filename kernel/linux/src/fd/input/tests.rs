use super::*;
use crate::ext4::tests::image;
use crate::fd::{
    FileLimit, O_PATH, POLLERR, POLLHUP, POLLIN,
    event::{Control, Event},
};
use crate::vfs::ROOT;

const LIMIT: FileLimit = FileLimit::INITIAL;

fn open(fs: &mut Vfs<'_>, files: &mut Files, fds: &mut Fds, node: Node, flags: u32) -> i32 {
    fs.retain(node).unwrap();
    files
        .install(fds, LIMIT, Target::File(node), flags, false)
        .unwrap()
}

fn setup(fs: &mut Vfs<'_>, files: &mut Files, ofd: usize) {
    let mut setup = [0u8; 92];
    setup[8..12].copy_from_slice(b"keys");
    files.input.ioctl(fs, ofd, 0x4004_5564, 1, &mut []).unwrap();
    files
        .input
        .ioctl(fs, ofd, 0x4004_5565, 30, &mut [])
        .unwrap();
    files
        .input
        .ioctl(fs, ofd, 0x405c_5503, 0, &mut setup)
        .unwrap();
}

#[test]
fn input_epoll_tracks_the_open_description_across_close_and_reuse() {
    let mut fs = Vfs::new_disk_heap(|| (64 << 20, 64 << 20));
    fs.mount_ext4(ROOT, &mut image(256), false).unwrap();
    fs.mkdir(ROOT, b"dev", 0o755, 0).unwrap();
    let mut files = Files::new();
    let mut fds = Fds::new();
    files.input.install(&mut fs).unwrap();
    let control = files.input.control.unwrap();
    let path = open(&mut fs, &mut files, &mut fds, control, O_PATH);
    assert_eq!(files.input_ofd(&fds, path), Ok(None));
    let creator = open(&mut fs, &mut files, &mut fds, control, 1);
    let alias = files.dup(&mut fds, LIMIT, creator).unwrap();
    let u = files.input_ofd(&fds, creator).unwrap().unwrap();
    setup(&mut fs, &mut files, u);
    files.input.ioctl(&mut fs, u, UCREATE, 0, &mut []).unwrap();
    let first = fs.lookup(ROOT, b"/dev/input/event0", true).unwrap();
    let reader = open(&mut fs, &mut files, &mut fds, first, 0);
    let second = files.dup(&mut fds, LIMIT, reader).unwrap();
    let r = files.input_ofd(&fds, reader).unwrap().unwrap();
    let ep = files.epoll_create1(&mut fds, LIMIT, 0).unwrap();
    let initial = files.input_poll_fd(&fds, reader).unwrap().unwrap();
    let op = Control::Add(Event {
        mask: u32::from(POLLIN),
        data: 7,
    });
    files
        .epoll_ctl(&fds, ep, reader, op, initial.into(), None)
        .unwrap();
    let slot = files.event_watch_targets().next().unwrap().0;
    files
        .close(&mut fds, reader, &mut fs, |_| unreachable!())
        .unwrap();
    files
        .close(&mut fds, creator, &mut fs, |_| unreachable!())
        .unwrap();
    assert_eq!(files.input_poll_watch(slot).unwrap() & POLLIN, 0);
    let mut event = [0; 48];
    event[16..24].copy_from_slice(&[1, 0, 30, 0, 1, 0, 0, 0]);
    files.input.hub.write(u, &event[..24], 7, 9).unwrap();
    assert_eq!(files.input_poll_watch(slot).unwrap() & POLLIN, 0);
    files.input.hub.write(u, &event[24..], 8, 10).unwrap();
    assert_eq!(files.input_poll_watch(slot).unwrap() & POLLIN, POLLIN);
    assert_eq!(files.input_ofd(&fds, second), Ok(Some(r)));
    assert_eq!(files.input.hub.peek(r, &mut event), Ok(48));
    files.input.hub.consume(r, 48).unwrap();
    assert_eq!(files.input_poll_watch(slot).unwrap() & POLLIN, 0);
    files
        .close(&mut fds, alias, &mut fs, |_| unreachable!())
        .unwrap();
    assert_eq!(files.input_poll_watch(slot), Some(POLLERR | POLLHUP));
    assert_eq!(fs.lookup(ROOT, b"/dev/input/event0", true), Err(2));
    let new = open(&mut fs, &mut files, &mut fds, control, 1);
    let u = files.input_ofd(&fds, new).unwrap().unwrap();
    setup(&mut fs, &mut files, u);
    files.input.ioctl(&mut fs, u, UCREATE, 0, &mut []).unwrap();
    assert_ne!(fs.lookup(ROOT, b"/dev/input/event0", true).unwrap(), first);
    assert_eq!(files.input.hub.peek(r, &mut event), Err(19));
    files.input.ioctl(&mut fs, u, UDESTROY, 0, &mut []).unwrap();
    assert_eq!(fs.lookup(ROOT, b"/dev/input/event0", true), Err(2));
    files
        .close_all(&mut fds, &mut fs, |_| unreachable!())
        .unwrap();
    files.assert_drained();
}
