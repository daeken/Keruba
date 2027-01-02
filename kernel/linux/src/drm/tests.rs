use super::*;
use crate::{
    fd::{Fds, FileLimit, Files},
    layout::PAGE,
    vfs::{OpenOptions, ROOT},
};
use std::{cell::RefCell, rc::Rc};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Step {
    Flush(Node),
    Present(Node, [u8; 4]),
    Clock,
    Blank,
    Restore,
}

#[derive(Default)]
struct DisplayLog {
    steps: Vec<Step>,
    fail_next: bool,
}

struct Display(Rc<RefCell<DisplayLog>>);

impl Scanout for Display {
    fn present(&mut self, fs: &Vfs<'_>, node: Node, _gamma: &Gamma) -> Result<()> {
        let mut pixel = [0; 4];
        assert_eq!(fs.read_at(node, 0, &mut pixel)?, pixel.len());
        let mut log = self.0.borrow_mut();
        log.steps.push(Step::Present(node, pixel));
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
        |_, _| panic!("unexpected framebuffer flush"),
        || panic!("unexpected event timestamp"),
    )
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
fn flip_flushes_then_presents_and_keeps_the_event_until_consumed() {
    let mut ram = vec![0; FRAME_BYTES + PAGE];
    let (mut fs, _, mut card, log) = fixture(&mut ram);
    card.open(0, 2).unwrap();
    let frame = framebuffer(&mut card, &mut fs);
    let pixel = [0x12, 0x34, 0x56, 0x78];
    let cookie = 0x0102_0304_0506_0708;
    let presentation = [Step::Flush(frame.node), Step::Present(frame.node, pixel)];
    assert_eq!(card.event(), None);
    card.apply(
        &mut fs,
        Action::PageFlip {
            fb: frame.id,
            event: Some(cookie),
        },
        &mut [],
        |fs, node| {
            log.borrow_mut().steps.push(Step::Flush(node));
            assert_eq!(fs.write(node, 0, &pixel, false), Ok((4, 4)));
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
        |_, node| assert_eq!(node, frame.node),
        || 3_000_000_000,
    )
    .unwrap();
    let event = card.event().unwrap();
    assert_eq!((wide(&event, 8), word(&event, 24)), (cookie + 1, 2));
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
        |_, node| assert_eq!(node, first.node),
        || panic!("SETCRTC has no event"),
    )
    .unwrap();
    let mut ids = [0; FB_SLOTS];
    assert_eq!(card.state(&mut ids).active_fb, first.id);

    log.borrow_mut().fail_next = true;
    assert_eq!(
        card.apply(
            &mut fs,
            Action::PageFlip {
                fb: second.id,
                event: Some(21)
            },
            &mut [],
            |_, node| {
                assert_eq!(node, second.node);
                log.borrow_mut().steps.push(Step::Flush(node));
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
            Step::Present(first.node, [0; 4]),
            Step::Flush(second.node),
            Step::Present(second.node, [0; 4])
        ],
    );

    card.apply(
        &mut fs,
        Action::PageFlip {
            fb: second.id,
            event: Some(22),
        },
        &mut [],
        |_, _| {},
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
        |_, _| {},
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
        |_, _| {},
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
    assert_eq!(log.borrow().steps, [Step::Present(frame.node, [0; 4])]);

    files
        .release_passed(queued, &mut fs, |_| panic!("unexpected socket close"))
        .unwrap();
    let card = files.drm.as_ref().unwrap();
    assert!(card.idle());
    assert_eq!(card.event(), None);
    assert_eq!(card.mapping(frame.cookie, FRAME_BYTES), Err(22));
    assert_eq!(card.state(&mut [0; FB_SLOTS]), abi::State::BOOT);
    assert_eq!(
        log.borrow().steps,
        [Step::Present(frame.node, [0; 4]), Step::Restore]
    );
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
        |_, node| assert_eq!(node, frame.node),
        || panic!("unexpected event"),
    )
    .unwrap();
    let gamma = Gamma::from_ramps([[0; 256]; 3]);
    log.borrow_mut().fail_next = true;
    assert!(card.set_gamma(&mut fs, gamma.clone(), |_, _| {}).is_err());
    assert_eq!(card.gamma(), &Gamma::IDENTITY);
    card.set_gamma(&mut fs, gamma.clone(), |_, node| {
        assert_eq!(node, frame.node)
    })
    .unwrap();
    assert_eq!(card.gamma(), &gamma);
    card.release(7, &mut fs).unwrap();
    card.open(8, 2).unwrap();
    assert_eq!(card.gamma(), &Gamma::IDENTITY);
    assert!(!card.state(&mut [0; 8]).universal);
    card.release(8, &mut fs).unwrap();
}
