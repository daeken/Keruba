use super::*;

fn abstract_name(bytes: &[u8]) -> (Address, BoundName) {
    assert_eq!(bytes[0], 0);
    let name = Address::from_name(bytes, false);
    (name, BoundName::Abstract(name))
}

fn bind(socket: &mut Unix<'_>, slot: usize, bytes: &[u8]) -> BoundName {
    let (address, name) = abstract_name(bytes);
    socket.bind(slot, address, name).unwrap();
    name
}

#[test]
fn sockaddr_retains_abstract_nuls_and_normalizes_path_terminator() {
    let mut bytes = [0; ADDRESS_MAX];
    let address = Address::decode(b"\x01\0/run/check\0junk").unwrap();
    assert_eq!(address.path(), Some(b"/run/check".as_slice()));
    assert_eq!(address.encoded(&mut bytes), 13);
    assert_eq!(&bytes[..13], b"\x01\0/run/check\0");
    let raw = b"\x01\0\0check\0\0";
    let address = Address::decode(raw).unwrap();
    assert!(address.path().is_none());
    assert_eq!(address.encoded(&mut bytes), raw.len());
    assert_eq!(&bytes[..raw.len()], raw);
    assert_eq!(Address::decode(&[1]).unwrap_err(), INVALID);
    assert_eq!(Address::decode(&[2, 0]).unwrap_err(), 97);
}

#[test]
fn reuseaddr_round_trips_without_allowing_duplicate_names() {
    let mut arena = [[0; BUFFER]; SOCKETS];
    let mut unix = Unix::new(&mut arena);
    let (address, name) = abstract_name(b"\0unique");
    let a = unix.open(Kind::Datagram).unwrap();
    let b = unix.open(Kind::Datagram).unwrap();
    assert_eq!(unix.get_opt(a, 1, 2), Ok(0));
    unix.set_opt(a, 1, 2, 3).unwrap();
    unix.set_opt(b, 1, 2, 1).unwrap();
    assert_eq!(unix.get_opt(a, 1, 2), Ok(1));
    unix.bind(a, address, name).unwrap();
    assert_eq!(unix.bind(b, address, name), Err(ADDRESS_IN_USE));
    unix.set_opt(a, 1, 2, 0).unwrap();
    assert_eq!(unix.get_opt(a, 1, 2), Ok(0));
}

#[test]
fn listener_backlog_preserves_accept_order_and_connection_credentials() {
    let mut arena = [[0; BUFFER]; SOCKETS];
    let mut unix = Unix::new(&mut arena);
    let service = unix.open(Kind::Stream).unwrap();
    let name = bind(&mut unix, service, b"\0service");
    let a = unix.open(Kind::Stream).unwrap();
    let b = unix.open(Kind::Stream).unwrap();
    unix.listen(service, 0, Credentials::root(1)).unwrap();
    assert_eq!(unix.ready(service), 0);
    assert_eq!(unix.accept(service), Err(AGAIN));
    unix.connect(a, Some(name), Credentials::root(22)).unwrap();
    assert_eq!(
        unix.connect(b, Some(name), Credentials::root(33)),
        Err(AGAIN)
    );
    assert_eq!(unix.ready(service), POLLIN);
    assert_eq!(unix.peer_credentials(a), Credentials::root(1));
    unix.send(a, b"first", None, Credentials::root(22)).unwrap();
    unix.close(a);
    assert_eq!(
        unix.connect(b, Some(name), Credentials::root(33)),
        Err(AGAIN)
    );
    let (accepted, address) = unix.accept(service).unwrap();
    assert_eq!(address, Address::UNNAMED);
    assert_eq!(unix.peer_credentials(accepted), Credentials::root(22));
    let mut output = [0; 10];
    assert_eq!(
        unix.receive(accepted, &mut output, false, false)
            .unwrap()
            .copied,
        5
    );
    assert_eq!(&output[..5], b"first");
    assert_eq!(
        unix.receive(accepted, &mut output, false, false),
        Ok(Received::EOF)
    );
    unix.connect(b, Some(name), Credentials::root(33)).unwrap();
    let (next, _) = unix.accept(service).unwrap();
    assert_eq!(unix.peer_credentials(next), Credentials::root(33));
}

