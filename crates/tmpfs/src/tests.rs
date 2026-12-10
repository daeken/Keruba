use super::*;

fn readout(bytes: &[u8]) -> Readout {
    let mut result = Readout {
        len: bytes.len(),
        bytes: [0; FILE_MAX],
    };
    result.bytes[..bytes.len()].copy_from_slice(bytes);
    result
}

#[test]
fn create_write_lookup_read_then_revoke_one_grant() {
    let (mut store, boot) = Store::bootstrap().unwrap();
    let first = store
        .enter_primary()
        .create(Root::A, boot.primary_a, b"f", IO)
        .unwrap();
    assert_eq!(store.roots[1], RootState::EMPTY);
    let created = store.roots[0].file.as_ref().unwrap();
    assert_eq!(created.name, Name::checked(b"f").unwrap());
    assert_eq!(
        created.id,
        FileId {
            instance: store.instance,
            root: Root::A
        }
    );
    assert_eq!((created.len, created.bytes), (0, [0; FILE_MAX]));
    assert_eq!(
        store.enter_primary().read(Root::A, first, 0, 10),
        Ok(readout(b""))
    );
    assert_eq!(
        store.enter_primary().write(Root::A, first, 0, b"marker"),
        Ok(6)
    );
    assert_eq!(
        store.enter_primary().read(Root::A, first, 2, 10),
        Ok(readout(b"rker"))
    );
    let before = store.roots.clone();
    let second = store
        .enter_primary()
        .lookup(Root::A, boot.primary_a, b"f", READ)
        .unwrap();
    let mut expected = before;
    expected[0].slots[1] = Slot::Live(
        1,
        Record {
            scope: second.scope,
            object: FileId {
                instance: store.instance,
                root: Root::A,
            },
            source: DirId::PrimaryA,
            rights: READ | REVOKE_SELF,
        },
    );
    assert_eq!(store.roots, expected);
    assert_eq!(store.enter_primary().revoke(Root::A, first), Ok(Complete));
    expected[0].slots[0] = Slot::Free(2);
    assert_eq!(store.roots, expected);
    assert_eq!(
        store.enter_primary().read(Root::A, second, 0, 9),
        Ok(readout(b"marker"))
    );
    assert_eq!(store.roots, expected);
}

#[test]
fn cross_root_with_same_holder_slot_name_and_generation_is_denied() {
    let (mut store, boot) = Store::bootstrap().unwrap();
    let a = store
        .enter_primary()
        .create(Root::A, boot.primary_a, b"f", IO)
        .unwrap();
    let b = store
        .enter_primary()
        .create(Root::B, boot.primary_b, b"f", READ)
        .unwrap();
    let writer = store
        .enter_peer()
        .lookup(Root::B, boot.peer_b, b"f", WRITE)
        .unwrap();
    assert_eq!(store.enter_primary().write(Root::A, a, 0, b"A"), Ok(1));
    assert_eq!(store.enter_peer().write(Root::B, writer, 0, b"B"), Ok(1));
    assert_eq!((a.slot, a.generation), (b.slot, b.generation));
    assert_eq!(a.scope.holder, b.scope.holder);
    let before = store.roots.clone();
    assert_eq!(
        store.enter_primary().write(Root::B, a, 0, b"!"),
        Err(Error::Denied)
    );
    assert_eq!(
        store.enter_primary().read(Root::B, a, 0, 1),
        Err(Error::Denied)
    );
    assert_eq!(
        store
            .enter_primary()
            .create(Root::B, boot.primary_a, b"z", READ),
        Err(Error::Denied)
    );
    assert_eq!(store.roots, before);
    assert_eq!(
        store.enter_primary().read(Root::A, a, 0, 1),
        Ok(readout(b"A"))
    );
    assert_eq!(
        store.enter_primary().read(Root::B, b, 0, 1),
        Ok(readout(b"B"))
    );
}

