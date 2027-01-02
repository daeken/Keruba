use super::*;
use std::{format, string::String, vec, vec::Vec};

// These literal ioctl numbers exercise the public LP64 envelopes independently
// of the dispatcher's command constructors.
const SETUP: u32 = 0x405c_5503;
const CREATE: u32 = 0x5501;
const DESTROY: u32 = 0x5502;
const EVBIT: u32 = 0x4004_5564;
const KEYBIT: u32 = 0x4004_5565;
const RELBIT: u32 = 0x4004_5566;
const LEDBIT: u32 = 0x4004_5569;
const PROPBIT: u32 = 0x4004_556e;
const GET_NAME: u32 = 0x8100_4506;
const GET_SYSNAME: u32 = 0x8100_552c;
const GRAB: u32 = 0x4004_4590;
const REVOKE: u32 = 0x4004_4591;
const CLOCK: u32 = 0x4004_45a0;
const MONO: u64 = 2_345_678_999;
const REAL: u64 = 1_703_456_789_123_456_000;

fn scalar(h: &mut Hub, fd: usize, req: u32, arg: usize) -> Result<usize, i32> {
    h.ioctl(fd, req, arg, &mut [])
}

fn setup(h: &mut Hub, fd: usize, name: &[u8]) {
    let mut data = [0; 92];
    data[..8].copy_from_slice(&[6, 0, 0x34, 0x12, 0x78, 0x56, 1, 0]);
    data[8..8 + name.len()].copy_from_slice(name);
    assert_eq!(h.ioctl(fd, SETUP, 0, &mut data), Ok(0));
}

fn keyboard(h: &mut Hub, c: usize) -> usize {
    h.open_control(c).unwrap();
    for (req, bit) in [
        (EVBIT, 1),
        (EVBIT, 17),
        (KEYBIT, 30),
        (KEYBIT, 767),
        (LEDBIT, 1),
    ] {
        scalar(h, c, req, bit).unwrap();
    }
    setup(h, c, b"desk keyboard");
    scalar(h, c, CREATE, 0).unwrap();
    h.index(c).unwrap()
}

fn pointer(h: &mut Hub, c: usize) -> usize {
    h.open_control(c).unwrap();
    setup(h, c, b"desk pointer");
    for (req, bit) in [
        (EVBIT, 1),
        (EVBIT, 2),
        (KEYBIT, 272),
        (RELBIT, 0),
        (RELBIT, 1),
        (PROPBIT, 0),
    ] {
        scalar(h, c, req, bit).unwrap();
    }
    scalar(h, c, CREATE, 0).unwrap();
    h.index(c).unwrap()
}

fn record(kind: u16, code: u16, val: i32) -> [u8; 24] {
    let mut raw = [0x77; 24]; // injection timeval never becomes a kernel timestamp
    raw[16..18].copy_from_slice(&kind.to_ne_bytes());
    raw[18..20].copy_from_slice(&code.to_ne_bytes());
    raw[20..24].copy_from_slice(&val.to_ne_bytes());
    raw
}

fn send(h: &mut Hub, fd: usize, fields: &[(u16, u16, i32)]) {
    let bytes: Vec<_> = fields
        .iter()
        .flat_map(|&(a, b, c)| record(a, b, c))
        .collect();
    assert_eq!(h.write(fd, &bytes, MONO, REAL), Ok(bytes.len()));
}

fn read(h: &mut Hub, fd: usize, count: usize) -> Vec<(i64, i64, u16, u16, i32)> {
    let mut buf = vec![0; count * 24];
    let n = h.peek(fd, &mut buf).unwrap();
    let mut same = vec![0; n];
    assert_eq!(h.peek(fd, &mut same), Ok(n));
    assert_eq!(same, &buf[..n]);
    h.consume(fd, n).unwrap();
    buf[..n]
        .chunks_exact(24)
        .map(|e| {
            let v = Value::parse(e);
            (
                i64::from_ne_bytes(e[..8].try_into().unwrap()),
                i64::from_ne_bytes(e[8..16].try_into().unwrap()),
                v.kind,
                v.code,
                v.value,
            )
        })
        .collect()
}