#[test]
fn stream_recovers_space_wraps_and_drains_after_half_close() {
    let mut arena = [[0; BUFFER]; SOCKETS];
    let mut unix = Unix::new(&mut arena);
    let cred = Credentials::root(5);
    let (a, b) = unix.pair(Kind::Stream, cred).unwrap();
    let input = [0x55; BUFFER];
    let mut output = [0; BUFFER];
    assert_eq!(unix.send(a, &input, None, cred), Ok(BUFFER));
    assert_eq!(unix.send(a, b"blocked", None, cred), Err(AGAIN));
    assert_eq!(unix.ready(a) & POLLOUT, 0);
    assert_eq!(
        unix.receive(b, &mut output[..5], false, false)
            .unwrap()
            .copied,
        5
    );
    assert_ne!(unix.ready(a) & POLLOUT, 0);
    assert_eq!(unix.send(a, b"last!", None, cred), Ok(5));
    unix.shutdown(a, 1).unwrap();
    assert_eq!(unix.ready(b) & (POLLIN | RDHUP), POLLIN | RDHUP);
    assert_eq!(
        unix.receive(b, &mut output, false, false).unwrap().copied,
        BUFFER
    );
    assert_eq!(&output[..BUFFER - 5], &input[..BUFFER - 5]);
    assert_eq!(&output[BUFFER - 5..], b"last!");
    assert_eq!(
        unix.receive(b, &mut output, false, false),
        Ok(Received::EOF)
    );
    assert_eq!(unix.send(b, b"reply", None, cred), Ok(5));
    assert_eq!(
        unix.receive(a, &mut output, false, false).unwrap().copied,
        5
    );
    assert_eq!(unix.send(a, b"closed", None, cred), Err(PIPE));
}

#[test]
fn stream_credentials_follow_each_writer_and_stop_at_sender_boundary() {
    let mut arena = [[0; BUFFER]; SOCKETS];
    let mut unix = Unix::new(&mut arena);
    let first = Credentials::root(1);
    let second = Credentials::root(2);
    let (a, b) = unix.pair(Kind::Stream, first).unwrap();
    unix.set_opt(b, 1, 16, 1).unwrap();
    unix.send(a, b"ab", None, first).unwrap();
    unix.send(a, b"cd", None, first).unwrap();
    unix.send(a, b"ef", None, second).unwrap();
    let mut output = [0; 6];
    let first_read = unix.receive(b, &mut output, true, true).unwrap();
    assert_eq!(first_read.credentials, Some(first));
    assert_eq!(&output[..first_read.copied], b"abcd");
    assert_eq!(unix.queued(b), 6);
    assert_eq!(unix.receive(b, &mut output, false, true), Ok(first_read));
    let second_read = unix.receive(b, &mut output, false, true).unwrap();
    assert_eq!(second_read.credentials, Some(second));
    assert_eq!(&output[..second_read.copied], b"ef");
    assert_eq!(unix.queued(b), 0);
}