#[test]
fn stale_write_and_revoke_do_not_affect_reused_slot() {
    let (mut store, boot) = Store::bootstrap().unwrap();
    let old = store
        .enter_primary()
        .create(Root::A, boot.primary_a, b"f", IO)
        .unwrap();
    assert_eq!(store.enter_primary().write(Root::A, old, 0, b"old"), Ok(3));
    assert_eq!(store.enter_primary().revoke(Root::A, old), Ok(Complete));
    let fresh = store
        .enter_primary()
        .lookup(Root::A, boot.primary_a, b"f", IO)
        .unwrap();
    assert_eq!(fresh.slot, old.slot);
    assert_eq!(fresh.generation, old.generation + 1);
    assert_eq!(
        store.enter_primary().read(Root::A, fresh, 0, 3),
        Ok(readout(b"old"))
    );
    assert_eq!(
        store.enter_primary().write(Root::A, fresh, 0, b"new"),
        Ok(3)
    );
    let before = store.roots.clone();
    assert_eq!(
        store.enter_primary().write(Root::A, old, 0, b"!"),
        Err(Error::Stale)
    );
    assert_eq!(
        store.enter_primary().revoke(Root::A, old),
        Err(Error::Stale)
    );
    assert_eq!(store.roots, before);
    assert_eq!(
        store.enter_primary().read(Root::A, fresh, 0, 3),
        Ok(readout(b"new"))
    );
}

#[test]
fn same_root_live_grant_cannot_bind_the_wrong_caller() {
    let (mut store, boot) = Store::bootstrap().unwrap();
    let grant = store
        .enter_primary()
        .create(Root::B, boot.primary_b, b"f", READ)
        .unwrap();
    // The peer has independently provisioned authority in this same root.
    let peer = store
        .enter_peer()
        .lookup(Root::B, boot.peer_b, b"f", READ)
        .unwrap();
    let before = store.roots.clone();
    assert_eq!(
        store.enter_peer().read(Root::B, grant, 0, 1),
        Err(Error::Denied)
    );
    assert_eq!(
        store.enter_peer().revoke(Root::B, grant),
        Err(Error::Denied)
    );
    assert_eq!(
        store
            .enter_primary()
            .lookup(Root::B, boot.peer_b, b"f", READ),
        Err(Error::Denied)
    );
    assert_eq!(store.roots, before);
    assert_eq!(
        store.enter_peer().read(Root::B, peer, 0, 1),
        Ok(readout(b""))
    );
}

#[test]
fn separately_bootstrapped_store_rejects_foreign_selectors_first() {
    let (mut x, x_boot) = Store::bootstrap().unwrap();
    let (mut y, y_boot) = Store::bootstrap().unwrap();
    let foreign = x
        .enter_primary()
        .create(Root::A, x_boot.primary_a, b"f", IO)
        .unwrap();
    let local = y
        .enter_primary()
        .create(Root::A, y_boot.primary_a, b"f", IO)
        .unwrap();
    assert_ne!(x.instance, y.instance);
    assert_eq!(
        (
            foreign.scope.root,
            foreign.scope.holder,
            foreign.slot,
            foreign.generation
        ),
        (
            local.scope.root,
            local.scope.holder,
            local.slot,
            local.generation
        )
    );
    assert_eq!(y.enter_primary().write(Root::A, local, 0, b"local"), Ok(5));
    let before_x = x.roots.clone();
    let before_y = y.roots.clone();
    assert_eq!(
        y.enter_primary().write(Root::A, foreign, 0, b"foreign"),
        Err(Error::Stale)
    );
    // Also check the instance error outranks other selector/operand errors.
    assert_eq!(
        y.enter_peer().read(Root::B, foreign, u64::MAX, 1),
        Err(Error::Stale)
    );
    assert_eq!(
        y.enter_primary()
            .lookup(Root::A, x_boot.primary_a, b"f", IO),
        Err(Error::Stale)
    );
    assert_eq!(x.roots, before_x);
    assert_eq!(y.roots, before_y);
    assert_eq!(
        y.enter_primary().read(Root::A, local, 0, 10),
        Ok(readout(b"local"))
    );
}

