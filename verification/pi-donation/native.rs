//! Compare the kernel expansion to an independent per-donor path walk.
#[path = "../../kernel/linux/src/futex/pi/donation.rs"]
mod donation;

#[cfg(not(any(server_root, xavier_root)))]
const TASKS: usize = 16;
#[cfg(all(server_root, not(xavier_root)))]
const TASKS: usize = 32;
#[cfg(xavier_root)]
const TASKS: usize = 64;

fn oracle(base: [i8; TASKS], edges: [Option<usize>; TASKS]) -> [i8; TASKS] {
    let mut values = base;
    for donor in 0..TASKS {
        let mut current = donor;
        for _ in 0..TASKS {
            values[current] = values[current].min(base[donor]);
            let Some(owner) = edges[current].filter(|&owner| owner < TASKS) else {
                break;
            };
            current = owner;
        }
    }
    values
}

#[test]
fn all_four_slot_graphs_and_two_level_priorities() {
    for graph in 0..6usize.pow(4) {
        let mut digits = graph;
        let mut edges = [None; TASKS];
        for edge in &mut edges[..4] {
            *edge = match digits % 6 {
                4 => None,
                5 => Some(usize::MAX),
                owner => Some(owner),
            };
            digits /= 6;
        }
        for mask in 0..16 {
            let mut base = [0; TASKS];
            for (i, nice) in base[..4].iter_mut().enumerate() {
                *nice = if mask & (1 << i) == 0 {
                    i8::MIN
                } else {
                    i8::MAX
                };
            }
            assert_eq!(donation::propagate(base, edges), oracle(base, edges));
        }
    }
}

#[test]
fn reverse_order_chain_reaches_the_last_owner() {
    let mut base = [19; TASKS];
    base[TASKS - 1] = -20;
    let edges = core::array::from_fn(|i: usize| i.checked_sub(1));
    assert_eq!(donation::propagate(base, edges), [-20; TASKS]);
}