#[test]
fn datagram_preserves_packet_source_credentials_and_zero_length() {
    let mut arena = [[0; BUFFER]; SOCKETS];
    let mut unix = Unix::new(&mut arena);
    let from = unix.open(Kind::Datagram).unwrap();
    let to = unix.open(Kind::Datagram).unwrap();
    bind(&mut unix, from, b"\0from");
    let dest = bind(&mut unix, to, b"\0to");
    let credentials = Credentials::root(532);
    unix.set_opt(to, 1, 16, 1).unwrap();
    unix.connect(from, Some(dest), credentials).unwrap();
    assert_eq!(unix.send(from, b"", None, credentials), Ok(0));
    assert_eq!(unix.send(from, b"second", None, credentials), Ok(6));
    let mut output = [0; 3];
    assert_eq!(unix.queued(to), 0);
    assert_ne!(unix.ready(to) & POLLIN, 0);
    let empty = unix.receive(to, &mut output, true, true).unwrap();
    assert_eq!(empty.copied, 0);
    assert_eq!(empty.credentials, Some(credentials));
    assert_eq!(empty.from, unix.address(from, false).unwrap());
    assert_eq!(unix.receive(to, &mut output, false, true), Ok(empty));
    assert_eq!(unix.queued(to), 6);
    let next = unix.receive(to, &mut output, false, true).unwrap();
    assert_eq!((next.copied, next.size), (3, 6));
    assert_eq!(&output, b"sec");
    assert_eq!(unix.receive(to, &mut output, false, true), Err(AGAIN));
    unix.close(to);
    assert_eq!(unix.send(from, b"orphan", None, credentials), Err(REFUSED));
    let other = unix.open(Kind::Datagram).unwrap();
    assert_eq!(other, to);
    bind(&mut unix, other, b"\0to");
    assert_eq!(unix.send(from, b"stale", None, credentials), Err(REFUSED));
    assert_eq!(unix.send(from, b"fresh", Some(dest), credentials), Ok(5));
    unix.connect(from, None, credentials).unwrap();
    assert_eq!(
        unix.send(from, b"disconnected", None, credentials),
        Err(DEST_REQUIRED)
    );
}

#[test]
fn seqpacket_discards_the_unread_tail_and_does_not_reconnect_reused_slots() {
    let mut arena = [[0; BUFFER]; SOCKETS];
    let mut unix = Unix::new(&mut arena);
    let cred = Credentials::root(1);
    let (a, b) = unix.pair(Kind::Seqpacket, cred).unwrap();
    assert_eq!(unix.send(a, b"first", None, cred), Ok(5));
    assert_eq!(unix.send(a, b"next", None, cred), Ok(4));
    let mut output = [0; 4];
    let first = unix.receive(b, &mut output, false, false).unwrap();
    assert_eq!((first.copied, first.size), (4, 5));
    assert_eq!(&output, b"firs");
    assert_eq!(
        unix.receive(b, &mut output, false, false).unwrap().copied,
        4
    );
    assert_eq!(&output, b"next");
    unix.close(a);
    assert_eq!(unix.open(Kind::Seqpacket), Ok(a));
    assert_eq!(unix.send(b, b"stale", None, cred), Err(PIPE));
    assert_eq!(
        unix.receive(b, &mut output, false, false),
        Ok(Received::EOF)
    );
}

#[test]
fn exhausted_table_rolls_back_pair_and_listener_close_releases_pending_child() {
    let mut arena = [[0; BUFFER]; SOCKETS];
    let mut unix = Unix::new(&mut arena);
    let cred = Credentials::root(7);
    for _ in 0..SOCKETS - 1 {
        unix.open(Kind::Stream).unwrap();
    }
    assert_eq!(unix.pair(Kind::Stream, cred), Err(NO_BUFFER));
    assert_eq!(unix.open(Kind::Stream), Ok(SOCKETS - 1));
    unix.close(SOCKETS - 1);
    let service = 0;
    let name = bind(&mut unix, service, b"\0close-pending");
    unix.listen(service, 1, cred).unwrap();
    unix.connect(1, Some(name), cred).unwrap();
    assert_eq!(unix.open(Kind::Datagram), Err(NO_BUFFER));
    unix.close(service);
    assert_ne!(unix.ready(1) & POLLERR, 0);
    assert_eq!(unix.get_opt(1, 1, 4), Ok(RESET));
    assert_eq!(unix.get_opt(1, 1, 4), Ok(0));
    assert_eq!(unix.open(Kind::Datagram), Ok(service));
    assert_eq!(unix.open(Kind::Datagram), Ok(SOCKETS - 1));
    assert_eq!(unix.open(Kind::Datagram), Err(NO_BUFFER));
}