#[test]
fn valid_lookup_full_shared_pool_has_exact_no_effect_frame() {
    let (mut store, boot) = Store::bootstrap().unwrap();
    let owner = store
        .enter_primary()
        .create(Root::B, boot.primary_b, b"f", READ)
        .unwrap();
    assert_eq!(store.enter_primary().revoke(Root::B, owner), Ok(Complete));
    let first = store
        .enter_peer()
        .lookup(Root::B, boot.peer_b, b"f", IO)
        .unwrap();
    let second = store
        .enter_peer()
        .lookup(Root::B, boot.peer_b, b"f", READ)
        .unwrap();
    assert_ne!(first.slot, second.slot);
    assert_eq!(
        store.enter_peer().write(Root::B, first, 0, b"stable"),
        Ok(6)
    );
    let before = store.roots.clone();
    assert_eq!(
        store.enter_peer().lookup(Root::B, boot.peer_b, b"f", READ),
        Err(Error::NoSpace)
    );
    assert_eq!(
        store
            .enter_peer()
            .lookup(Root::B, boot.peer_b, b"missing", READ),
        Err(Error::NotFound)
    );
    assert_eq!(
        store
            .enter_primary()
            .create(Root::B, boot.primary_b, b"f", READ),
        Err(Error::Exists)
    );
    assert_eq!(store.roots, before);
    assert_eq!(
        store.enter_peer().read(Root::B, second, 0, 9),
        Ok(readout(b"stable"))
    );
}

#[test]
fn ceiling_is_per_grant_and_create_observes_binding_even_without_lookup() {
    let (mut store, boot) = Store::bootstrap().unwrap();
    let empty = store.roots.clone();
    assert_eq!(
        store
            .enter_primary()
            .create(Root::B, boot.primary_b, b"f", WRITE),
        Err(Error::Denied)
    );
    assert_eq!(store.roots, empty);
    let reader = store
        .enter_primary()
        .create(Root::B, boot.primary_b, b"f", READ)
        .unwrap();
    let before = store.roots.clone();
    assert_eq!(
        store
            .enter_primary()
            .write(Root::B, reader, 0, b"!")
            .unwrap_err(),
        Error::Denied
    );
    assert_eq!(
        store
            .enter_primary()
            .lookup(Root::B, boot.primary_b, b"f", READ),
        Err(Error::Denied)
    );
    assert_eq!(
        store
            .enter_primary()
            .create(Root::B, boot.primary_b, b"f", READ),
        Err(Error::Exists)
    );
    assert_eq!(
        store
            .enter_primary()
            .create(Root::B, boot.primary_b, b"other", READ),
        Err(Error::NoSpace)
    );
    assert_eq!(store.roots, before);
    let writer = store
        .enter_peer()
        .lookup(Root::B, boot.peer_b, b"f", WRITE)
        .unwrap();
    assert_eq!(
        store.enter_peer().read(Root::B, writer, 0, 1),
        Err(Error::Denied)
    );
    assert_eq!(store.enter_peer().write(Root::B, writer, 0, b"x"), Ok(1));
    assert_eq!(
        store.enter_primary().read(Root::B, reader, 0, 1),
        Ok(readout(b"x"))
    );
}

#[test]
fn ceiling_missing_revoke_self_denies_create_and_lookup_without_effect() {
    let (mut store, boot) = Store::bootstrap().unwrap();
    let dir = boot.primary_a_without_revoke;
    assert_eq!(dir.id.ceiling(), READ);
    let empty = store.roots.clone();
    assert_eq!(
        store.enter_primary().create(Root::A, dir, b"f", READ),
        Err(Error::Denied)
    );
    assert_eq!(store.roots, empty);

    // Use a ceiling with RevokeSelf to establish the same name with a free slot.
    store
        .enter_primary()
        .create(Root::A, boot.primary_a, b"f", READ)
        .unwrap();
    let before_lookup = store.roots.clone();
    assert_eq!(
        store.enter_primary().lookup(Root::A, dir, b"f", READ),
        Err(Error::Denied)
    );
    assert_eq!(store.roots, before_lookup);
    assert!(
        store
            .enter_primary()
            .lookup(Root::A, boot.primary_a, b"f", READ)
            .is_ok()
    );
}

