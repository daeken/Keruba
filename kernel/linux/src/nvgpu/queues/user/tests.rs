use super::*;
use crate::{
    nouveau::gem::Allocation,
    nvgpu::{
        Nodes,
        address_space::{AddressSpace, XAVIER_REGIONS},
        mapping,
    },
    vfs::ROOT,
};
use channel::{Queue, QueueBuffer};

struct Board {
    pages: [[u8; 4096]; 7],
    batches: usize,
    entries: usize,
    fault: Option<(usize, i32)>,
    stop: bool,
    observed: Observed,
}
impl UserIo for Board {
    fn read_record(&mut self, id: usize, off: u64, out: &mut [u8]) -> Result<()> {
        out.copy_from_slice(&self.pages[id][off as usize..][..out.len()]);
        Ok(())
    }
    fn put_word(&mut self, id: usize, off: u64, value: u32) -> Result<()> {
        self.pages[id][off as usize..][..4].copy_from_slice(&value.to_le_bytes());
        Ok(())
    }
    fn execute(&mut self, job: Job<'_>) -> Result<Observed> {
        assert_eq!(job.owner, hardware_owner(3));
        assert!(job.graphics_group.is_some());
        assert!((1..=2).contains(&job.lane));
        assert!(!job.pushes.is_empty());
        assert!(job.pushes.iter().all(|p| p.no_prefetch && p.bytes == 24));
        self.batches += 1;
        if self.stop {
            return Err(5);
        }
        self.entries += job.pushes.len();
        Ok(self.observed)
    }
    fn failed(&mut self, ch: usize, err: i32) {
        self.fault = Some((ch, err));
    }
}

fn buffer(id: usize) -> Buffer {
    Buffer {
        layout: Allocation::linear_kms(4096).unwrap(),
        pages: Rc::new(id),
    }
}

fn rig(entries: u32) -> (Driver, Board, u32) {
    let mut d = Driver::new(Nodes {
        gpu: ROOT,
        nvmap: ROOT,
        host: ROOT,
        cache: ROOT,
    });
    for ofd in [4, 5] {
        d.groups.push(super::super::Group {
            identity: Rc::new(()),
            context_space: None,
            ofd,
            runlist: super::super::Runlist::Graphics,
            schedule: super::super::Schedule::INITIAL,
        });
    }
    let mut io = Board {
        pages: [[0; 4096]; 7],
        batches: 0,
        entries: 0,
        fault: None,
        stop: false,
        observed: Observed::default(),
    };
    d.add_space(3, AddressSpace::new(&XAVIER_REGIONS).unwrap())
        .unwrap();
    let mut raw = [0; 40];
    raw[..4].copy_from_slice(&0x100u32.to_le_bytes());
    raw[4..6].fill(255);
    let mapping::Operation::Map(req) = mapping::decode(mapping::MAP_BUFFER_EX, &raw).unwrap()
    else {
        unreachable!()
    };
    let va = d
        .space(3)
        .unwrap()
        .map(req, &buffer(6), |_| Ok(()))
        .unwrap();
    let packed = va | ((6u64 << 10 | 1 << 31) << 32);
    for entry in io.pages[2].chunks_exact_mut(8) {
        entry.copy_from_slice(&packed.to_le_bytes());
    }
    let token = setup(&mut d, &mut io, 10, 1, 2, entries);
    (d, io, token)
}

fn setup(d: &mut Driver, io: &mut Board, ch: usize, u: usize, g: usize, entries: u32) -> u32 {
    let page = d
        .control_page(8, |size| {
            assert_eq!(size, 4096);
            Ok(Rc::new(0))
        })
        .unwrap();
    d.open_on(ch, None, page).unwrap();
    let c = d.channel(ch).unwrap();
    c.space = Some(3);
    c.group = Some(4);
    let spec = UserQueue {
        queue: Queue {
            entries,
            inflight_jobs: 0,
            deterministic: false,
        },
        userd: QueueBuffer {
            fd: u as u32,
            offset: 0,
        },
        gpfifo: QueueBuffer {
            fd: g as u32,
            offset: 0,
        },
    };
    d.setup_user(ch, spec, buffer(u), buffer(g), io).unwrap()
}

