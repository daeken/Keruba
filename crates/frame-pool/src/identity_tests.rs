use super::*;

fn new_pool() -> Pool {
    Pool::new(Space(23), Pe(0))
}

fn initialize(pool: &mut Pool, frame: Frame) -> Grant {
    let pass = pool.initialize_open(frame).unwrap();
    let clean = pool.scrub_close(pass).unwrap();
    pool.allocate(clean).unwrap()
}

#[test]
fn effect_exhaustion_does_not_open_an_initial_scrub() {
    let mut pool = new_pool();
    pool.next_effect = u64::MAX - 1;
    let pass = pool.initialize_open(Frame::A).unwrap();
    assert_eq!(pass.effect, Effect(u64::MAX - 1));
    pool.scrub_close(pass).unwrap();
    assert_eq!(pool.initialize_open(Frame::B), Err(Refusal::IdExhausted));
    assert!(matches!(pool.frames[Frame::B.index()].phase, Phase::Fresh));
    assert!(matches!(window::state(pool.window), WindowState::Idle));
}

#[test]
fn a_failed_reservation_does_not_consume_either_identity_or_hold_the_window() {
    let mut pool = new_pool();
    let grant = initialize(&mut pool, Frame::A);
    pool.next_effect = u64::MAX - 1;
    pool.next_revision = u64::MAX;

    assert_eq!(
        pool.reserve(grant, Perms::ReadOnly),
        Err(Refusal::IdExhausted)
    );
    assert_eq!(pool.next_effect, u64::MAX - 1);
    assert_eq!(pool.next_revision, u64::MAX);
    assert!(matches!(
        pool.frames[Frame::A.index()].phase,
        Phase::FreeClean
    ));
    assert!(matches!(window::state(pool.window), WindowState::Idle));

    pool.next_revision = u64::MAX - 1;
    let request = pool.reserve(grant, Perms::ReadOnly).unwrap();
    assert_eq!(request.effect, Effect(u64::MAX - 1));
    assert_eq!(request.revision, Revision(u64::MAX - 1));
    pool.publish(request).unwrap();
    let receipt = pool.withdraw().unwrap();
    pool.acknowledge(receipt).unwrap();
    assert_eq!(
        pool.reserve(grant, Perms::ReadOnly),
        Err(Refusal::IdExhausted)
    );
    assert!(matches!(window::state(pool.window), WindowState::Idle));
}

#[test]
fn an_exhausted_lease_or_incarnation_does_not_consume_scrub_completion() {
    let mut pool = new_pool();
    let pass = pool.initialize_open(Frame::A).unwrap();
    let clean = pool.scrub_close(pass).unwrap();
    pool.next_lease = u64::MAX;
    assert_eq!(pool.allocate(clean), Err(Refusal::IdExhausted));
    assert_eq!(pool.grant(Frame::A), None);
    assert!(matches!(
        pool.frames[Frame::A.index()].phase,
        Phase::Scrubbed(completion) if completion == clean
    ));

    let mut pool = new_pool();
    let index = Frame::B.index();
    pool.frames[index].incarnation = Incarnation(u64::MAX);
    let pass = pool.initialize_open(Frame::B).unwrap();
    let clean = pool.scrub_close(pass).unwrap();
    assert_eq!(pool.allocate(clean), Err(Refusal::IdExhausted));
    assert_eq!(pool.grant(Frame::B), None);
    assert_eq!(pool.next_lease, 1);
    assert!(matches!(
        pool.frames[index].phase,
        Phase::Scrubbed(completion) if completion == clean
    ));
}
