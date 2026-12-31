//! Exercise the production atomics and cell on native host threads.
use super::Exchange;
use std::{
    sync::Barrier,
    thread,
    time::{Duration, Instant},
};

fn winner<T: Send>(act: impl Fn(usize) -> Option<T> + Sync) -> T {
    const RACERS: usize = 6;
    let start = Barrier::new(RACERS);
    thread::scope(|scope| {
        let attempt = |i| {
            start.wait();
            act(i)
        };
        let attempts: Vec<_> = (0..RACERS)
            .map(|i| scope.spawn(move || attempt(i)))
            .collect();
        let mut results = attempts.into_iter().filter_map(|x| x.join().unwrap());
        let only = results.next().expect("one claimant should succeed");
        assert!(results.next().is_none(), "two claimants won one phase");
        only
    })
}

#[test]
fn a_single_caller_wins_each_phase() {
    let slot = Exchange::new();
    assert!(slot.empty());
    assert!(slot.begin().is_none() && slot.collect().is_none());
    let posted = winner(|id| slot.post(Box::new(id)).then_some(id));
    assert!(!slot.empty() && !slot.returned());
    assert!(slot.collect().is_none());
    let mut work = winner(|_| slot.begin());
    assert_eq!(*work.value, posted);
    assert!(!slot.empty() && !slot.returned());
    assert!(!slot.post(Box::new(42)));
    assert!(slot.begin().is_none() && slot.collect().is_none());
    *work.value += 100;
    work.finish();
    assert!(slot.returned());
    assert!(slot.begin().is_none() && !slot.post(Box::new(42)));
    assert_eq!(*winner(|_| slot.collect()), posted + 100);
    assert!(slot.empty() && !slot.returned());
    assert!(slot.collect().is_none());
}

#[test]
fn abandoned_work_cannot_be_reissued() {
    let slot = Exchange::new();
    assert!(slot.post(Box::new(73)));
    {
        let work = slot.begin().unwrap();
        assert_eq!(*work.value, 73);
    }
    assert!(!slot.empty() && !slot.returned());
    assert!(slot.begin().is_none() && slot.collect().is_none());
    assert!(!slot.post(Box::new(74)));
}

#[test]
fn two_threads_round_trip_every_word() {
    const ROUNDS: u64 = 8192;
    fn packet(id: u64) -> [u64; 104] {
        core::array::from_fn(|i| id.wrapping_mul(107).wrapping_add(i as u64))
    }
    let slot = Exchange::new();
    // Detect a stall in an individual handoff. The host scheduler may
    // deschedule either thread for much of the complete 8192-round run.
    let end = Instant::now() + Duration::from_secs(120);
    let deadline = || end.min(Instant::now() + Duration::from_secs(15));
    let wait = |until: Instant, id: u64| {
        assert!(Instant::now() < until, "stalled exchange at round {id}");
        thread::yield_now();
    };
    thread::scope(|scope| {
        scope.spawn(|| {
            for id in 0..ROUNDS {
                let until = deadline();
                let mut work = loop {
                    if let Some(w) = slot.begin() {
                        break w;
                    }
                    wait(until, id);
                };
                assert_eq!(work.value, packet(id));
                work.value = packet(!id);
                work.finish();
            }
        });
        for id in 0..ROUNDS {
            let until = deadline();
            assert!(slot.post(packet(id)));
            while !slot.returned() {
                wait(until, id);
            }
            assert_eq!(slot.collect(), Some(packet(!id)));
        }
    });
    assert!(slot.empty());
}
