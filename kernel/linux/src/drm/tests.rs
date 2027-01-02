use super::*;
use crate::{
    fd::{Fds, FileLimit, Files},
    layout::PAGE,
    vfs::{OpenOptions, ROOT},
};
use std::{cell::RefCell, rc::Rc};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Step {
    Read(Node),
    Present([u8; 4]),
    Clock,
    Blank,
    Restore,
}

#[derive(Default)]
struct DisplayLog {
    steps: Vec<Step>,
    fail_next: bool,
    vblank: Option<vblank::Sample>,
}

struct Display(Rc<RefCell<DisplayLog>>);

impl Scanout for Display {
    fn vblank(&self) -> Result<vblank::Sample> {
        self.0.borrow().vblank.ok_or(95)
    }

    fn present(&mut self, read: &mut ReadFrame<'_>, _gamma: &Gamma) -> Result<()> {
        let mut first = [FramePage([0; PAGE])];
        read(&mut first)?;
        let pixel = first[0].0[..4].try_into().unwrap();
        let mut log = self.0.borrow_mut();
        log.steps.push(Step::Present(pixel));
        if core::mem::take(&mut log.fail_next) {
            return Err(5);
        }
        Ok(())
    }

    fn restore(&mut self) {
        self.0.borrow_mut().steps.push(Step::Restore);
    }

    fn blank(&mut self) {
        self.0.borrow_mut().steps.push(Step::Blank);
    }
}

fn fixture(ram: &mut [u8]) -> (Vfs<'_>, Node, Device, Rc<RefCell<DisplayLog>>) {
    let mut fs = Vfs::new(ram);
    fs.mkdir(ROOT, b"dev", 0o755, 0).unwrap();
    let node = fs.install_drm().unwrap();
    let log = Rc::new(RefCell::new(DisplayLog::default()));
    let card = Device::new(node, Box::new(Display(Rc::clone(&log))));
    (fs, node, card, log)
}

fn action(card: &mut Device, fs: &mut Vfs<'_>, action: Action, data: &mut [u8]) -> Result<()> {
    card.apply(
        fs,
        action,
        data,
        |_, _, _| panic!("unexpected framebuffer snapshot"),
        || panic!("unexpected event timestamp"),
    )
}

fn read_backing(fs: &Vfs<'_>, node: Node, out: &mut [FramePage]) -> Result<()> {
    let view = fs.file_view(node)?;
    snapshot_pages(&view, out, core::iter::empty(), |_, _| unreachable!())
}

fn word(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}

fn wide(bytes: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes(bytes[offset..offset + 8].try_into().unwrap())
}

struct Frame {
    handle: u32,
    id: u32,
    cookie: u64,
    node: Node,
}

fn framebuffer(card: &mut Device, fs: &mut Vfs<'_>) -> Frame {
    let mut data = [0; abi::MAX];
    action(
        card,
        fs,
        Action::CreateDumb {
            width: abi::WIDTH,
            height: abi::HEIGHT,
            bpp: 32,
        },
        &mut data,
    )
    .unwrap();
    let handle = word(&data, 16);
    assert_eq!(
        (word(&data, 20), wide(&data, 24)),
        (7680, FRAME_BYTES as u64)
    );
    action(card, fs, Action::MapDumb { handle }, &mut data).unwrap();
    let cookie = wide(&data, 8);
    let (node, offset) = card.mapping(cookie, FRAME_BYTES).unwrap();
    assert_eq!(offset, 0);
    action(
        card,
        fs,
        Action::AddFb {
            width: abi::WIDTH,
            height: abi::HEIGHT,
            pitch: 7680,
            format: abi::XRGB8888,
            handle,
        },
        &mut data,
    )
    .unwrap();
    Frame {
        handle,
        id: word(&data, 0),
        cookie,
        node,
    }
}

