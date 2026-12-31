use super::*;
use crate::{
    fd::{FD_CLOEXEC, Fds, Files, O_CLOEXEC, O_NONBLOCK, Target},
    vfs::Vfs,
};

fn event(files: &Files, fds: &Fds, fd: i32) -> EventTarget {
    let Target::Event(event) = files.target(fds, fd).unwrap() else {
        panic!("not an event descriptor")
    };
    event
}

fn control(files: &mut Files, fds: &Fds, epoll: i32, fd: i32, op: Control) -> Result<()> {
    let ready = files.poll(fds, fd)?;
    files.epoll_ctl(fds, epoll, fd, op, ready)
}

fn collect(files: &mut Files, fds: &Fds, poller: i32, limit: usize) -> Vec<Event> {
    let id = files.epoll_id(fds, poller).unwrap();
    let mut ready = [Delivery::default(); MAX_WATCHES];
    let len = files.epoll_ready(id, &mut ready[..limit]);
    files.epoll_delivered(id, &ready[..len]);
    ready[..len].iter().map(|r| r.event).collect()
}

#[test]
fn counter_shares_state_and_interest_until_the_last_description_reference() {
    let mut arena = [0; 4096];
    let mut vfs = Vfs::new(&mut arena);
    let mut files = Files::new();
    let mut parent = Fds::new();
    let poller = files.epoll_create1(&mut parent, 0).unwrap();
    let fd = files.eventfd2(&mut parent, 0, 1 | O_NONBLOCK).unwrap();
    let duplicate = files.dup_min(&mut parent, fd, 0, true).unwrap();
    let mut child = files.fork(&parent).unwrap();
    assert_eq!(files.getfd(&child, duplicate), Ok(FD_CLOEXEC));

    let original = Event {
        mask: u32::from(POLLIN),
        data: 10,
    };
    assert_eq!(
        control(&mut files, &parent, poller, fd, Control::Add(original)),
        Ok(())
    );
    assert_eq!(
        control(&mut files, &parent, poller, fd, Control::Add(original)),
        Err(17)
    );
    assert_eq!(
        control(&mut files, &parent, poller, duplicate, Control::Delete),
        Err(2)
    );
    files.close(&mut parent, fd, &mut vfs, |_| {}).unwrap();
    files.close_exec(&mut parent, &mut vfs, |_| {}).unwrap();

    let replacement = files.eventfd2(&mut parent, 1, O_CLOEXEC).unwrap();
    assert_eq!(replacement, fd);
    let fresh = Event {
        mask: u32::from(POLLIN),
        data: 20,
    };
    assert_eq!(
        control(
            &mut files,
            &parent,
            poller,
            replacement,
            Control::Add(fresh)
        ),
        Ok(())
    );

    let source = event(&files, &child, duplicate);
    assert_eq!(files.event_read(source), Err(EAGAIN));
    assert_eq!(files.event_write(source, 2), Ok(()));
    assert_eq!(files.event_read(event(&files, &child, fd)), Ok(1));
    assert_eq!(collect(&mut files, &parent, poller, 2), [original, fresh]);
    files.close(&mut child, fd, &mut vfs, |_| {}).unwrap();
    assert_eq!(collect(&mut files, &parent, poller, 2), [original, fresh]);
    files.close_exec(&mut child, &mut vfs, |_| {}).unwrap();
    assert_eq!(collect(&mut files, &parent, poller, 2), [fresh]);

    // A freed counter ID can be reused without bringing its old watches back.
    let reused = files.eventfd2(&mut parent, 1, 0).unwrap();
    assert_eq!(event(&files, &parent, reused), source);
    assert_eq!(collect(&mut files, &parent, poller, 2), [fresh]);
    files.close(&mut parent, poller, &mut vfs, |_| {}).unwrap();
    assert_eq!(collect(&mut files, &child, poller, 2), [fresh]);
    files.close(&mut child, poller, &mut vfs, |_| {}).unwrap();
    let new_poller = files.epoll_create1(&mut parent, 0).unwrap();
    assert!(collect(&mut files, &parent, new_poller, 2).is_empty());
}

#[test]
fn edge_triggered_pipe_wakes_on_new_input_and_peer_close() {
    let mut arena = [0; 4096];
    let mut vfs = Vfs::new(&mut arena);
    let mut files = Files::new();
    let mut fds = Fds::new();
    let epoll = files.epoll_create1(&mut fds, 0).unwrap();
    let (read, write) = files.pipe2(&mut fds, 0).unwrap();
    let interest = Event {
        mask: u32::from(POLLIN) | EPOLLET,
        data: 7,
    };
    assert_eq!(
        control(&mut files, &fds, epoll, read, Control::Add(interest)),
        Ok(())
    );
    assert!(collect(&mut files, &fds, epoll, 1).is_empty());
    files.pipe_write(&fds, write, b"a").unwrap();
    let readable = Event {
        mask: u32::from(POLLIN),
        data: 7,
    };
    assert_eq!(collect(&mut files, &fds, epoll, 1), [readable]);
    assert!(collect(&mut files, &fds, epoll, 1).is_empty());
    files.pipe_write(&fds, write, b"b").unwrap();
    assert_eq!(collect(&mut files, &fds, epoll, 1), [readable]);
    files.close(&mut fds, write, &mut vfs, |_| {}).unwrap();
    assert_eq!(
        collect(&mut files, &fds, epoll, 1),
        [Event {
            mask: u32::from(POLLIN | POLLHUP),
            data: 7
        }]
    );
    assert!(collect(&mut files, &fds, epoll, 1).is_empty());
}

#[test]
fn level_triggered_delivery_rotates_and_nested_graph_is_bounded() {
    let mut files = Files::new();
    let mut fds = Fds::new();
    let pollers = core::array::from_fn::<_, 6, _>(|_| files.epoll_create1(&mut fds, 0).unwrap());
    let source = files.eventfd2(&mut fds, 1, 0).unwrap();
    let other = files.eventfd2(&mut fds, 1, 0).unwrap();
    let watch = |id| {
        Control::Add(Event {
            mask: u32::from(POLLIN),
            data: id,
        })
    };
    for i in 0..4 {
        assert_eq!(
            control(
                &mut files,
                &fds,
                pollers[i],
                pollers[i + 1],
                watch(i as u64)
            ),
            Ok(())
        );
    }
    assert_eq!(
        control(&mut files, &fds, pollers[4], pollers[5], watch(1)),
        Err(40)
    );
    assert_eq!(
        control(&mut files, &fds, pollers[4], pollers[0], watch(1)),
        Err(40)
    );
    assert_eq!(
        control(&mut files, &fds, pollers[0], pollers[0], watch(1)),
        Err(EINVAL)
    );
    assert_eq!(files.poll(&fds, pollers[0]), Ok(0));
    assert_eq!(
        control(&mut files, &fds, pollers[4], source, watch(10)),
        Ok(())
    );
    assert_eq!(
        control(&mut files, &fds, pollers[4], other, watch(20)),
        Ok(())
    );
    assert_eq!(files.poll(&fds, pollers[0]), Ok(POLLIN));
    assert_eq!(collect(&mut files, &fds, pollers[0], 1)[0].data, 0);
    for expected in [10, 20, 10, 20] {
        assert_eq!(collect(&mut files, &fds, pollers[4], 1)[0].data, expected);
    }
    files.event_read(event(&files, &fds, source)).unwrap();
    files.event_read(event(&files, &fds, other)).unwrap();
    assert_eq!(files.poll(&fds, pollers[0]), Ok(0));
    assert!(collect(&mut files, &fds, pollers[0], 1).is_empty());
}