#[test]
fn closing_with_unread_stream_data_reports_reset_then_eof() {
    let mut arena = [[0; BUFFER]; SOCKETS];
    let mut unix = Unix::new(&mut arena);
    let cred = Credentials::root(1);
    let (a, b) = unix.pair(Kind::Stream, cred).unwrap();
    unix.send(a, b"not consumed by peer", None, cred).unwrap();
    unix.close(b);
    let mut out = [0; 8];
    assert_eq!(unix.ready(a) & (POLLERR | POLLHUP), POLLERR | POLLHUP);
    assert_eq!(unix.receive(a, &mut out, false, false), Err(RESET));
    assert_eq!(unix.receive(a, &mut out, false, false), Ok(Received::EOF));
}

#[cfg(feature = "large-root")]
#[test]
fn pathname_identity_follows_rename_and_unlink_detaches_the_socket() {
    use keruba_linux::vfs::{ROOT, Vfs, tmpfs};

    let mut arena = [[0; BUFFER]; SOCKETS];
    let mut unix = Unix::new(&mut arena);
    let mut ram = vec![0; 64 * 1024];
    let mut fs = Vfs::new(&mut ram);
    let run = fs.mkdir(ROOT, b"run", 0o755, 0).unwrap();
    fs.mount_tmpfs(run, b"tmpfs", 0, tmpfs::Options::default())
        .unwrap();
    let node = fs.bind_tmpfs_socket(ROOT, b"/run/check", 0o027).unwrap();
    assert_eq!(fs.stat(node).unwrap().mode, tmpfs::S_IFSOCK | 0o750);
    let address = Address::from_name(b"/run/check", true);
    let listener = unix.open(Kind::Stream).unwrap();
    unix.bind(listener, address, BoundName::Path(node)).unwrap();
    let cred = Credentials::root(11);
    unix.listen(listener, 1, cred).unwrap();
    fs.rename(ROOT, b"/run/check", ROOT, b"/run/renamed")
        .unwrap();
    let renamed = fs.lookup(ROOT, b"/run/renamed", true).unwrap();
    assert_eq!(renamed, node);
    let client = unix.open(Kind::Stream).unwrap();
    unix.connect(client, Some(BoundName::Path(renamed)), cred)
        .unwrap();
    fs.unlink(ROOT, b"/run/renamed", false).unwrap();
    let replacement = fs.bind_tmpfs_socket(ROOT, b"/run/renamed", 0).unwrap();
    assert_ne!(node, replacement);
    let other = unix.open(Kind::Stream).unwrap();
    assert_eq!(
        unix.connect(other, Some(BoundName::Path(replacement)), cred),
        Err(REFUSED)
    );
    unix.close(listener);
    assert_eq!(fs.lookup(ROOT, b"/run/renamed", false), Ok(replacement));
}

#[test]
fn ordinary_read_discards_a_queued_right_and_peek_preserves_it() {
    use keruba_linux::fd::{Fds, FileLimit, Files, Target};
    let mut arena = [[0; BUFFER]; SOCKETS];
    let mut unix = Unix::new(&mut arena);
    let (source, dest) = unix.pair(Kind::Stream, Credentials::root(1)).unwrap();
    let mut files = Files::new();
    let mut descriptors = Fds::new();
    let fd = files
        .install(
            &mut descriptors,
            FileLimit::INITIAL,
            Target::Console,
            2,
            false,
        )
        .unwrap();
    let (fd, _) = files.hold_passed(&descriptors, fd).unwrap();
    let mut rights = Rights::EMPTY;
    rights.0[0] = Some(Right { fd, socket: None });
    unix.send_with_rights(
        source,
        b"abc",
        None,
        SendOptions {
            credentials: Credentials::root(1),
            rights,
            arrival: Timespec::default(),
            nonblock: false,
        },
    )
    .unwrap();
    unix.send(source, b"def", None, Credentials::root(1))
        .unwrap();
    let mut out = [0; 6];
    for _ in 0..2 {
        let peeked = unix.receive(dest, &mut out, true, true).unwrap();
        assert_eq!(peeked.rights, rights);
        assert_eq!(peeked.copied, 3);
        assert_eq!(unix.released_fd(), None);
    }
    let ordinary = unix.receive(dest, &mut out[..1], false, false).unwrap();
    assert_eq!(ordinary.rights, Rights::EMPTY);
    assert_eq!(unix.released_fd(), Some(fd));
    assert_eq!(unix.released_fd(), None);
    let rest = unix.receive(dest, &mut out, false, true).unwrap();
    assert_eq!(&out[..rest.copied], b"bcdef");
    assert_eq!(rest.rights, Rights::EMPTY);
}

