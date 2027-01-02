use super::*;
use crate::{
    fd::{
        EventTarget, Fds, FileLimit, Files, POLLOUT, Target,
        event::{Control, Delivery, Event, MAX_WATCHES},
    },
    nvgpu::{Anonymous, Driver, Nodes, Service, channel},
    vfs::{ROOT, Vfs},
};

struct Fixture<'a> {
    fs: Vfs<'a>,
    files: Files,
    fds: Fds,
}

impl<'a> Fixture<'a> {
    fn new(arena: &'a mut [u8]) -> Self {
        let mut files = Files::new();
        files.nvgpu = Some(Driver::new(Nodes {
            gpu: ROOT,
            host: ROOT,
            nvmap: ROOT,
            cache: ROOT,
        }));
        Self {
            fs: Vfs::new(arena),
            files,
            fds: Fds::new(),
        }
    }

    fn group(&mut self) -> (i32, usize) {
        self.files
            .nvgpu_anonymous(&mut self.fds, FileLimit::INITIAL, Anonymous::Tsg)
            .unwrap()
    }

    fn subscribe(&mut self, group: usize, id: u32, limit: FileLimit) -> Result<(i32, usize)> {
        let mut driver = self.files.nvgpu.take().unwrap();
        let result = self
            .files
            .nvgpu_tsg_event(&mut driver, &mut self.fds, limit, group, id);
        self.files.nvgpu = Some(driver);
        result
    }

    fn events(&mut self) -> &mut Events {
        &mut self.files.nvgpu.as_mut().unwrap().events
    }

    fn close(&mut self, fd: i32) {
        self.files
            .close(&mut self.fds, fd, &mut self.fs, |_| unreachable!())
            .unwrap();
    }

    fn poll(&mut self, fd: i32) -> u16 {
        self.files.nvgpu_take_tsg_event(&self.fds, fd).unwrap()
    }

    fn watch(&mut self, epfd: i32, fd: i32, mask: u32, data: u64) {
        self.files
            .epoll_ctl(
                &self.fds,
                epfd,
                fd,
                Control::Add(Event { mask, data }),
                0u16.into(),
                None,
            )
            .unwrap();
    }

    fn refresh(&mut self) {
        let mut observed = [None; MAX_WATCHES];
        for (slot, target, _) in self.files.event_watch_targets() {
            assert_eq!(
                target,
                Target::Event(EventTarget::NvGpu(Anonymous::TsgEvent))
            );
            observed[slot] = Some(self.files.nvgpu_tsg_event_watch(slot).into());
        }
        self.files.observe_events(&observed);
    }

    fn assert_drained(self) {
        self.files.assert_drained();
        self.fs.assert_drained();
    }
}

#[test]
fn tsg_event_dup_coalesces_and_final_close_reenables() {
    let mut arena = [0; 12288];
    let mut f = Fixture::new(&mut arena);
    let (tsgfd, group) = f.group();
    let (fd, ofd) = f.subscribe(group, 5, FileLimit::INITIAL).unwrap();
    assert_eq!(f.files.getfl(&f.fds, fd), Ok(2));
    assert_eq!(f.files.getfd(&f.fds, fd), Ok(0));
    assert_eq!(
        f.files.nvgpu_service(&f.fds, fd),
        Ok(Some(Service::TsgEvent))
    );
    assert_eq!(Service::TsgEvent.sizes(channel::TSG_EVENT_ID_CTRL), Err(25));
    assert_eq!(f.poll(fd), 0);
    let alias = f.files.dup(&mut f.fds, FileLimit::INITIAL, fd).unwrap();
    f.close(fd);

    assert_eq!(f.subscribe(group, 5, FileLimit::INITIAL), Err(22));
    f.events().post(group, 5);
    f.events().post(group, 5);
    assert_eq!(f.poll(alias), POLLIN | POLLPRI);
    assert_eq!(f.poll(alias), 0);
    f.events().post(group, 5);
    assert_eq!(f.poll(alias), POLLIN | POLLPRI);
    f.close(alias);

    let (next_fd, next_ofd) = f.subscribe(group, 5, FileLimit::INITIAL).unwrap();
    assert_eq!((next_fd, next_ofd), (fd, ofd));
    assert_eq!(f.poll(next_fd), 0);
    f.close(next_fd);
    f.close(tsgfd);
    f.assert_drained();
}