#[test]
fn ids_capabilities_and_strings_match_ioctl_and_sysfs_formats() {
    let mut h = Hub::new();
    let ki = keyboard(&mut h, 11);
    let pi = pointer(&mut h, 12);
    assert_ne!(ki, pi);
    let m = h.metadata(ki).unwrap();
    assert_eq!(m.name(), b"desk keyboard");
    assert_eq!(m.id, [6, 0x1234, 0x5678, 1]);
    let mut cap = String::new();
    m.write_bitmap(Bitmap::Codes(EV_KEY), &mut cap).unwrap();
    assert_eq!(
        cap,
        format!("8000000000000000{} 40000000\n", " 0".repeat(10))
    );
    cap.clear();
    h.metadata(pi)
        .unwrap()
        .write_bitmap(Bitmap::Codes(3), &mut cap)
        .unwrap();
    assert_eq!(cap, "0\n");
    h.open_event(100, ki).unwrap();
    let mut out = [0xaa; 100];
    assert_eq!(h.ioctl(100, 0x8008_4502, 0, &mut out), Ok(0));
    assert_eq!(&out[..8], &[6, 0, 0x34, 0x12, 0x78, 0x56, 1, 0]);
    assert_eq!(h.ioctl(100, 0x8004_4501, 0, &mut out), Ok(0));
    assert_eq!(u32::from_ne_bytes(out[..4].try_into().unwrap()), 0x10001);
    let layout = h.ioctl_layout(100, GET_NAME).unwrap();
    let n = h.ioctl(100, GET_NAME, 0, &mut out).unwrap();
    assert_eq!(&out[..layout.copyout(n)], b"desk keyboard\0");
    assert_eq!(h.ioctl(100, 0x8004_4506, 0, &mut out), Ok(4));
    assert_eq!(&out[..4], b"desk");
    assert_eq!(h.ioctl(11, GET_SYSNAME, 0, &mut out), Ok(7));
    assert_eq!(&out[..7], b"input0\0");
    assert_eq!(h.ioctl(11, 0x8004_552d, 0, &mut out), Ok(0));
    assert_eq!(&out[..4], &5u32.to_ne_bytes());
    assert_eq!(h.ioctl(100, 0xbfff_4521, 0, &mut out), Ok(96));
    assert_eq!(out[3], 0x40);
    assert_eq!(out[95], 0x80);
    assert_eq!(h.ioctl_layout(100, 0x8008_4520).unwrap().output, 8);
    assert_eq!(h.ioctl(100, 0x8008_4520, 0, &mut out), Ok(8));
    assert_eq!(
        u64::from_ne_bytes(out[..8].try_into().unwrap()),
        1 | (1 << 1) | (1 << 17)
    );
    assert_eq!(h.ioctl(100, 0x8004_4507, 0, &mut out), Err(2));
    assert_eq!(h.ioctl(100, 0x8010_4535, 0, &mut out), Ok(16));
    assert_eq!(&out[..16], &[0; 16]);
}

#[test]
fn packet_boundaries_separate_devices_and_independent_ofds() {
    let mut h = Hub::new();
    let k = keyboard(&mut h, 1);
    let p = pointer(&mut h, 2);
    for (fd, idx) in [(10, k), (11, k), (12, p)] {
        h.open_event(fd, idx).unwrap();
    }
    h.ioctl(11, CLOCK, 0, &mut 1i32.to_ne_bytes()).unwrap();
    send(
        &mut h,
        1,
        &[(EV_KEY, 30, 1), (EV_KEY, 30, 1), (EV_KEY, 32, 1)],
    );
    assert_eq!(h.poll(10) & IN, 0);
    assert_eq!(h.peek(10, &mut [0; 24]), Err(EAGAIN));
    send(&mut h, 1, &[(EV_SYN, 0, 0)]);
    assert_eq!(h.poll(10) & IN, IN);
    assert_eq!(h.poll(12) & IN, 0);
    assert_eq!(read(&mut h, 10, 1), [(1_703_456_789, 123456, 1, 30, 1)]);
    assert_eq!(h.consume(10, 25), Err(EINVAL));
    assert_eq!(read(&mut h, 10, 2), [(1_703_456_789, 123456, 0, 0, 0)]);
    assert_eq!(
        read(&mut h, 11, 2),
        [(2, 345678, 1, 30, 1), (2, 345678, 0, 0, 0)]
    );
    let mut keys = [0; 96];
    h.ioctl(10, 0x8060_4518, 0, &mut keys).unwrap();
    assert_eq!(keys[3], 0x40);
    send(&mut h, 1, &[(EV_KEY, 30, 0), (EV_SYN, 0, 0)]);
    h.ioctl(10, 0x8060_4518, 0, &mut keys).unwrap();
    assert_eq!(keys[3], 0);
    send(
        &mut h,
        2,
        &[
            (EV_REL, 0, -3),
            (EV_REL, 1, 0),
            (EV_KEY, 272, 1),
            (EV_SYN, 0, 0),
        ],
    );
    let p = read(&mut h, 12, 4);
    assert_eq!(
        p.iter().map(|p| (p.2, p.3, p.4)).collect::<Vec<_>>(),
        [(2, 0, -3), (1, 272, 1), (0, 0, 0)]
    );
}