#[test]
fn queued_unix_socket_edges_reject_cycles_and_release_on_close() {
    use keruba_linux::fd::{Fds, FileLimit, Files, Target};
    let mut arena = [[0; BUFFER]; SOCKETS];
    let mut unix = Unix::new(&mut arena);
    let cred = Credentials::root(1);
    // Exercise the upper end of the graph, including ownership edges
    // above bit 63 on Server.
    for _ in 0..SOCKETS - 4 {
        unix.open(Kind::Datagram).unwrap();
    }
    let (left, left_sender) = unix.pair(Kind::Seqpacket, cred).unwrap();
    assert_eq!(left, SOCKETS - 4);
    let (right, right_sender) = unix.pair(Kind::Seqpacket, cred).unwrap();
    let mut files = Files::new();
    let mut descriptors = Fds::new();
    let left_fd = files
        .install(
            &mut descriptors,
            FileLimit::INITIAL,
            Target::Socket(left),
            2,
            false,
        )
        .unwrap();
    let right_fd = files
        .install(
            &mut descriptors,
            FileLimit::INITIAL,
            Target::Socket(right),
            2,
            false,
        )
        .unwrap();
    let (left_fd, _) = files.hold_passed(&descriptors, left_fd).unwrap();
    let (right_fd, _) = files.hold_passed(&descriptors, right_fd).unwrap();
    let (mut left_rights, mut right_rights) = (Rights::EMPTY, Rights::EMPTY);
    left_rights.0[0] = Some(Right {
        fd: left_fd,
        socket: Some(left),
    });
    right_rights.0[0] = Some(Right {
        fd: right_fd,
        socket: Some(right),
    });
    assert_eq!(
        unix.send_with_rights(
            left_sender,
            b"self",
            None,
            SendOptions {
                credentials: cred,
                rights: left_rights,
                arrival: Timespec::default(),
                nonblock: false
            }
        ),
        Err(40)
    );
    assert_eq!(
        unix.send_with_rights(
            left_sender,
            b"first",
            None,
            SendOptions {
                credentials: cred,
                rights: right_rights,
                arrival: Timespec::default(),
                nonblock: false
            }
        ),
        Ok(5)
    );
    assert_eq!(
        unix.send_with_rights(
            right_sender,
            b"cycle",
            None,
            SendOptions {
                credentials: cred,
                rights: left_rights,
                arrival: Timespec::default(),
                nonblock: false
            }
        ),
        Err(40)
    );
    assert_eq!(unix.released_fd(), None);
    unix.close(left);
    assert_eq!(unix.released_fd(), Some(right_fd));
    assert_eq!(unix.released_fd(), None);
}

