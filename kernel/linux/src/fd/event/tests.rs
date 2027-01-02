use super::*;
use crate::{
    fd::{FD_CLOEXEC, Fds, FileLimit, Files, O_CLOEXEC, O_NONBLOCK, Target},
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
    files.epoll_ctl(fds, epoll, fd, op, ready.into(), None)
}

fn collect(files: &mut Files, fds: &Fds, poller: i32, limit: usize) -> Vec<Event> {
    let id = files.epoll_id(fds, poller).unwrap();
    let mut ready = [Delivery::default(); MAX_WATCHES];
    let len = files.epoll_ready(id, None, &mut ready[..limit]);
    files.epoll_delivered(id, &ready[..len]);
    ready[..len].iter().map(|r| r.event).collect()
}

#[test]
fn counter_shares_state_and_interest_until_the_last_description_reference() {
    let mut arena = [0; 4096];
    let mut vfs = Vfs::new(&mut arena);
    let mut files = Files::new();
    let mut parent = Fds::new();
    let poller = files
        .epoll_create1(&mut parent, FileLimit::INITIAL, 0)
        .unwrap();
    let fd = files
        .eventfd2(&mut parent, FileLimit::INITIAL, 0, 1 | O_NONBLOCK)
        .unwrap();
    let duplicate = files
        .dup_min(&mut parent, FileLimit::INITIAL, fd, 0, true)
        .unwrap();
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

    let replacement = files
        .eventfd2(&mut parent, FileLimit::INITIAL, 1, O_CLOEXEC)
        .unwrap();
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
    let reused = files
        .eventfd2(&mut parent, FileLimit::INITIAL, 1, 0)
        .unwrap();
    assert_eq!(event(&files, &parent, reused), source);
    assert_eq!(collect(&mut files, &parent, poller, 2), [fresh]);
    files.close(&mut parent, poller, &mut vfs, |_| {}).unwrap();
    assert_eq!(collect(&mut files, &child, poller, 2), [fresh]);
    files.close(&mut child, poller, &mut vfs, |_| {}).unwrap();
    let new_poller = files
        .epoll_create1(&mut parent, FileLimit::INITIAL, 0)
        .unwrap();
    assert!(collect(&mut files, &parent, new_poller, 2).is_empty());
}

#[test]
fn edge_triggered_pipe_wakes_on_new_input_and_peer_close() {
    let mut arena = [0; 4096];
    let mut vfs = Vfs::new(&mut arena);
    let mut files = Files::new();
    let mut fds = Fds::new();
    let epoll = files
        .epoll_create1(&mut fds, FileLimit::INITIAL, 0)
        .unwrap();
    let (read, write) = files.pipe2(&mut fds, FileLimit::INITIAL, 0).unwrap();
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
    let pollers = core::array::from_fn::<_, 6, _>(|_| {
        files
            .epoll_create1(&mut fds, FileLimit::INITIAL, 0)
            .unwrap()
    });
    let source = files.eventfd2(&mut fds, FileLimit::INITIAL, 1, 0).unwrap();
    let other = files.eventfd2(&mut fds, FileLimit::INITIAL, 1, 0).unwrap();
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

#[test]
fn signal_and_timer_descriptions_share_state_across_fork_and_restart_clean_on_reuse() {
    let mut arena = [0; 4096];
    let mut vfs = Vfs::new(&mut arena);
    let mut files = Files::new();
    let mut parent = Fds::new();
    let timer = files
        .timerfd_create(&mut parent, FileLimit::INITIAL, 1, 0)
        .unwrap();
    let signal = files
        .signalfd4(&mut parent, FileLimit::INITIAL, -1, 1 << 9, 0, 1)
        .unwrap();
    let timer_target = event(&files, &parent, timer);
    let signal_target = event(&files, &parent, signal);
    let EventTarget::Timer(timer_id) = timer_target else {
        unreachable!()
    };
    let EventTarget::Signal(signal_id) = signal_target else {
        unreachable!()
    };
    let spec = TimerSpec {
        interval: 5,
        value: 10,
    };
    files
        .timerfd_settime(
            timer_id,
            1,
            spec,
            ClockSample {
                monotonic: 0,
                realtime_offset: 0,
            },
        )
        .unwrap();

    let mut child = files.fork(&parent).unwrap();
    let alias = files
        .dup_min(&mut child, FileLimit::INITIAL, signal, 0, false)
        .unwrap();
    assert_eq!(
        files.signalfd4(&mut child, FileLimit::INITIAL, alias, 1 << 16, 0, 2),
        Ok(alias)
    );
    assert_eq!(files.signalfd_mask(signal_id), Ok(1 << 16));
    files.close_all(&mut parent, &mut vfs, |_| {}).unwrap();
    let now = ClockSample {
        monotonic: 20,
        realtime_offset: 0,
    };
    files.advance_timers(now);
    assert_eq!(files.poll(&child, timer), Ok(POLLIN));
    assert_eq!(files.timerfd_read(timer_id, now), Ok(3));
    assert_eq!(files.timerfd_read(timer_id, now), Err(EAGAIN));
    files.close_all(&mut child, &mut vfs, |_| {}).unwrap();

    let timer = files
        .timerfd_create(&mut parent, FileLimit::INITIAL, 1, 0)
        .unwrap();
    let signal = files
        .signalfd4(&mut parent, FileLimit::INITIAL, -1, 1 << 11, 0, 1)
        .unwrap();
    assert_eq!(event(&files, &parent, timer), timer_target);
    assert_eq!(event(&files, &parent, signal), signal_target);
    assert_eq!(
        files.timerfd_gettime(timer_id, now),
        Ok(TimerSpec::default())
    );
    assert_eq!(files.signalfd_mask(signal_id), Ok(1 << 11));
}

#[test]
fn completed_sync_file_is_read_only_pollable_and_not_consumable() {
    let mut files = Files::new();
    let mut fds = Fds::new();
    let mut arena = [0; 4096];
    let mut fs = Vfs::new(&mut arena);
    let fd = files
        .completed_sync_file(&mut fds, FileLimit::INITIAL)
        .unwrap();
    assert_eq!(files.getfd(&fds, fd), Ok(FD_CLOEXEC));
    assert_eq!(files.getfl(&fds, fd), Ok(0));
    assert_eq!(files.poll(&fds, fd), Ok(POLLIN));
    let ev = event(&files, &fds, fd);
    assert_eq!(files.event_read(ev), Err(EINVAL));
    assert_eq!(files.event_write(ev, 1), Err(EINVAL));
    let copy = files.dup(&mut fds, FileLimit::INITIAL, fd).unwrap();
    files
        .close(&mut fds, fd, &mut fs, |_| unreachable!())
        .unwrap();
    assert_eq!(files.poll(&fds, copy), Ok(POLLIN));
    files
        .close(&mut fds, copy, &mut fs, |_| unreachable!())
        .unwrap();
    files.assert_drained();
}