#[test]
fn output_led_and_grab_release_on_revoke_and_close() {
    let mut h = Hub::new();
    let k = keyboard(&mut h, 7);
    for fd in [8, 9] {
        h.open_event(fd, k).unwrap();
    }
    assert_eq!(scalar(&mut h, 8, GRAB, 1), Ok(0));
    assert_eq!(scalar(&mut h, 9, GRAB, 1), Err(EBUSY));
    send(&mut h, 8, &[(EV_LED, 1, 1), (EV_SYN, 0, 0)]);
    assert_eq!(read(&mut h, 7, 2), [(2, 345678, EV_LED, 1, 1)]);
    assert_eq!(h.poll(9) & IN, 0);
    assert_eq!(read(&mut h, 8, 3).len(), 2);
    let mut leds = [0; 8];
    assert_eq!(h.ioctl(9, 0x8008_4519, 0, &mut leds), Ok(8));
    assert_eq!(leds[0], 2);
    assert_eq!(scalar(&mut h, 8, REVOKE, 1), Err(EINVAL));
    assert_eq!(scalar(&mut h, 8, REVOKE, 0), Ok(0));
    assert!(h.contains(8) && !h.is_control(8));
    assert_eq!(h.poll(8), DEAD);
    assert_eq!(h.peek(8, &mut [0; 24]), Err(ENODEV));
    assert_eq!(h.write(8, &record(1, 30, 1), 0, 0), Err(ENODEV));
    assert_eq!(h.ioctl_layout(8, 0x8004_4501), Err(ENODEV));
    assert_eq!(scalar(&mut h, 9, GRAB, 1), Ok(0));
    h.close(9);
    h.open_event(10, k).unwrap();
    assert_eq!(scalar(&mut h, 10, GRAB, 1), Ok(0));
}

#[test]
fn overflow_is_local_and_reports_a_complete_resync_boundary() {
    let mut h = Hub::new();
    let p = pointer(&mut h, 1);
    for fd in [2, 3] {
        h.open_event(fd, p).unwrap();
    }
    for _ in 0..=QUEUE / 2 {
        send(&mut h, 1, &[(2, 0, 1), (0, 0, 0)]);
        assert_eq!(read(&mut h, 2, 2).len(), 2);
    }
    let events = read(&mut h, 3, QUEUE);
    assert_eq!(
        events.iter().map(|e| (e.2, e.3)).collect::<Vec<_>>(),
        [(0, SYN_DROPPED), (0, SYN_REPORT)]
    );
    for _ in 0..QUEUE {
        send(&mut h, 1, &[(2, 0, -1)]);
    }
    send(&mut h, 1, &[(1, 272, 1), (0, 0, 0)]);
    assert_eq!(read(&mut h, 2, 2)[0].3, SYN_DROPPED);
    let mut state = [0; 96];
    h.ioctl(2, 0x8060_4518, 0, &mut state).unwrap();
    assert_eq!(state[272 / 8] & 1, 1);
}