#[test]
fn range_overflow_holes_and_over_limit_are_atomic() {
    let (mut store, boot) = Store::bootstrap().unwrap();
    let grant = store
        .enter_primary()
        .create(Root::A, boot.primary_a, b"f", IO)
        .unwrap();
    assert_eq!(
        store
            .enter_primary()
            .write(Root::A, grant, 0, &[7; FILE_MAX - 1]),
        Ok(FILE_MAX - 1)
    );
    let before = store.roots.clone();
    let mut entry = store.enter_primary();
    assert_eq!(
        entry.write(Root::A, grant, 255, &[1, 2]),
        Err(Error::Invalid)
    );
    assert_eq!(entry.write(Root::A, grant, 256, b""), Err(Error::Invalid));
    assert_eq!(
        entry.write(Root::A, grant, u64::MAX, b"x"),
        Err(Error::Invalid)
    );
    assert_eq!(entry.read(Root::A, grant, u64::MAX, 1), Err(Error::Invalid));
    assert_eq!(entry.read(Root::A, grant, 256, 1), Err(Error::Invalid));
    assert_eq!(entry.read(Root::A, grant, 256, 0), Ok(readout(b"")));
    assert_eq!(entry.write(Root::A, grant, 255, b""), Ok(0));
    assert_eq!(store.roots, before);
    assert_eq!(
        store.enter_primary().write(Root::A, grant, 255, &[1]),
        Ok(1)
    );
    assert_eq!(
        store.enter_primary().write(Root::A, grant, 254, &[2]),
        Ok(1)
    );
    let mut updated = before;
    let file = updated[0].file.as_mut().unwrap();
    file.len = FILE_MAX;
    file.bytes[254..].copy_from_slice(&[2, 1]);
    assert_eq!(store.roots, updated);
    assert_eq!(
        store.enter_primary().read(Root::A, grant, 253, 3),
        Ok(readout(&[7, 2, 1]))
    );
}

#[test]
fn component_and_rights_validation_are_exact() {
    let (mut store, boot) = Store::bootstrap().unwrap();
    let before = store.roots.clone();
    let mut entry = store.enter_primary();
    for invalid in [
        b"".as_slice(),
        b".",
        b"..",
        b"a/b",
        b"a\0b",
        &[0xff; NAME_MAX + 1],
    ] {
        assert_eq!(
            entry.create(Root::A, boot.primary_a, invalid, IO),
            Err(Error::Invalid)
        );
    }
    assert_eq!(
        entry.create(Root::A, boot.primary_a, b"f", 0),
        Err(Error::Invalid)
    );
    assert_eq!(
        entry.create(Root::A, boot.primary_a, b"f", READ | REVOKE_SELF),
        Err(Error::Invalid)
    );
    assert_eq!(store.roots, before);
    let valid = &[0xff; NAME_MAX];
    assert!(
        store
            .enter_primary()
            .create(Root::A, boot.primary_a, valid, READ)
            .is_ok()
    );
    assert_eq!(
        store
            .enter_primary()
            .lookup(Root::A, boot.primary_a, &valid[..NAME_MAX - 1], READ),
        Err(Error::NotFound)
    );
    assert!(
        store
            .enter_primary()
            .lookup(Root::A, boot.primary_a, valid, READ)
            .is_ok()
    );
}

#[test]
fn grant_generation_max_retires_slot_without_wrap() {
    let (mut store, boot) = Store::bootstrap().unwrap();
    // Seed the last reachable free generation directly; no counter injection
    // into the bootstrap path and no in-service way to select a generation.
    store.roots[0].slots[0] = Slot::Free(u64::MAX);
    let grant = store
        .enter_primary()
        .create(Root::A, boot.primary_a, b"f", IO)
        .unwrap();
    assert_eq!(grant.generation, u64::MAX);
    assert_eq!(store.enter_primary().revoke(Root::A, grant), Ok(Complete));
    assert_eq!(store.roots[0].slots[0], Slot::Retired);
    let next = store
        .enter_primary()
        .lookup(Root::A, boot.primary_a, b"f", IO)
        .unwrap();
    assert_eq!(next.slot, 1);
    assert_eq!(
        store.enter_primary().revoke(Root::A, grant),
        Err(Error::Stale)
    );
    assert_eq!(
        store
            .enter_primary()
            .lookup(Root::A, boot.primary_a, b"f", IO),
        Err(Error::NoSpace)
    );
}

#[test]
fn instance_issuer_refuses_wrap() {
    let near_limit = AtomicU64::new(u64::MAX - 1);
    assert_eq!(issue_instance(&near_limit), Ok(u64::MAX - 1));
    assert_eq!(issue_instance(&near_limit), Err(Error::NoSpace));
    assert_eq!(issue_instance(&near_limit), Err(Error::NoSpace));
    assert_eq!(near_limit.load(Relaxed), u64::MAX);
}
