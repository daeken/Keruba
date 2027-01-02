//! Bounded transition system over the production allocator's public API.
use std::collections::{HashMap, VecDeque, hash_map::Entry};

include!("capacity.rs");
#[path = "../../kernel/linux/src/nvgpu/queues/pairs.rs"]
mod pairs;
use pairs::Reservation;

const SLOTS: usize = CHANNELS as usize / 2;
const GROUP: usize = LANES as usize / 2;
const _: () = assert!(SLOTS == 6 && GROUP == 3 && usize::BITS == 64);
// One more identity than slots ensures every state has a fresh caller.
const OWNERS: [usize; SLOTS + 1] = [0, 1, 2, 1 << 32, (1 << 32) | 1, usize::MAX - 1, usize::MAX];

// The oracle labels *every physical slot*, even the extensions which have
// no entry in the driver's primary-indexed table. Labels remember the
// allocation's original logical pair order across subsequent transitions.
type Labels = [u8; SLOTS];
type Table = [Option<Reservation>; SLOTS];

fn label(owner: usize, logical: usize) -> u8 {
    (1 + owner * GROUP + logical) as u8
}

fn remember(
    seen: &mut HashMap<Labels, Table>,
    todo: &mut VecDeque<Labels>,
    labels: Labels,
    live: Table,
) {
    match seen.entry(labels) {
        Entry::Vacant(e) => {
            e.insert(live);
            todo.push_back(labels);
        }
        // Deduplicating on external labels must not hide a distinct concrete
        // state. Equality here compares every field of every Reservation.
        Entry::Occupied(e) => assert_eq!(e.get(), &live, "model: concrete state differs"),
    }
}

fn inspect(labels: &Labels, table: &Table, owner: usize) -> Option<usize> {
    let primary = labels.iter().position(|&v| v == label(owner, 0));
    let found = Reservation::find(table, OWNERS[owner]);
    assert_eq!(found.is_some(), primary.is_some(), "model: owner lookup");
    let slot = primary?;
    let r = found.unwrap();
    assert_eq!(r.primary(), slot, "model: original primary");
    assert_eq!(table[slot], Some(r), "model: primary table");
    let count = r.pairs().count();
    assert!(count == 1 || count == GROUP, "model: lease width");
    for (j, pair) in r.pairs().enumerate() {
        assert_eq!(
            labels.get(pair),
            Some(&label(owner, j)),
            "model: original logical pair"
        );
        for half in 0..2 {
            let lane = (2 * j + half + 1) as u32;
            assert_eq!(r.lane(lane), Ok((pair, half)), "model: channel lane");
        }
    }
    assert_eq!(r.lane(0), Err(22), "model: lower lane bound");
    assert_eq!(
        r.lane((2 * count + 1) as u32),
        Err(22),
        "model: upper lane bound"
    );
    Some(slot)
}

fn main() {
    let mut todo = VecDeque::new();
    let mut seen = HashMap::new();
    remember(&mut seen, &mut todo, [0; SLOTS], [None; SLOTS]);
    let mut masks = [false; 1 << SLOTS];
    let mut choices = 0usize;
    let mut retires = 0usize;
    let mut mixed = 0usize;
    let mut two_triples = 0usize;
    while let Some(labels) = todo.pop_front() {
        let table = seen[&labels];
        let mask = labels
            .iter()
            .enumerate()
            .fold(0usize, |m, (i, &v)| m | (usize::from(v != 0) << i));
        masks[mask] = true;
        let free = SLOTS - mask.count_ones() as usize;
        let triples = labels
            .iter()
            .filter(|&&v| v != 0 && usize::from(v - 1) % GROUP == 1)
            .count();
        mixed += usize::from(triples == 1 && SLOTS - free > GROUP);
        two_triples += usize::from(triples == 2);
        for (owner, ofd) in OWNERS.into_iter().enumerate() {
            let primary = inspect(&labels, &table, owner);
            if let Some(slot) = primary {
                let mut next = labels;
                for v in &mut next {
                    if *v != 0 && usize::from(*v - 1) / GROUP == owner {
                        *v = 0;
                    }
                }
                let mut remaining = table;
                remaining[slot] = None;
                remember(&mut seen, &mut todo, next, remaining);
                retires += 1;
            }
            for tegra in [false, true] {
                choices += 1;
                let count = if tegra { GROUP } else { 1 };
                let choice = Reservation::choose(&table, ofd, tegra);
                if primary.is_some() || free < count {
                    assert_eq!(choice, Err(16), "model: busy owner or capacity");
                    continue;
                }
                let r = choice.expect("model: sufficient free capacity");
                assert_eq!(r.pairs().count(), count, "model: requested pair count");
                assert_eq!(
                    r.pairs().next(),
                    Some(r.primary()),
                    "model: primary is first"
                );
                let mut next = labels;
                for (j, pair) in r.pairs().enumerate() {
                    assert_eq!(
                        next.get(pair),
                        Some(&0),
                        "model: overlapping or invalid pair"
                    );
                    next[pair] = label(owner, j);
                }
                let mut published = table;
                published[r.primary()] = Some(r);
                remember(&mut seen, &mut todo, next, published);
            }
        }
    }
    assert!(
        masks.into_iter().all(|v| v),
        "model: occupancy mask coverage"
    );
    assert!(mixed > 0 && two_triples > 0, "model: mixed owner coverage");
    println!(
        "{} distinct states, {choices} choices, {retires} retirements, all 64 occupancy masks; {mixed} mixed states and {two_triples} two-Tegra states",
        seen.len()
    );
}