#[test]
fn flip_reads_then_presents_and_keeps_the_event_until_consumed() {
    let mut ram = vec![0; FRAME_BYTES + PAGE];
    let (mut fs, _, mut card, log) = fixture(&mut ram);
    card.open(0, 2).unwrap();
    let frame = framebuffer(&mut card, &mut fs);
    let pixel = [0x12, 0x34, 0x56, 0x78];
    let cookie = 0x0102_0304_0506_0708;
    let presentation = [Step::Read(frame.node), Step::Present(pixel)];
    assert_eq!(card.event(), None);
    card.apply(
        &mut fs,
        Action::PageFlip {
            fb: frame.id,
            event: Some(cookie),
        },
        &mut [],
        |fs, node, out| {
            log.borrow_mut().steps.push(Step::Read(node));
            read_backing(fs, node, out)?;
            out[0].0[..4].copy_from_slice(&pixel);
            Ok(())
        },
        || {
            let mut log = log.borrow_mut();
            assert_eq!(log.steps, presentation);
            log.steps.push(Step::Clock);
            2_123_456_789
        },
    )
    .unwrap();

    let event = card.event().unwrap();
    assert_eq!((word(&event, 0), word(&event, 4)), (2, 32));
    assert_eq!(wide(&event, 8), cookie);
    assert_eq!((word(&event, 16), word(&event, 20)), (2, 123_456));
    assert_eq!((word(&event, 24), word(&event, 28)), (1, abi::CRTC_ID));
    assert_eq!(card.event(), Some(event));
    assert_eq!(
        action(
            &mut card,
            &mut fs,
            Action::PageFlip {
                fb: frame.id,
                event: Some(cookie + 1)
            },
            &mut [],
        ),
        Err(EBUSY)
    );
    assert_eq!(
        log.borrow().steps,
        [presentation[0], presentation[1], Step::Clock]
    );
    assert_eq!(card.event(), Some(event));
    card.consume();
    assert_eq!(card.event(), None);

    card.apply(
        &mut fs,
        Action::PageFlip {
            fb: frame.id,
            event: Some(cookie + 1),
        },
        &mut [],
        |fs, node, out| {
            assert_eq!(node, frame.node);
            read_backing(fs, node, out)
        },
        || 3_000_000_000,
    )
    .unwrap();
    let event = card.event().unwrap();
    assert_eq!((wide(&event, 8), word(&event, 24)), (cookie + 1, 2));
    card.release(0, &mut fs).unwrap();
    fs.assert_drained();
}

#[test]
fn flip_and_immediate_vblank_query_share_the_head_clock_across_wrap() {
    let mut ram = vec![0; FRAME_BYTES + PAGE];
    let (mut fs, _, mut card, log) = fixture(&mut ram);
    card.open(0, 2).unwrap();
    let frame = framebuffer(&mut card, &mut fs);
    let edge = |sequence, ns| log.borrow_mut().vblank = Some(vblank::Sample { sequence, ns });
    edge(u32::MAX, 2_140_000_000);
    let flip = Action::PageFlip {
        fb: frame.id,
        event: Some(0xabcd),
    };
    card.apply(&mut fs, flip, &mut [], read_backing, || 2_151_123_456)
        .unwrap();
    assert_eq!(card.poll_event(), Ok(None));
    assert_eq!(
        card.apply(&mut fs, flip, &mut [], read_backing, || unreachable!()),
        Err(EBUSY)
    );
    edge(0, 2_156_789_123);
    card.service(2_156_789_300);
    let event = card.event().unwrap();
    assert_eq!(event, abi::flip_event(0xabcd, 0, 2_156_789_123));
    let mut query = [0u8; 24];
    query[0] = 1;
    assert_eq!(card.wait_vblank(&mut query, None, 2_157_000_000), Ok(None));
    assert_eq!(word(&query, 4), word(&event, 24));
    assert_eq!(wide(&query, 8), u64::from(word(&event, 16)));
    assert_eq!(wide(&query, 16), u64::from(word(&event, 20)));
    edge(1, 2_173_456_789);
    assert_eq!(card.event(), Some(event));
    card.consume();
    assert_eq!(card.event(), None);
    card.release(0, &mut fs).unwrap();
    fs.assert_drained();
}