#[test]
fn datagram_timestamps_survive_peek_and_follow_the_receiving_socket() {
    let mut buffers = [[0; BUFFER]; SOCKETS];
    let mut unix = Unix::new(&mut buffers);
    let cred = Credentials::root(3);
    let (a, b) = unix.pair(Kind::Datagram, cred).unwrap();
    unix.set_opt(b, 1, 16, 1).unwrap();
    let mut buf = [0; 8];
    for (i, option) in [29, 35, 63, 64].into_iter().enumerate() {
        let time = Timespec {
            sec: 12 + i as i64,
            nsec: 123_456_789,
        };
        unix.set_opt(b, 1, option, 1).unwrap();
        assert_eq!(unix.get_opt(b, 1, option), Ok(1));
        assert_eq!(unix.get_opt(a, 1, option), Ok(0));
        unix.send_with_rights(
            a,
            b"time",
            None,
            SendOptions {
                credentials: cred,
                rights: Rights::EMPTY,
                arrival: time,
                nonblock: false,
            },
        )
        .unwrap();
        let peeked = unix.receive(b, &mut buf, true, true).unwrap();
        assert_eq!(peeked.timestamp, Some((option, time)));
        assert_eq!(peeked.credentials, Some(cred));
        assert_eq!(unix.receive(b, &mut buf, false, true), Ok(peeked));
    }
    assert_eq!(unix.get_opt(b, 1, 63), Ok(0));
    unix.set_opt(b, 1, 64, 0).unwrap();
    unix.send(a, b"", None, cred).unwrap();
    assert_eq!(
        unix.receive(b, &mut buf, false, true).unwrap().timestamp,
        None
    );
}

#[test]
fn blocking_stream_waits_before_publishing_a_prefix_but_nonblocking_makes_progress() {
    let mut buffers = [[0; BUFFER]; SOCKETS];
    let mut unix = Unix::new(&mut buffers);
    let credentials = Credentials::root(1);
    let (a, b) = unix.pair(Kind::Stream, credentials).unwrap();
    let data: [u8; BUFFER] = core::array::from_fn(|i| (i % 251) as u8);
    let mut out = [0; BUFFER];
    assert_eq!(unix.send(a, b"pending", None, credentials), Ok(7));
    assert_eq!(unix.send(a, &data, None, credentials), Err(AGAIN));
    assert_eq!(unix.receive(b, &mut out, false, false).unwrap().copied, 7);
    assert_eq!(&out[..7], b"pending");
    assert_eq!(unix.send(a, &data, None, credentials), Ok(BUFFER));
    let mut first = [0; 97];
    assert_eq!(
        unix.receive(b, &mut first, false, false).unwrap().copied,
        first.len()
    );
    assert_eq!(first, data[..first.len()]);
    let options = SendOptions {
        credentials,
        rights: Rights::EMPTY,
        arrival: Timespec::default(),
        nonblock: true,
    };
    assert_eq!(unix.send_with_rights(a, &data, None, options), Ok(97));
    assert_eq!(
        unix.receive(b, &mut out, false, false).unwrap().copied,
        BUFFER
    );
    assert_eq!(out[..BUFFER - 97], data[97..]);
    assert_eq!(out[BUFFER - 97..], data[..97]);

    // SO_RCVBUF smaller than the transfer must not cause a permanent retry.
    unix.set_opt(b, 1, 8, 1024).unwrap();
    assert_eq!(unix.send(a, &data, None, credentials), Ok(2048));
    assert_eq!(
        unix.receive(b, &mut out, false, false).unwrap().copied,
        2048
    );
    assert_eq!(out[..2048], data[..2048]);
}