#[test]
fn controller_lifetime_wrong_tokens_and_ring_wrap() {
    let (mut d, mut io, token) = rig(4);
    assert_eq!(*d.control_page(8, |_| unreachable!()).unwrap(), 0);
    d.release(8);
    assert_eq!(*d.control_page(8, |_| Ok(Rc::new(5))).unwrap(), 5);
    io.put_word(5, NOTIFY, token).unwrap();
    io.put_word(0, NOTIFY, token + 1).unwrap();
    io.put_word(1, USERD_GP_PUT as u64, 3).unwrap();
    d.service_users(&mut io);
    assert_eq!(io.entries, 0);
    io.put_word(0, NOTIFY, token).unwrap();
    d.service_users(&mut io);
    assert_eq!(word(&mut io, 1, USERD_GP_GET as u64), Ok(3));
    assert_eq!(word(&mut io, 0, NOTIFY), Ok(0));
    io.put_word(1, USERD_GP_GET as u64, 1).unwrap();
    io.put_word(1, USERD_GP_PUT as u64, 1).unwrap();
    io.put_word(0, NOTIFY, token).unwrap();
    d.service_users(&mut io);
    d.service_users(&mut io);
    assert_eq!((io.batches, io.entries, io.fault), (2, 5, None));
    assert_eq!(d.release(10), [Some(3), Some(4)]);
    assert!(!d.has_user_queues());
    assert!(d.take_reap());
}

#[test]
fn submitted_hardware_events_follow_the_issuing_group_or_broadcast() {
    let (mut d, mut io, token) = rig(8);
    io.pages[4] = io.pages[2];
    setup(&mut d, &mut io, 11, 3, 4, 8);
    d.channel(11).unwrap().group = Some(5);
    for (ofd, group, id) in [(21, 4, 5), (22, 5, 5), (23, 4, 2), (24, 5, 2), (25, 6, 2)] {
        d.events.reserve(group, id).unwrap();
        d.events.subscribe(ofd, group, id);
    }
    for (cursor, results) in [(1, [true, false, true, true, false]), (2, [false; 5])] {
        io.observed = Observed {
            semaphore: true,
            nonstall: true,
        };
        io.stop = cursor == 2;
        io.put_word(1, USERD_GP_PUT as u64, cursor).unwrap();
        io.put_word(0, NOTIFY, token).unwrap();
        d.service_users(&mut io);
        for (i, expected) in results.into_iter().enumerate() {
            assert_eq!(d.events.take(21 + i) != 0, expected);
        }
    }
    assert_eq!(io.fault, Some((10, 5)));
}

#[test]
fn coalesced_channels_and_partial_batches() {
    let (mut d, mut io, _) = rig(256);
    io.pages[4] = io.pages[2];
    let second = setup(&mut d, &mut io, 11, 3, 4, 4);
    io.put_word(0, NOTIFY, second).unwrap();
    io.put_word(1, USERD_GP_PUT as u64, 255).unwrap();
    io.put_word(3, USERD_GP_PUT as u64, 2).unwrap();
    d.service_users(&mut io);
    assert_eq!(word(&mut io, 1, USERD_GP_GET as u64), Ok(PUSHES));
    assert_eq!(word(&mut io, 3, USERD_GP_GET as u64), Ok(2));
    d.service_users(&mut io);
    d.service_users(&mut io);
    assert_eq!((io.entries, io.batches, io.fault), (257, 4, None));
    assert_eq!(word(&mut io, 1, USERD_GP_GET as u64), Ok(255));
}

#[test]
fn no_consumer_progress_after_failed_validation_or_execution() {
    for scenario in 0..4 {
        let (mut d, mut io, token) = rig(4);
        io.put_word(0, NOTIFY, token).unwrap();
        io.put_word(1, USERD_GP_PUT as u64, if scenario == 0 { 4 } else { 2 })
            .unwrap();
        match scenario {
            1 => io.pages[2][8..16].fill(0),
            2 => io.pages[2][8..12].copy_from_slice(&0x6080_0000u32.to_le_bytes()),
            3 => io.stop = true,
            _ => {}
        }
        d.service_users(&mut io);
        assert!(matches!(io.fault, Some((10, _))));
        assert_eq!(word(&mut io, 1, USERD_GP_GET as u64), Ok(0));
        io.put_word(0, NOTIFY, token).unwrap();
        d.service_users(&mut io);
        assert_eq!((io.batches, io.entries), (usize::from(scenario == 3), 0));
    }
}