#[test]
fn a_failed_present_preserves_the_active_frame_and_sequence() {
    let mut ram = vec![0; 2 * FRAME_BYTES + PAGE];
    let (mut fs, _, mut card, log) = fixture(&mut ram);
    card.open(0, 2).unwrap();
    let first = framebuffer(&mut card, &mut fs);
    let second = framebuffer(&mut card, &mut fs);
    card.apply(
        &mut fs,
        Action::SetCrtc { fb: Some(first.id) },
        &mut [],
        |fs, node, out| {
            assert_eq!(node, first.node);
            read_backing(fs, node, out)
        },
        || panic!("SETCRTC has no event"),
    )
    .unwrap();
    let mut ids = [0; FB_SLOTS];
    assert_eq!(card.state(&mut ids).active_fb, first.id);

    assert_eq!(
        card.apply(
            &mut fs,
            Action::PageFlip {
                fb: second.id,
                event: Some(20)
            },
            &mut [],
            |_, node, _| {
                assert_eq!(node, second.node);
                Err(EIO)
            },
            || panic!("failed snapshot has no completion timestamp"),
        ),
        Err(EIO)
    );
    assert_eq!(card.state(&mut ids).active_fb, first.id);
    assert_eq!(card.sequence(), 0);
    assert_eq!(card.event(), None);

    log.borrow_mut().fail_next = true;
    assert_eq!(
        card.apply(
            &mut fs,
            Action::PageFlip {
                fb: second.id,
                event: Some(21)
            },
            &mut [],
            |fs, node, out| {
                assert_eq!(node, second.node);
                log.borrow_mut().steps.push(Step::Read(node));
                read_backing(fs, node, out)
            },
            || panic!("failed present has no completion timestamp"),
        ),
        Err(5)
    );
    assert_eq!(card.state(&mut ids).active_fb, first.id);
    assert!(card.state(&mut ids).enabled);
    assert_eq!(card.event(), None);
    assert_eq!(
        log.borrow().steps,
        [
            Step::Present([0; 4]),
            Step::Read(second.node),
            Step::Present([0; 4])
        ],
    );

    card.apply(
        &mut fs,
        Action::PageFlip {
            fb: second.id,
            event: Some(22),
        },
        &mut [],
        read_backing,
        || 1,
    )
    .unwrap();
    let event = card.event().unwrap();
    assert_eq!((wide(&event, 8), word(&event, 24)), (22, 1));
    assert_eq!(card.state(&mut ids).active_fb, second.id);
    card.release(0, &mut fs).unwrap();
    fs.assert_drained();
}