#[test]
fn blocked_stream_retry_leaves_bytes_and_records_unmodified() {
    use keruba_linux::fd::{Fds, FileLimit, Files, Target};
    let mut queue = Queue::EMPTY;
    let mut buffer = [0xa5; BUFFER];
    let mut files = Files::new();
    let mut descriptors = Fds::new();
    let fd = files
        .install(
            &mut descriptors,
            FileLimit::INITIAL,
            Target::Console,
            2,
            false,
        )
        .unwrap();
    let (fd, _) = files.hold_passed(&descriptors, fd).unwrap();
    let mut carrying = Record::EMPTY;
    carrying.rights.0[0] = Some(Right { fd, socket: None });

    assert_eq!(
        queue.send(&mut buffer, b"abcd", Record::EMPTY, false, 8, false),
        Ok(4)
    );
    let before = buffer;
    assert_eq!(
        queue.send(&mut buffer, b"efghi", carrying, false, 8, false),
        Err(AGAIN)
    );
    assert_eq!(buffer, before);
    assert_eq!(
        (queue.head, queue.bytes, queue.first, queue.count),
        (0, 4, 0, 1)
    );
    assert_eq!(queue.front().unwrap().size, 4);
    assert!(
        queue
            .records
            .iter()
            .all(|record| record.rights == Rights::EMPTY)
    );

    let mut out = [0; 8];
    assert_eq!(
        queue
            .receive(&buffer, &mut out[..2], false, false, false)
            .unwrap()
            .copied,
        2
    );
    assert_eq!(&out[..2], b"ab");
    assert_eq!(
        queue.send(&mut buffer, b"efghi", carrying, false, 8, false),
        Ok(5)
    );
    let original = queue
        .receive(&buffer, &mut out, false, false, false)
        .unwrap();
    assert_eq!(&out[..original.copied], b"cd");
    assert_eq!(original.rights, Rights::EMPTY);
    let retried = queue
        .receive(&buffer, &mut out, false, false, false)
        .unwrap();
    assert_eq!(&out[..retried.copied], b"efghi");
    assert_eq!(retried.rights, carrying.rights);
    assert_eq!((queue.bytes, queue.count), (0, 0));
}

#[test]
fn packet_sends_preserve_boundaries_when_bytes_or_records_run_out() {
    let mut queue = Queue::EMPTY;
    let mut buffer = [0; BUFFER];

    assert_eq!(
        queue.send(&mut buffer, b"abc", Record::EMPTY, true, 5, true),
        Ok(3)
    );
    assert_eq!(
        queue.send(&mut buffer, b"def", Record::EMPTY, true, 5, true),
        Err(AGAIN)
    );
    assert_eq!(
        queue.send(&mut buffer, b"abcdef", Record::EMPTY, true, 5, true),
        Err(TOO_LARGE)
    );
    // The receive buffer was shrunk below the queued depth.
    assert_eq!(
        queue.send(&mut buffer, b"a", Record::EMPTY, true, 2, false),
        Err(AGAIN)
    );
    assert_eq!(
        queue.send(&mut buffer, b"", Record::EMPTY, true, 2, false),
        Ok(0)
    );
    assert_eq!((queue.bytes, queue.count), (3, 2));

    let mut out = [0; 5];
    let first = queue
        .receive(&buffer, &mut out, true, false, false)
        .unwrap();
    assert_eq!(&out[..first.copied], b"abc");
    let empty = queue
        .receive(&buffer, &mut out, true, false, false)
        .unwrap();
    assert_eq!((empty.copied, empty.size), (0, 0));
    for _ in 0..RECORDS {
        assert_eq!(
            queue.send(&mut buffer, b"", Record::EMPTY, true, 2, false),
            Ok(0)
        );
    }
    assert_eq!(
        queue.send(&mut buffer, b"", Record::EMPTY, true, 2, false),
        Err(AGAIN)
    );
    assert_eq!(
        queue.send(&mut buffer, b"", Record::EMPTY, false, 2, false),
        Ok(0)
    );
    assert_eq!((queue.bytes, queue.count), (0, RECORDS));
}

#[test]
fn send_span_wraps_without_overflow_at_machine_word_limits() {
    let request = SendRequest {
        buffer: usize::MAX,
        head: usize::MAX - 3,
        queued: 1,
        capacity: usize::MAX,
        length: 7,
        packet: false,
        nonblock: true,
        can_record: true,
    };
    let split = send_plan(request).unwrap().unwrap();
    assert_eq!(
        (split.tail, split.first, split.size, split.next_queued),
        (usize::MAX - 2, 2, 7, 8)
    );

    let wrapped = send_plan(SendRequest {
        queued: 6,
        ..request
    })
    .unwrap()
    .unwrap();
    assert_eq!(
        (
            wrapped.tail,
            wrapped.first,
            wrapped.size,
            wrapped.next_queued
        ),
        (3, 7, 7, 13)
    );
}