#[test]
fn tsg_event_allocation_and_ioctl_copyout_rollback() {
    let mut arena = [0; 12288];
    let mut f = Fixture::new(&mut arena);
    let (tsgfd, group) = f.group();
    for id in 0..6 {
        let (fd, _) = f.subscribe(group, id, FileLimit::INITIAL).unwrap();
        assert_eq!(f.poll(fd), 0);
        f.close(fd);
    }
    assert_eq!(f.subscribe(group, 6, FileLimit::INITIAL), Err(22));
    let mut full = FileLimit::INITIAL;
    full.set(1, 1).unwrap();
    assert_eq!(f.subscribe(group, 3, full), Err(24));

    let mut driver = f.files.nvgpu.take().unwrap();
    let fd = f
        .files
        .nvgpu_tsg_event(&mut driver, &mut f.fds, FileLimit::INITIAL, group, 3)
        .unwrap();
    assert_eq!((fd.0, fd.1), (1, 1));
    let mut arg = [0; 16];
    arg[0] = 1;
    arg[4] = 3;
    channel::encode_fd(channel::TSG_EVENT_ID_CTRL, &mut arg, fd.0 as u32).unwrap();
    assert_eq!(arg, [1, 0, 0, 0, 3, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0]);
    // The caller's ioctl copyout failed after fd allocation. Use the same
    // rollback as nvgpu_dispatch, with Driver still outside the file table.
    f.files
        .nvgpu_rollback_open(&mut driver, &mut f.fds, fd, &mut f.fs)
        .unwrap();
    assert_eq!(f.files.target(&f.fds, fd.0), Err(9));
    assert!(driver.events.is_empty());

    f.files.nvgpu = Some(driver);
    assert_eq!(f.subscribe(group, 3, FileLimit::INITIAL), Ok(fd));
    f.close(fd.0);
    f.close(tsgfd);
    f.assert_drained();
}

#[test]
fn tsg_event_broadcast_is_scoped_and_detach_survives_group_reuse() {
    let mut arena = [0; 12288];
    let mut f = Fixture::new(&mut arena);
    let (one_fd, one) = f.group();
    let (two_fd, two) = f.group();
    let (old, _) = f.subscribe(one, 2, FileLimit::INITIAL).unwrap();
    let (peer, _) = f.subscribe(two, 2, FileLimit::INITIAL).unwrap();
    let (other_id, _) = f.subscribe(one, 4, FileLimit::INITIAL).unwrap();

    f.events().broadcast(2, [one, one]);
    assert_eq!(f.poll(old), READY);
    assert_eq!(f.poll(peer), 0);
    assert_eq!(f.poll(other_id), 0);

    f.events().post(one, 2);
    f.close(one_fd);
    let replacement = f.group();
    assert_eq!(replacement, (one_fd, one));
    let (new, _) = f.subscribe(one, 2, FileLimit::INITIAL).unwrap();
    assert_eq!(f.poll(old), READY);
    assert_eq!(f.poll(old), 0);
    f.events().broadcast(2, [one, two]);
    assert_eq!(f.poll(new), READY);
    assert_eq!(f.poll(peer), READY);
    assert_eq!(f.poll(old), 0);
    assert_eq!(f.poll(other_id), 0);

    for fd in [new, old, other_id, peer, replacement.0, two_fd] {
        f.close(fd);
    }
    f.assert_drained();
}

#[test]
fn tsg_event_epoll_masks_aliases_and_new_edge_after_consumption() {
    let mut arena = [0; 12288];
    let mut f = Fixture::new(&mut arena);
    let (tsgfd, group) = f.group();
    let (fd, _) = f.subscribe(group, 5, FileLimit::INITIAL).unwrap();
    let alias = f.files.dup(&mut f.fds, FileLimit::INITIAL, fd).unwrap();
    let epfd = f
        .files
        .epoll_create1(&mut f.fds, FileLimit::INITIAL, 0)
        .unwrap();
    let epfd2 = f
        .files
        .epoll_create1(&mut f.fds, FileLimit::INITIAL, 0)
        .unwrap();
    let poller = f.files.epoll_id(&f.fds, epfd).unwrap();
    let peer = f.files.epoll_id(&f.fds, epfd2).unwrap();
    let mut out = [Delivery::default(); 3];

    f.events().post(group, 5);
    f.watch(epfd, fd, u32::from(POLLPRI) | (1 << 31), 11);
    f.watch(epfd, alias, u32::from(POLLIN) | (1 << 31), 12);
    f.watch(epfd2, fd, u32::from(POLLOUT), 13);
    f.watch(epfd2, alias, u32::from(POLLIN), 14);

    assert_eq!(f.files.epoll_ready(poller, None, &mut out), 1);
    assert_eq!(
        out[0].event,
        Event {
            mask: u32::from(POLLPRI),
            data: 11
        }
    );
    assert_eq!(f.files.epoll_ready(peer, None, &mut out), 1);
    assert_eq!(
        out[0].event,
        Event {
            mask: u32::from(POLLIN),
            data: 14
        }
    );

    assert_eq!(f.files.epoll_ready(poller, None, &mut out), 1);
    f.files.epoll_delivered(poller, &out[..1]);
    assert_eq!(f.files.epoll_ready(peer, None, &mut out), 0);
    assert_eq!(f.poll(alias), 0);

    f.events().post(group, 5);
    f.refresh();
    assert_eq!(f.files.epoll_ready(poller, None, &mut out), 1);
    assert_eq!(
        out[0].event,
        Event {
            mask: u32::from(POLLIN),
            data: 12
        }
    );
    assert_eq!(f.poll(fd), READY);
    assert_eq!(f.files.epoll_ready(poller, None, &mut out), 0);
    assert_eq!(f.files.epoll_ready(peer, None, &mut out), 0);

    f.events().post(group, 5);
    f.refresh();
    assert_eq!(f.files.epoll_ready(poller, None, &mut out), 1);
    f.close(fd);
    f.close(alias);
    assert_eq!(f.files.epoll_ready(poller, None, &mut out), 0);
    for fd in [epfd, epfd2, tsgfd] {
        f.close(fd);
    }
    f.assert_drained();
}