#[test]
fn master_controls_blank_and_restore_and_removed_ids_stay_stale() {
    let mut ram = vec![0; FRAME_BYTES + PAGE];
    let (mut fs, _, mut card, log) = fixture(&mut ram);
    assert_eq!(
        action(&mut card, &mut fs, Action::SetMaster, &mut []),
        Err(EACCES)
    );
    assert_eq!(card.open(2, 0), Err(EACCES));
    card.open(2, 2).unwrap();
    assert_eq!(card.open(3, 2), Err(EBUSY));

    let mut ids = [0; FB_SLOTS];
    assert_eq!(card.state(&mut ids), abi::State::BOOT);
    action(&mut card, &mut fs, Action::DropMaster, &mut []).unwrap();
    assert_eq!(
        action(&mut card, &mut fs, Action::DropMaster, &mut []),
        Err(22)
    );
    assert_eq!(
        action(&mut card, &mut fs, Action::SetCrtc { fb: None }, &mut []),
        Err(EACCES)
    );
    assert!(log.borrow().steps.is_empty());

    action(&mut card, &mut fs, Action::SetMaster, &mut []).unwrap();
    action(&mut card, &mut fs, Action::SetCrtc { fb: None }, &mut []).unwrap();
    let blank = card.state(&mut ids);
    assert!(!blank.enabled);
    assert_eq!(blank.active_fb, 0);
    for _ in 0..2 {
        action(
            &mut card,
            &mut fs,
            Action::SetCrtc {
                fb: Some(BOOT_FB_ID),
            },
            &mut [],
        )
        .unwrap();
    }
    assert_eq!(card.state(&mut ids), abi::State::BOOT);
    assert_eq!(log.borrow().steps, [Step::Blank, Step::Restore]);

    let frame = framebuffer(&mut card, &mut fs);
    card.apply(
        &mut fs,
        Action::SetCrtc { fb: Some(frame.id) },
        &mut [],
        read_backing,
        || panic!("SETCRTC has no event"),
    )
    .unwrap();
    action(
        &mut card,
        &mut fs,
        Action::RemoveFb { fb: frame.id },
        &mut [],
    )
    .unwrap();
    assert_eq!(card.state(&mut ids), abi::State::BOOT);
    assert_eq!(log.borrow().steps.last(), Some(&Step::Restore));
    assert_eq!(
        action(
            &mut card,
            &mut fs,
            Action::SetCrtc { fb: Some(frame.id) },
            &mut []
        ),
        Err(2)
    );
    assert!(card.mapping(frame.cookie, FRAME_BYTES).is_ok());
    action(
        &mut card,
        &mut fs,
        Action::DestroyDumb {
            handle: frame.handle,
        },
        &mut [],
    )
    .unwrap();
    assert_eq!(card.mapping(frame.cookie, FRAME_BYTES), Err(22));
    assert!(matches!(fs.stat(frame.node), Err(2)));
    card.release(2, &mut fs).unwrap();
    fs.assert_drained();
}

#[test]
fn only_the_final_shared_file_description_releases_the_drm_session() {
    let mut ram = vec![0; FRAME_BYTES + PAGE];
    let (mut fs, node, card, log) = fixture(&mut ram);
    let mut files = Files::new();
    files.drm = Some(card);
    let mut fds = Fds::new();
    let options = OpenOptions {
        read: true,
        write: true,
        ..OpenOptions::default()
    };
    let (opened, name) = fs.open_named(ROOT, b"/dev/dri/card0", options).unwrap();
    assert_eq!(opened, node);
    let fd = match name {
        Some(link) => files.install_file(&mut fds, FileLimit::INITIAL, &mut fs, link, 2, false),
        None => files.install(&mut fds, FileLimit::INITIAL, Target::File(node), 2, false),
    }
    .unwrap();
    let duplicate = files.dup(&mut fds, FileLimit::INITIAL, fd).unwrap();
    let mut child = files.fork(&fds).unwrap();
    let (queued, target) = files.hold_passed(&fds, fd).unwrap();
    assert_eq!(target, Target::File(node));

    let card = files.drm.as_mut().unwrap();
    let frame = framebuffer(card, &mut fs);
    card.apply(
        &mut fs,
        Action::PageFlip {
            fb: frame.id,
            event: Some(33),
        },
        &mut [],
        read_backing,
        || 1,
    )
    .unwrap();
    let event = card.event();
    assert!(event.is_some());
    fs.retain(frame.node).unwrap();

    for fd in [fd, duplicate] {
        files
            .close(&mut fds, fd, &mut fs, |_| panic!("unexpected socket close"))
            .unwrap();
    }
    files
        .close_all(&mut child, &mut fs, |_| panic!("unexpected socket close"))
        .unwrap();
    let card = files.drm.as_ref().unwrap();
    assert!(!card.idle());
    assert_eq!(card.event(), event);
    assert_eq!(card.mapping(frame.cookie, FRAME_BYTES), Ok((frame.node, 0)));
    assert_eq!(log.borrow().steps, [Step::Present([0; 4])]);

    files
        .release_passed(queued, &mut fs, |_| panic!("unexpected socket close"))
        .unwrap();
    let card = files.drm.as_ref().unwrap();
    assert!(card.idle());
    assert_eq!(card.event(), None);
    assert_eq!(card.mapping(frame.cookie, FRAME_BYTES), Err(22));
    assert_eq!(card.state(&mut [0; FB_SLOTS]), abi::State::BOOT);
    assert_eq!(log.borrow().steps, [Step::Present([0; 4]), Step::Restore]);
    assert_eq!(fs.stat(frame.node).unwrap().size, FRAME_BYTES as u64);
    fs.release(frame.node).unwrap();
    assert!(matches!(fs.stat(frame.node), Err(2)));
    files.assert_drained();
    fs.assert_drained();
}