#[test]
fn node_rollback_removal_and_minor_reuse_preserve_open_fd_identity() {
    let mut h = Hub::new();
    let k = keyboard(&mut h, 1);
    let serial = h.metadata(k).unwrap().input_number;
    h.open_event(10, k).unwrap();
    h.undo_create(1);
    assert_eq!(h.index(1), None);
    assert_eq!(h.poll(10), DEAD);
    assert_eq!(h.open_event(11, k), Err(ENODEV));
    scalar(&mut h, 1, CREATE, 0).unwrap(); // preserved setup
    assert_eq!(h.index(1), Some(k));
    assert!(h.metadata(k).unwrap().input_number > serial);
    h.open_event(11, k).unwrap();
    send(&mut h, 1, &[(1, 30, 1), (0, 0, 0)]);
    assert_eq!(h.poll(10), DEAD);
    assert_eq!(read(&mut h, 11, 2).len(), 2);
    assert_eq!(scalar(&mut h, 1, DESTROY, 0), Ok(0));
    assert_eq!(scalar(&mut h, 1, CREATE, 0), Err(EINVAL)); // fresh setup after destroy
    assert_eq!(h.poll(11), DEAD);
    setup(&mut h, 1, b"other");
    scalar(&mut h, 1, CREATE, 0).unwrap();
    h.open_event(12, k).unwrap();
    h.close(1);
    assert_eq!(h.poll(12), DEAD);
    assert!(!h.contains(1));
}

#[test]
fn ioctl_staging_and_invalid_caps_leave_live_setup_intact() {
    let mut h = Hub::new();
    h.open_control(1).unwrap();
    assert_eq!(h.ioctl_layout(1, SETUP).unwrap().input, 92);
    assert_eq!(h.ioctl(1, SETUP, 0, &mut [0; 91]), Err(14));
    for (cmd, value) in [
        (KEYBIT, 768),
        (RELBIT, 16),
        (LEDBIT, 16),
        (PROPBIT, 32),
        (EVBIT, 3),
    ] {
        assert_eq!(scalar(&mut h, 1, cmd, value), Err(EINVAL));
    }
    setup(&mut h, 1, b"caps");
    scalar(&mut h, 1, KEYBIT, 30).unwrap(); // EV_KEY was never enabled
    scalar(&mut h, 1, CREATE, 0).unwrap();
    assert_eq!(scalar(&mut h, 1, KEYBIT, 42), Err(EINVAL));
    assert_eq!(h.metadata(0).unwrap().bitmap(Bitmap::Codes(1)), &[0; 12]);
    h.open_event(2, 0).unwrap();
    let layout = h.ioctl_layout(2, 0x8004_4501).unwrap();
    assert_eq!((layout.input, layout.output, layout.copyout(0)), (0, 4, 4));
    assert_eq!(h.ioctl_layout(2, GRAB).unwrap().input, 0);
    assert_eq!(h.ioctl_layout(2, CLOCK).unwrap().input, 4);
    assert_eq!(h.ioctl(2, CLOCK, 0, &mut 13i32.to_ne_bytes()), Err(EINVAL));
    assert_eq!(h.peek(2, &mut [0; 23]), Err(EINVAL));
    assert_eq!(h.write(1, &[0; 23], 0, 0), Err(EINVAL));
}

#[test]
fn clocks_change_at_resync_boundaries_and_minor_capacity_is_recoverable() {
    let mut h = Hub::new();
    for i in 0..MAX_DEVICES {
        assert_eq!(pointer(&mut h, i), i);
    }
    h.open_control(99).unwrap();
    setup(&mut h, 99, b"retry");
    assert_eq!(scalar(&mut h, 99, CREATE, 0), Err(28));
    h.open_event(100, 0).unwrap();
    send(&mut h, 0, &[(2, 0, 1), (0, 0, 0)]);
    h.ioctl(100, CLOCK, 0, &mut 7i32.to_ne_bytes()).unwrap();
    assert_eq!(
        read(&mut h, 100, 2),
        [
            (2, 345678, 0, SYN_DROPPED, 0),
            (2, 345678, 0, SYN_REPORT, 0)
        ]
    );
    h.close(0);
    scalar(&mut h, 99, CREATE, 0).unwrap();
    assert_eq!(h.index(99), Some(0));
    assert_eq!(h.poll(100), DEAD);
}