#[test]
fn new_color_ramps_and_plane_capability_last_only_for_the_open_card() {
    let mut ram = vec![0; FRAME_BYTES + PAGE];
    let (mut fs, _, mut card, log) = fixture(&mut ram);
    card.open(7, 2).unwrap();
    let frame = framebuffer(&mut card, &mut fs);
    action(&mut card, &mut fs, Action::Universal(true), &mut []).unwrap();
    assert!(card.state(&mut [0; 8]).universal);
    card.apply(
        &mut fs,
        Action::SetCrtc { fb: Some(frame.id) },
        &mut [],
        |fs, node, out| {
            assert_eq!(node, frame.node);
            read_backing(fs, node, out)
        },
        || panic!("unexpected event"),
    )
    .unwrap();
    let gamma = Gamma::from_ramps([[0; 256]; 3]);
    log.borrow_mut().fail_next = true;
    assert!(card.set_gamma(&fs, gamma.clone(), read_backing).is_err());
    assert_eq!(card.gamma(), &Gamma::IDENTITY);
    card.set_gamma(&fs, gamma.clone(), |fs, node, out| {
        assert_eq!(node, frame.node);
        read_backing(fs, node, out)
    })
    .unwrap();
    assert_eq!(card.gamma(), &gamma);
    card.release(7, &mut fs).unwrap();
    card.open(8, 2).unwrap();
    assert_eq!(card.gamma(), &Gamma::IDENTITY);
    assert!(!card.state(&mut [0; 8]).universal);
    card.release(8, &mut fs).unwrap();
}

#[test]
fn snapshot_loads_only_present_cache_pages_and_reads_backing_for_gaps() {
    let mut fs = Vfs::new_disk_heap(|| (1 << 24, 1 << 24));
    let node = fs.memfd(b"snapshot", 0).unwrap().node;
    fs.truncate(node, (6 * PAGE) as u64).unwrap();
    fs.write(node, PAGE as u64, &[0x15; PAGE], false).unwrap();
    fs.write(node, (3 * PAGE) as u64, &[0x31; PAGE], false)
        .unwrap();
    let backing = fs.file_view(node).unwrap();
    let mut output = vec![FramePage([0xff; PAGE]); 6];
    let mut loaded = Vec::new();
    let cached = [(PAGE, 11), (2 * PAGE, 23), (4 * PAGE, 8)];
    snapshot_pages(&backing, &mut output, cached.into_iter(), |id, page| {
        loaded.push(id);
        page.fill(id as u8);
    })
    .unwrap();
    assert_eq!(loaded, [11, 23, 8]);
    for (page, value) in output.iter().zip([0, 11, 23, 0x31, 8, 0]) {
        assert_eq!(page.0, [value; PAGE]);
    }
    let mut stored = [0; PAGE];
    assert_eq!(backing.read(PAGE, &mut stored), PAGE);
    assert_eq!(stored, [0x15; PAGE]);
    assert_eq!(backing.read(2 * PAGE, &mut stored), PAGE);
    assert_eq!(stored, [0; PAGE]);
}

#[test]
fn snapshot_checks_eof_before_copying_even_when_the_cache_has_the_tail() {
    let mut fs = Vfs::new_disk_heap(|| (1 << 24, 1 << 24));
    let node = fs.memfd(b"short snapshot", 0).unwrap().node;
    fs.truncate(node, PAGE as u64 - 1).unwrap();
    let backing = fs.file_view(node).unwrap();
    let mut output = [FramePage([0x62; PAGE])];
    assert_eq!(
        snapshot_pages(&backing, &mut output, [(0, 1)].into_iter(), |_, _| {
            panic!("snapshot must check EOF before touching any cache frame")
        }),
        Err(EIO)
    );
    assert_eq!(output[0].0, [0x62; PAGE]);
}

#[test]
fn wait_targets_survive_retry_wrap_and_events_freeze_until_read() {
    let mut ram = vec![0; 128 * 1024];
    let (mut fs, _, mut card, log) = fixture(&mut ram);
    let sample = |sequence, ns| log.borrow_mut().vblank = Some(vblank::Sample { sequence, ns });
    let request = |flags: u32, seq: u32| {
        let mut bytes = [0; 24];
        bytes[..4].copy_from_slice(&flags.to_le_bytes());
        bytes[4..8].copy_from_slice(&seq.to_le_bytes());
        bytes[8..16].copy_from_slice(&0xffed_dcba_7654_3210u64.to_le_bytes());
        bytes
    };
    card.open(1, 2).unwrap();
    assert_eq!(card.wait_vblank(&mut request(1, 0), None, 0), Err(95));
    sample(u32::MAX - 1, 1_000_000_000);
    for invalid in [1 << 31, 1 << 29, 1 << 23, 1 << 1, 1 << 6] {
        assert_eq!(
            card.wait_vblank(&mut request(1 | invalid, 0), None, 0),
            Err(22)
        );
    }
    let wait = card
        .wait_vblank(&mut request(1, 2), None, 0)
        .unwrap()
        .unwrap();
    let mut reply = [0; 24];
    sample(u32::MAX, 1_016_100_000);
    assert_eq!(
        card.wait_vblank(&mut reply, Some(wait), 2_999_999_999),
        Ok(Some(wait))
    );
    assert_eq!(
        card.wait_vblank(&mut reply, Some(wait), 3_000_000_000),
        Err(16)
    );
    sample(0, 1_033_300_012);
    assert_eq!(
        card.wait_vblank(&mut reply, Some(wait), 2_999_999_999),
        Ok(None)
    );
    assert_eq!(&reply[..8], &[0; 8]);
    assert_eq!(&reply[8..16], &1u64.to_le_bytes());
    assert_eq!(&reply[16..24], &33300u64.to_le_bytes());
    let next = card
        .wait_vblank(&mut request(1 << 28, u32::MAX), None, 0)
        .unwrap()
        .unwrap();
    let mut event = request(1 | (1 << 26), 1);
    assert_eq!(card.wait_vblank(&mut event, None, 0), Ok(None));
    assert_eq!(&event[4..8], &1u32.to_le_bytes());
    assert_eq!(
        card.wait_vblank(&mut request(1 | 1 << 26, 2), None, 0),
        Err(16)
    );
    assert_eq!(card.event(), None);
    sample(1, 1_050_000_987);
    assert_eq!(card.wait_vblank(&mut reply, Some(next), 20), Ok(None));
    let ready = card.event().unwrap();
    assert_eq!(&ready[..4], &1u32.to_le_bytes());
    assert_eq!(&ready[8..16], &event[8..16]);
    assert_eq!(&ready[24..28], &1u32.to_le_bytes());
    sample(3, 1_083_345_654);
    assert_eq!(card.event(), Some(ready));
    card.consume();
    assert_eq!(card.poll_event(), Ok(None));
    let pending = card
        .wait_vblank(&mut request(1, 3), None, 0)
        .unwrap()
        .unwrap();
    card.wait_vblank(&mut request(1 | 1 << 26, 5), None, 0)
        .unwrap();
    card.release(1, &mut fs).unwrap();
    card.open(1, 2).unwrap();
    sample(45, 2_123_000_000);
    assert_eq!(card.poll_event(), Ok(None));
    assert_eq!(card.wait_vblank(&mut reply, Some(pending), 200), Err(9));
}
