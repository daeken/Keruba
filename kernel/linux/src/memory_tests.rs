//! Software tests of the same service used by the image. Fault injection
//! checks what remains owned even when the backend breaks its contract.
use super::{test_bank as bank, *};
use std::panic::{AssertUnwindSafe, catch_unwind};

const VA: usize = crate::vm::START + 0x0800_0000;

fn owner(cpu: usize, task: usize) -> Recipient {
    Recipient {
        cpu,
        task,
        tid: 11 + task as i32,
        leader: task,
        pid: 11 + task as i32,
        vm: task,
        generation: 91,
    }
}

fn mapped(pages: usize) -> (Memory, Space) {
    let mut m = bank();
    let mut s = m.space().unwrap();
    m.activate(&s);
    m.map(&mut s, VA, VA + pages * PAGE, Perm::Write, b"old bytes")
        .unwrap();
    (m, s)
}

#[test]
fn user_pool_bytes_track_private_pages_across_fork_and_exit() {
    let (mut m, a) = mapped(2);
    let page = PAGE as u64;
    let total = FRAMES as u64 * page;
    assert_eq!(m.user_pool_bytes(), (total, total - 2 * page));
    let b = m.duplicate(&a).unwrap();
    assert_eq!(m.user_pool_bytes(), (total, total - 4 * page));
    m.destroy(b);
    assert_eq!(m.user_pool_bytes(), (total, total - 2 * page));
    m.destroy(a);
    assert_eq!(m.user_pool_bytes(), (total, total));
}

#[test]
fn migration_retires_the_local_root_and_blocks_edits_until_collection() {
    let (mut m, a) = mapped(1);
    assert_eq!(m.free_cpus(), 1);
    m.start_workers(4);
    assert_eq!(m.free_cpus(), 0b1111);
    let b = m.duplicate(&a).unwrap();
    let mut ctx = m.bind(a, Registers::default());
    ctx.regs.x[1] = 472;
    let key = ctx.binding;
    assert!(!m.assign(ctx.choice(owner(1, 3)), ctx, 1).1);
    assert_eq!(m.free_cpus(), 0b1101);
    assert!(!m.mmu.active(key.slot));
    assert!(
        catch_unwind(AssertUnwindSafe(|| {
            m.authorize(&m.runs.held_for_test(1).1.space);
        }))
        .is_err()
    );
    assert!(catch_unwind(AssertUnwindSafe(|| m.park())).is_err());
    m.activate(&b);
    let ctx = m.bind(b, Registers::default());
    assert!(!m.assign(ctx.choice(owner(3, 2)), ctx, 1).1);
    assert_eq!(m.free_cpus(), 0b0101);
    assert!(m.collect(2).is_none());
    let (task, b, _) = m.collect(3).unwrap();
    assert_eq!(m.free_cpus(), 0b1101);
    assert_eq!(task, owner(3, 2));
    m.destroy(b.space);
    assert_eq!(m.available(), FRAMES - 1);
    let (task, a, _) = m.collect(1).unwrap();
    assert_eq!(task, owner(1, 3));
    assert!(!m.assign(a.choice(Recipient { cpu: 2, ..task }), a, 1).1);
    assert!(m.collect(1).is_none());
    let (task, a, _) = m.collect(2).unwrap();
    assert_eq!(task, owner(2, 3));
    assert_eq!(a.regs.x[1], 472);
    assert_eq!(a.binding, key);
    m.park();
    assert_eq!(m.free_cpus(), 1);
    m.destroy(a.space);
    m.assert_drained();
}

#[test]
fn sibling_registers_follow_a_shared_root_between_cpus() {
    let (mut m, space) = mapped(1);
    m.start_workers(3);
    let (mut first, space) = m.bind(space, Registers::default()).split();
    let mut other = m.thread(&space, Registers::default()).unwrap();
    assert_ne!(first.principal, other.principal);
    first.regs.tls = 41;
    other.regs.tls = 42;
    let independent = m.space().unwrap();
    assert!(m.assign(first.choice(owner(1, 0)), first.pair(space), 2).1);
    assert!(catch_unwind(AssertUnwindSafe(|| m.activate(&independent))).is_err());
    let (_, context, _) = m.collect(1).unwrap();
    let (first, space) = context.split();
    m.activate(&independent);
    assert!(m.assign(other.choice(owner(2, 1)), other.pair(space), 2).1);
    let (_, context, _) = m.collect(2).unwrap();
    let (other, space) = context.split();
    assert_eq!(first.regs.tls, 41);
    assert_eq!(other.regs.tls, 42);
    assert_eq!(first.binding, other.binding);
    m.destroy(independent);
    m.park();
    m.destroy(space);
    m.assert_drained();
}

#[test]
fn string_prefix_stops_at_the_count_or_nul_before_an_unmapped_page() {
    let (mut m, s) = mapped(1);
    let addr = VA + PAGE - 15;
    let mut buf = [0; 16];
    m.write(&s, addr, b"abcdefghijklmno").unwrap();
    assert_eq!(m.string_prefix(&s, addr, &mut buf[..15]), Ok(15));
    assert_eq!(&buf[..15], b"abcdefghijklmno");
    assert_eq!(m.string(&s, addr, &mut buf[..15]), Err(36));
    assert_eq!(m.string_prefix(&s, addr, &mut buf), Err(BAD_ADDRESS));
    m.write(&s, addr + 14, &[0]).unwrap();
    assert_eq!(m.string_prefix(&s, addr, &mut buf), Ok(14));
    assert_eq!(m.string(&s, addr, &mut buf), Ok(14));
    m.destroy(s);
}

#[test]
fn disjoint_frame_replacement_and_exclusive_scrub() {
    let mut m = bank();
    assert_eq!(m.exercise(), (0, 1, 0));
    let mut s = m.space().unwrap();
    m.map(&mut s, VA, VA + PAGE, Perm::Execute, b"executable")
        .unwrap();
    m.activate(&s);
    m.destroy(s);
    let (n, _, old, new) = m.check_reuse();
    assert_eq!(n, 1);
    assert!(new > old);
}

#[test]
fn control_and_frame_grants_are_independently_required() {
    let (mut m, mut s) = mapped(2);
    let left = m.lookup(&s, VA).unwrap();
    let right = m.lookup(&s, VA + PAGE).unwrap();
    assert!(m.allowed(s.key, left, true) && m.allowed(s.key, right, true));
    let other = m.space().unwrap();
    assert!(!m.allowed(other.key, left, false));
    m.activate(&other);
    assert_eq!(m.check(&s, VA, 1, false), Err(BAD_ADDRESS));
    m.activate(&s);
    let r = s.region(VA).unwrap();
    let pending = m.detach(&mut s, r, left);
    assert!(!m.allowed(s.key, left, false));
    assert!(m.allowed(s.key, right, true));
    assert!(!retirement::free(m.ledger.records()[left.frame]));
    assert_eq!(m.available(), FRAMES - 2);
    m.recycle(pending);
    assert_eq!(m.available(), FRAMES - 1);
    m.revoke_space(&s);
    // The frame dependency still exists for cleanup, yet a new user may
    // neither use it nor mint an authority for the slot during this cut.
    assert!(!m.allowed(s.key, right, false));
    assert_eq!(
        retirement::current(m.ledger.records()[right.frame]),
        Some(right)
    );
    let spare = m.space().unwrap();
    assert_ne!(spare.key.slot, s.key.slot);
    let old_key = s.key;
    m.drain(s);
    let mut new = m.space().unwrap();
    assert_eq!(new.key.slot, old_key.slot);
    assert_ne!(new.key, old_key);
    m.map(&mut new, VA + PAGE, VA + 2 * PAGE, Perm::Write, &[])
        .unwrap();
    let fresh = m.lookup(&new, VA + PAGE).unwrap();
    assert_eq!(fresh.frame, right.frame);
    assert_ne!(fresh.lease, right.lease);
    assert!(!m.allowed(new.key, right, false));
    assert!(!m.allowed(old_key, fresh, false));
    for s in [other, spare, new] {
        m.destroy(s)
    }
    m.assert_drained();
}

#[test]
fn partial_range_error_has_no_copy_and_no_permission_change() {
    let (mut m, mut s) = mapped(2);
    m.protect(&mut s, VA + PAGE, VA + 2 * PAGE, Perm::Read)
        .unwrap();
    m.write(&s, VA + PAGE - 1, b"Z").unwrap();
    assert_eq!(m.write(&s, VA + PAGE - 1, b"xx"), Err(BAD_ADDRESS));
    let mut data = [9u8; 2];
    m.read(&s, VA + PAGE - 1, &mut data).unwrap();
    assert_eq!(&data, b"Z\0");
    assert_eq!(m.read(&s, VA + 2 * PAGE - 1, &mut data), Err(BAD_ADDRESS));
    assert_eq!(&data, b"Z\0");
    assert_eq!(
        m.protect(&mut s, VA, VA + 3 * PAGE, Perm::None),
        Err(NO_MEMORY)
    );
    assert!(m.check(&s, VA, 1, true).is_ok());
    assert_eq!(m.check(&s, usize::MAX, 2, false), Err(BAD_ADDRESS));
    assert!(m.check(&s, usize::MAX, 0, true).is_ok());
    assert_eq!(m.check(&s, 0x0900_0000, 8, false), Err(BAD_ADDRESS));
    m.destroy(s);
}

#[test]
fn failed_maps_do_not_consume_a_frame_or_publish_a_prefix() {
    let (mut m, mut s) = mapped(1);
    let serial = m.serial;
    assert_eq!(
        m.map(&mut s, VA - PAGE, VA + PAGE, Perm::Write, &[]),
        Err(17)
    );
    assert_eq!(
        m.map(
            &mut s,
            VA + PAGE,
            VA + (FRAMES + 1) * PAGE,
            Perm::Write,
            &[]
        ),
        Err(NO_MEMORY)
    );
    assert_eq!(
        m.map(&mut s, 0x0a00_0000, 0x0a00_1000, Perm::Write, &[]),
        Err(22)
    );
    for device in (keruba_linux::elf::MAIN_END..INTERP_BASE).step_by(1 << 21) {
        assert_eq!(
            m.protect(&mut s, device, device + PAGE, Perm::Read),
            Err(22)
        );
    }
    assert_eq!(m.map(&mut s, 0, 0x10000, Perm::Write, &[]), Err(22));
    assert_eq!(m.serial, serial);
    assert_eq!(m.available(), FRAMES - 1);
    assert!(!m.mapped(&s, VA - PAGE));
    m.destroy(s);
}

#[test]
fn main_memory_must_stop_before_the_first_possible_mmio_page() {
    let mut m = bank();
    let mut s = m.space().unwrap();
    let end = keruba_linux::elf::MAIN_END;
    assert_eq!(
        m.map(&mut s, end - PAGE, end + PAGE, Perm::Read, &[]),
        Err(22)
    );
    for va in [
        0x0800_0000,
        0x0900_0000,
        end - PAGE,
        end,
        INTERP_BASE - PAGE,
    ] {
        let result = m.map(&mut s, va, va + PAGE, Perm::Read, b"here");
        if va < end {
            result.unwrap();
            m.activate(&s);
            let mut bytes = [0; 4];
            m.read(&s, va, &mut bytes).unwrap();
            assert_eq!(&bytes, b"here");
        } else {
            assert_eq!(result, Err(22));
        }
    }
    m.destroy(s);
    m.assert_drained();
}

#[test]
fn interpreter_relro_is_read_only_and_does_not_cross_the_device_hole() {
    let mut m = bank();
    let mut s = m.space().unwrap();
    let main = 0x0040_0000;
    for va in [main, INTERP_BASE] {
        m.map(&mut s, va, va + PAGE, Perm::Write, b"relocated")
            .unwrap();
    }
    m.activate(&s);
    for va in [main, INTERP_BASE] {
        m.protect(&mut s, va, va + PAGE, Perm::Read).unwrap();
        assert_eq!(m.write(&s, va, b"x"), Err(BAD_ADDRESS));
        assert_eq!(m.protect(&mut s, va, va + PAGE, Perm::Execute), Err(13));
        let mut data = [0; 9];
        m.read(&s, va, &mut data).unwrap();
        assert_eq!(&data, b"relocated");
    }
    m.destroy(s);
    m.assert_drained();
}

#[test]
fn file_tail_survives_fork_and_can_be_protected_replaced_and_unmapped() {
    let mut m = bank();
    let mut s = m.space().unwrap();
    let start = VA + REGION - PAGE;
    let tail = start + PAGE;
    let end = tail + 2 * PAGE;
    m.map_private(&mut s, start..end, Perm::Read, 3, false, |_| b"abc")
        .unwrap();
    assert_eq!(s.resident(), 1);
    assert_eq!(m.available(), FRAMES - 1);
    assert!(m.mapped(&s, tail));
    assert!(m.lookup(&s, tail).is_none());
    assert_eq!(
        m.file_fault(&s, tail + 1, false, false),
        Some(FileFault::BeyondEof)
    );
    assert_eq!(
        m.file_fault(&s, tail, true, false),
        Some(FileFault::Permission)
    );
    assert_eq!(
        m.file_fault(&s, tail, false, true),
        Some(FileFault::Permission)
    );
    assert_eq!(m.map(&mut s, tail, tail + PAGE, Perm::Write, &[]), Err(17));
    m.activate(&s);
    let mut data = [9; 4];
    m.read(&s, start, &mut data).unwrap();
    assert_eq!(&data, b"abc\0");
    assert_eq!(m.read(&s, tail - 1, &mut data), Err(BAD_ADDRESS));
    m.protect(&mut s, tail, tail + PAGE, Perm::None).unwrap();
    assert_eq!(
        m.protect(&mut s, tail, end + PAGE, Perm::Read),
        Err(NO_MEMORY)
    );
    assert!(m.mapped(&s, tail));
    assert_eq!(
        m.file_fault(&s, tail, false, false),
        Some(FileFault::Permission)
    );

    let mut child = m.duplicate(&s).unwrap();
    assert_eq!(child.resident(), 1);
    assert!(m.mapped(&child, tail));
    assert_eq!(
        s.pages(),
        PageStats {
            mapped: 3,
            resident: 1
        }
    );
    assert_eq!(child.pages(), s.pages());
    assert_eq!(m.lookup(&child, tail), None);
    assert_eq!(
        m.file_fault(&child, tail, false, false),
        Some(FileFault::Permission)
    );
    assert_eq!(
        m.file_fault(&child, tail + PAGE, false, false),
        Some(FileFault::BeyondEof)
    );
    m.protect(&mut child, tail, tail + PAGE, Perm::Write)
        .unwrap();
    assert_eq!(
        m.file_fault(&child, tail, true, false),
        Some(FileFault::BeyondEof)
    );
    assert_eq!(
        m.file_fault(&s, tail, true, false),
        Some(FileFault::Permission)
    );
    m.map_private(
        &mut child,
        tail..tail + PAGE,
        Perm::Write,
        PAGE,
        true,
        |_| &[],
    )
    .unwrap();
    m.activate(&child);
    assert_eq!(m.file_fault(&child, tail, false, false), None);
    assert_eq!(
        child.pages(),
        PageStats {
            mapped: 3,
            resident: 2
        }
    );
    m.read(&child, tail, &mut data).unwrap();
    assert_eq!(data, [0; 4]);
    m.unmap(&mut child, tail + PAGE, end).unwrap();
    assert!(!m.mapped(&child, tail + PAGE));
    assert_eq!(
        child.pages(),
        PageStats {
            mapped: 2,
            resident: 2
        }
    );
    assert_eq!(
        s.pages(),
        PageStats {
            mapped: 3,
            resident: 1
        }
    );
    assert_eq!(
        m.file_fault(&s, tail + PAGE, false, false),
        Some(FileFault::BeyondEof)
    );
    m.unmap(&mut s, tail, end).unwrap();
    assert!(s.region(tail).is_none());
    assert_eq!(
        s.pages(),
        PageStats {
            mapped: 1,
            resident: 1
        }
    );
    m.destroy(child);
    m.destroy(s);
    m.assert_drained();
}

#[test]
fn private_code_syncs_once_per_mapping_or_fork_including_hidden_text() {
    let (mut m, mut parent) = mapped(2);
    let data_only = m.duplicate(&parent).unwrap();
    m.destroy(data_only);
    assert_eq!(m.mmu.code_syncs, 0);
    let at = VA + REGION - PAGE;
    let end = at + 4 * PAGE;
    // Three resident pages across a table boundary and one file tail.
    m.map_private(&mut parent, at..end, Perm::Execute, 3 * PAGE, false, |_| {
        b"code"
    })
    .unwrap();
    assert_eq!(m.mmu.code_syncs, 1);
    m.protect(&mut parent, at, end, Perm::None).unwrap();
    let mut child = m.duplicate(&parent).unwrap();
    assert_eq!(m.mmu.code_syncs, 2);
    m.activate(&child);
    m.protect(&mut child, at, end, Perm::Execute).unwrap();
    for va in (at..end - PAGE).step_by(PAGE) {
        let mut bytes = [0; 4];
        m.read(&child, va, &mut bytes).unwrap();
        assert_eq!(bytes, *b"code");
    }
    // No new instructions were written by mprotect or a tail-only map.
    m.map_private(&mut child, end..end + PAGE, Perm::Execute, 0, false, |_| {
        b""
    })
    .unwrap();
    assert_eq!(m.mmu.code_syncs, 2);
    m.destroy(child);
    m.destroy(parent);
    m.assert_drained();
}

#[test]
fn hidden_text_retains_its_class_through_fork_and_remapping() {
    let mut m = bank();
    let mut parent = m.space().unwrap();
    m.activate(&parent);
    let at = VA + REGION - PAGE;
    let end = at + 2 * PAGE;
    // A short executable snapshot and a whole page beyond the file.
    m.map_private(&mut parent, at..end, Perm::Execute, 4, false, |_| b"code")
        .unwrap();
    let original = m.lookup(&parent, at).unwrap();
    m.protect(&mut parent, at, end, Perm::None).unwrap();
    let hidden = m.lookup(&parent, at).unwrap();
    assert_eq!(original.lease, hidden.lease);
    assert!(hidden.text && hidden.revision > original.revision);
    assert_eq!(
        m.file_fault(&parent, at + PAGE, false, false),
        Some(FileFault::Permission)
    );
    assert!(!m.allowed(parent.key, original, false));
    assert_eq!(m.check(&parent, at, 1, false), Err(BAD_ADDRESS));
    assert_eq!(m.protect(&mut parent, at, end, Perm::Write), Err(13));
    assert_eq!(m.lookup(&parent, at), Some(hidden));

    let mut child = m.duplicate(&parent).unwrap();
    m.activate(&child);
    for offset in [0, PAGE] {
        assert_eq!(
            m.protect(&mut child, at + offset, at + offset + PAGE, Perm::Write),
            Err(13)
        );
    }
    m.protect(&mut child, at, end, Perm::Read).unwrap();
    let mut bytes = [0; 4];
    m.read(&child, at, &mut bytes).unwrap();
    assert_eq!(bytes, *b"code");
    assert_eq!(m.protect(&mut child, at, end, Perm::Write), Err(13));
    m.protect(&mut child, at, end, Perm::Execute).unwrap();
    assert_eq!(
        m.file_fault(&child, at + PAGE, false, true),
        Some(FileFault::BeyondEof)
    );
    assert_eq!(m.lookup(&child, at).unwrap().perm, Perm::Execute);
    assert_eq!(m.lookup(&parent, at), Some(hidden));
    m.destroy(child);

    m.activate(&parent);
    m.map_private(&mut parent, at..end, Perm::None, PAGE, true, |_| b"")
        .unwrap();
    assert_eq!(m.protect(&mut parent, at, end, Perm::Execute), Err(13));
    m.protect(&mut parent, at, end, Perm::Write).unwrap();
    m.write(&parent, at, b"data").unwrap();
    assert_eq!(
        m.file_fault(&parent, at + PAGE, true, false),
        Some(FileFault::BeyondEof)
    );
    m.destroy(parent);
    m.assert_drained();
}

#[test]
fn mixed_protection_change_preflights_every_class_and_id() {
    let (mut m, mut s) = mapped(1);
    m.map(&mut s, VA + PAGE, VA + 2 * PAGE, Perm::Execute, b"text")
        .unwrap();
    m.protect(&mut s, VA, VA + 2 * PAGE, Perm::None).unwrap();
    let before = (m.lookup(&s, VA), m.lookup(&s, VA + PAGE));
    let serial = m.serial;
    assert_eq!(m.protect(&mut s, VA, VA + 2 * PAGE, Perm::Write), Err(13));
    assert_eq!(m.protect(&mut s, VA, VA + 2 * PAGE, Perm::Execute), Err(13));
    assert_eq!(m.serial, serial);
    m.serial = u64::MAX - 1;
    assert_eq!(
        m.protect(&mut s, VA, VA + 2 * PAGE, Perm::Read),
        Err(NO_MEMORY)
    );
    assert_eq!((m.lookup(&s, VA), m.lookup(&s, VA + PAGE)), before);
    assert_eq!(m.serial, u64::MAX - 1);
    m.destroy(s);
    m.assert_drained();
}

#[test]
fn fixed_replacement_retires_executable_effects_only_after_preflight() {
    let mut m = bank();
    let mut s = m.space().unwrap();
    m.map(&mut s, VA, VA + PAGE, Perm::Execute, b"sealed")
        .unwrap();
    let filler = VA + REGION;
    m.map(
        &mut s,
        filler,
        filler + (FRAMES - 1) * PAGE,
        Perm::Write,
        &[],
    )
    .unwrap();
    let old = m.lookup(&s, VA).unwrap();
    assert_eq!(m.available(), 0);
    assert_eq!(
        m.map_private(
            &mut s,
            VA..VA + 2 * PAGE,
            Perm::Write,
            2 * PAGE,
            true,
            |_| &[]
        ),
        Err(NO_MEMORY)
    );
    m.serial = u64::MAX - 1;
    assert_eq!(
        m.map_private(&mut s, VA..VA + PAGE, Perm::Write, PAGE, true, |_| &[]),
        Err(NO_MEMORY)
    );
    assert_eq!(m.lookup(&s, VA), Some(old));
    assert_eq!(m.retired, 0);
    assert_eq!(m.serial, u64::MAX - 1);
    assert!(!m.mapped(&s, VA + PAGE));
    assert_eq!(m.protect(&mut s, VA, VA + PAGE, Perm::Write), Err(13));

    m.serial = u64::MAX - 2;
    m.map_private(&mut s, VA..VA + PAGE, Perm::Write, PAGE, true, |_| &[])
        .unwrap();
    assert_eq!(m.retired, 1);
    assert!(!m.allowed(s.key, old, false));
    let fresh = m.lookup(&s, VA).unwrap();
    assert_eq!(fresh.frame, old.frame);
    assert!(fresh.lease > old.lease);
    m.activate(&s);
    let mut data = [9; 6];
    m.read(&s, VA, &mut data).unwrap();
    assert_eq!(data, [0; 6]);
    m.write(&s, VA, b"private").unwrap();
    m.destroy(s);
    m.assert_drained();
}

#[test]
fn exact_receipt_must_match_before_any_reuse() {
    let (mut m, mut s) = mapped(1);
    let old = m.lookup(&s, VA).unwrap();
    m.protect(&mut s, VA, VA + PAGE, Perm::Read).unwrap();
    let current = m.lookup(&s, VA).unwrap();
    assert!(current.revision > old.revision);
    assert_eq!(current.lease, old.lease);
    m.mmu.forged = Some(old);
    let failed = catch_unwind(AssertUnwindSafe(|| m.unmap(&mut s, VA, VA + PAGE)));
    assert!(failed.is_err());
    assert!(!m.allowed(s.key, old, false));
    assert!(!m.allowed(s.key, current, false));
    assert!(!retirement::free(m.ledger.records()[current.frame]));
    assert_eq!(m.available(), FRAMES - 1);
}

#[test]
fn failed_scrub_cannot_publish_reuse() {
    let (mut m, mut s) = mapped(1);
    let e = m.lookup(&s, VA).unwrap();
    m.mmu.dirty = Some(e.frame);
    let failed = catch_unwind(AssertUnwindSafe(|| m.unmap(&mut s, VA, VA + PAGE)));
    assert!(failed.is_err());
    assert!(!m.allowed(s.key, e, false));
    assert!(!retirement::free(m.ledger.records()[e.frame]));
    assert_eq!(m.available(), FRAMES - 1);
}

#[test]
fn fork_preserves_hidden_data_without_usable_aliases() {
    let (mut m, mut s) = mapped(1);
    m.protect(&mut s, VA, VA + PAGE, Perm::None).unwrap();
    let mut child = m.duplicate(&s).unwrap();
    assert_ne!(
        m.lookup(&s, VA).unwrap().frame,
        m.lookup(&child, VA).unwrap().frame
    );
    let mut data = [0; 9];
    m.activate(&child);
    assert_eq!(m.read(&child, VA, &mut data), Err(BAD_ADDRESS));
    m.protect(&mut child, VA, VA + PAGE, Perm::Write).unwrap();
    m.read(&child, VA, &mut data).unwrap();
    assert_eq!(&data, b"old bytes");
    m.write(&child, VA, b"new bytes").unwrap();
    m.activate(&s);
    m.protect(&mut s, VA, VA + PAGE, Perm::Read).unwrap();
    m.read(&s, VA, &mut data).unwrap();
    assert_eq!(&data, b"old bytes");
    m.destroy(child);
    m.destroy(s);
    m.assert_drained();
}

#[test]
fn multi_region_exhaustion_and_recovery() {
    let mut m = bank();
    let mut s = m.space().unwrap();
    for i in 0..REGIONS {
        let va = VA + i * REGION;
        m.map(&mut s, va, va + PAGE, Perm::Write, &[]).unwrap()
    }
    let next = VA + REGIONS * REGION;
    assert_eq!(
        m.map(&mut s, next, next + PAGE, Perm::Read, &[]),
        Err(NO_MEMORY)
    );
    m.unmap(&mut s, VA, VA + PAGE).unwrap();
    m.map(&mut s, next, next + PAGE, Perm::Read, &[]).unwrap();
    m.destroy(s);
    m.assert_drained()
}

#[test]
fn space_reserves_both_identities_without_leaving_a_slot_on_exhaustion() {
    let mut m = bank();
    m.serial = u64::MAX - 1;
    assert!(matches!(m.space(), Err(NO_MEMORY)));
    assert_eq!(m.serial, u64::MAX - 1);
    m.assert_drained();

    m.serial = u64::MAX - 2;
    let s = m.space().unwrap();
    assert_eq!(s.key.generation, u64::MAX - 1);
    let ctx = m.bind(s, Registers::default());
    assert_eq!(ctx.principal, u64::MAX);
    assert_eq!(ctx.binding, ctx.space.key);
    assert_eq!(m.serial, u64::MAX);
    assert!(matches!(m.space(), Err(NO_MEMORY)));
    m.destroy(ctx.space);
    m.assert_drained();
}

#[test]
fn map_exhaustion_does_not_attach_a_region_or_publish_a_prefix() {
    let mut m = bank();
    let mut s = m.space().unwrap();
    m.serial = u64::MAX - 3;
    let start = VA + REGION - PAGE;
    let end = start + 2 * PAGE;
    assert_eq!(
        m.map(&mut s, start, end, Perm::Write, b"would be visible"),
        Err(NO_MEMORY)
    );
    assert_eq!(m.serial, u64::MAX - 3);
    assert_eq!(m.available(), FRAMES);
    assert_eq!(s.resident, 0);
    assert!(s.regions.iter().all(|region| region.base == EMPTY));
    assert!(!m.mapped(&s, start));
    assert!(!m.mapped(&s, start + PAGE));

    m.serial = u64::MAX - 4;
    m.map(&mut s, start, end, Perm::Write, b"complete").unwrap();
    assert_eq!(m.serial, u64::MAX);
    assert_eq!(s.resident, 2);
    let first = m.lookup(&s, start).unwrap();
    let last = m.lookup(&s, start + PAGE).unwrap();
    assert_eq!((first.lease, first.revision), (u64::MAX - 3, u64::MAX - 2));
    assert_eq!((last.lease, last.revision), (u64::MAX - 1, u64::MAX));
    m.destroy(s);
    m.assert_drained();
}

#[test]
fn protect_reserves_only_changed_revisions_before_any_withdrawal() {
    let (mut m, mut s) = mapped(3);
    m.protect(&mut s, VA + PAGE, VA + 2 * PAGE, Perm::Read)
        .unwrap();
    let before: [Effect; 3] = std::array::from_fn(|i| m.lookup(&s, VA + i * PAGE).unwrap());
    m.serial = u64::MAX - 1;
    assert_eq!(
        m.protect(&mut s, VA, VA + 3 * PAGE, Perm::Read),
        Err(NO_MEMORY)
    );
    assert_eq!(m.serial, u64::MAX - 1);
    assert_eq!(
        before,
        std::array::from_fn(|i| m.lookup(&s, VA + i * PAGE).unwrap())
    );
    assert!(m.allowed(s.key, before[0], true));
    assert!(m.allowed(s.key, before[2], true));

    m.serial = u64::MAX - 2;
    m.protect(&mut s, VA, VA + 3 * PAGE, Perm::Read).unwrap();
    assert_eq!(m.lookup(&s, VA + PAGE), Some(before[1]));
    assert_eq!(m.lookup(&s, VA).unwrap().revision, u64::MAX - 1);
    assert_eq!(m.lookup(&s, VA + 2 * PAGE).unwrap().revision, u64::MAX);
    assert_eq!(m.serial, u64::MAX);
    assert_eq!(m.protect(&mut s, VA, VA + 3 * PAGE, Perm::Read), Ok(()));
    m.destroy(s);
    m.assert_drained();
}

#[test]
fn duplicate_exhaustion_leaves_the_active_root_and_all_ledgers_intact() {
    let (mut m, s) = mapped(2);
    let other = m.space().unwrap();
    m.activate(&other);
    let slots = m.live;
    let frames = m.available();
    let effect = m.lookup(&s, VA).unwrap();
    m.serial = u64::MAX - 5;
    assert!(matches!(m.duplicate(&s), Err(NO_MEMORY)));
    assert!(m.mmu.active(other.key.slot));
    assert_eq!(m.serial, u64::MAX - 5);
    assert_eq!(m.live, slots);
    assert_eq!(m.available(), frames);
    assert_eq!(m.lookup(&s, VA), Some(effect));

    m.serial = u64::MAX - 6;
    let child = m.duplicate(&s).unwrap();
    assert_eq!(child.resident, s.resident);
    assert_eq!(m.serial, u64::MAX);
    let child = m.bind(child, Registers::default());
    assert_eq!(child.principal, u64::MAX - 4);
    m.destroy(child.space);
    m.destroy(s);
    m.destroy(other);
    m.assert_drained();
}

#[test]
fn replacement_at_identity_exhaustion_keeps_the_original_principal() {
    let (mut m, s) = mapped(1);
    let mut ctx = m.bind(s, Registers::default());
    let principal = ctx.principal;
    let old_key = ctx.binding;
    let new = m.space().unwrap();
    let new_key = new.key;
    m.serial = u64::MAX;
    let mut regs = Registers::default();
    regs.pc = VA;
    m.replace(&mut ctx, new, regs);
    assert_eq!(ctx.principal, principal);
    assert_eq!(ctx.binding, new_key);
    assert_eq!(ctx.regs.pc, VA);
    assert_eq!(m.serial, u64::MAX);
    assert!(authority::vacant(m.live[old_key.slot]));
    assert!(authority::live(m.live[new_key.slot], new_key));
    m.destroy(ctx.space);
    m.assert_drained();
}

#[test]
fn zero_length_uses_no_active_root_and_top_byte_is_the_last_accessible_one() {
    let mut m = bank();
    let mut s = m.space().unwrap();
    assert_eq!(m.read(&s, usize::MAX, &mut []), Ok(()));
    assert_eq!(m.write(&s, usize::MAX, &[]), Ok(()));
    assert_eq!(m.check(&s, 0, 1, false), Err(BAD_ADDRESS));

    m.map(&mut s, LIMIT - PAGE, LIMIT, Perm::Write, &[])
        .unwrap();
    m.activate(&s);
    assert_eq!(m.write(&s, LIMIT - 1, b"A"), Ok(()));
    assert_eq!(m.write(&s, LIMIT - 1, b"BC"), Err(BAD_ADDRESS));
    assert_eq!(m.check(&s, LIMIT, 1, false), Err(BAD_ADDRESS));
    assert_eq!(m.check(&s, usize::MAX - 1, 2, false), Err(BAD_ADDRESS));
    let mut byte = [0];
    m.read(&s, LIMIT - 1, &mut byte).unwrap();
    assert_eq!(byte, [b'A']);
    m.destroy(s);
}

#[test]
fn unaligned_range_checks_every_page_and_excludes_the_end_page() {
    let (mut m, mut s) = mapped(3);
    m.protect(&mut s, VA + PAGE, VA + 2 * PAGE, Perm::None)
        .unwrap();
    let start = VA + PAGE - 1;
    assert_eq!(m.write(&s, start, b"A"), Ok(()));
    assert_eq!(m.check(&s, start, 2, false), Err(BAD_ADDRESS));
    assert_eq!(m.check(&s, start, PAGE + 2, false), Err(BAD_ADDRESS));
    assert_eq!(m.write(&s, start, &[b'X'; PAGE + 2]), Err(BAD_ADDRESS));
    let mut byte = [0];
    m.read(&s, start, &mut byte).unwrap();
    assert_eq!(byte, [b'A']);
    m.read(&s, VA + 2 * PAGE, &mut byte).unwrap();
    assert_eq!(byte, [0]);

    m.protect(&mut s, VA + PAGE, VA + 2 * PAGE, Perm::Read)
        .unwrap();
    assert_eq!(m.check(&s, start, PAGE + 2, false), Ok(()));
    assert_eq!(m.check(&s, start, PAGE + 2, true), Err(BAD_ADDRESS));
    m.destroy(s);
}

// Immutable translation snapshot with a log of pages requested by the range walk.
struct Snapshot {
    active: usize,
    leaves: [Option<access::Observation>; 3],
    looked_up: std::cell::RefCell<Vec<usize>>,
    active_calls: std::cell::Cell<usize>,
}
impl access::PageSource for Snapshot {
    fn active(&self, slot: usize) -> bool {
        self.active_calls.set(self.active_calls.get() + 1);
        slot == self.active
    }
    fn lookup(&self, page: usize) -> Option<access::Observation> {
        self.looked_up.borrow_mut().push(page);
        page.checked_sub(VA)
            .filter(|offset| offset % PAGE == 0)
            .and_then(|offset| self.leaves.get(offset / PAGE).copied().flatten())
    }
}

#[test]
fn access_walk_uses_real_authority_and_only_the_pages_in_range() {
    let (mut m, mut s) = mapped(3);
    m.protect(&mut s, VA + PAGE, VA + 2 * PAGE, Perm::Read)
        .unwrap();
    let mut pages = Snapshot {
        active: s.key.slot,
        leaves: std::array::from_fn(|i| {
            m.lookup(&s, VA + i * PAGE)
                .map(access::Observation::Private)
        }),
        looked_up: Default::default(),
        active_calls: Default::default(),
    };
    let slots = m.live;
    let records = m.ledger.records();
    let key = s.key;
    let check =
        |p: &Snapshot, addr, len, write| access::permits(p, &slots, records, key, addr, len, write);

    assert!(check(&pages, VA, PAGE, true));
    assert_eq!(*pages.looked_up.borrow(), [VA]);
    pages.looked_up.borrow_mut().clear();
    assert!(check(&pages, VA + PAGE - 1, PAGE + 2, false));
    assert_eq!(*pages.looked_up.borrow(), [VA, VA + PAGE, VA + 2 * PAGE]);
    pages.looked_up.borrow_mut().clear();
    assert!(!check(&pages, VA + PAGE - 1, PAGE + 2, true));
    assert_eq!(*pages.looked_up.borrow(), [VA, VA + PAGE]);
    pages.looked_up.borrow_mut().clear();
    pages.leaves[0] = pages.leaves[1];
    assert!(!check(&pages, VA, 1, false));
    pages.leaves[0] = m.lookup(&s, VA).map(access::Observation::Private);
    pages.looked_up.borrow_mut().clear();
    pages.leaves[2] = None;
    assert!(!check(&pages, VA + PAGE - 1, PAGE + 2, false));
    assert_eq!(*pages.looked_up.borrow(), [VA, VA + PAGE, VA + 2 * PAGE]);
    pages.looked_up.borrow_mut().clear();
    pages.active_calls.set(0);
    assert!(check(&pages, usize::MAX, 0, true));
    assert_eq!(pages.active_calls.get(), 0);
    assert!(pages.looked_up.borrow().is_empty());
    assert!(!check(&pages, usize::MAX, 2, false));
    assert_eq!(pages.active_calls.get(), 0);
    assert!(pages.looked_up.borrow().is_empty());
    m.destroy(s);
}

#[test]
fn access_rejects_inactive_wrong_space_and_out_of_range_records() {
    let (mut m, s) = mapped(1);
    let effect = m.lookup(&s, VA).unwrap();
    let mut pages = Snapshot {
        active: s.key.slot,
        leaves: [Some(access::Observation::Private(effect)), None, None],
        looked_up: Default::default(),
        active_calls: Default::default(),
    };
    let key = s.key;
    let slots = m.live;
    let records = m.ledger.records();
    let read = |pages: &Snapshot, slots: &[Authority], records: &[retirement::Record], key| {
        access::permits(pages, slots, records, key, VA, 1, false)
    };
    assert!(access::permits(&pages, &slots, records, key, VA, 1, true));
    pages.active = usize::MAX;
    assert!(!read(&pages, &slots, records, key));
    pages.active = key.slot;
    assert!(!read(&pages, &slots[..key.slot], records, key));
    let wrong = SpaceKey {
        generation: key.generation + 1,
        ..key
    };
    assert!(!read(&pages, &slots, records, wrong));
    assert!(!read(&pages, &slots, &records[..effect.frame], key));
    pages.leaves[0] = Some(access::Observation::Private(Effect {
        frame: records.len(),
        ..effect
    }));
    assert!(!read(&pages, &slots, records, key));
    m.destroy(s);
}

#[test]
fn access_checks_alias_kind_direction_and_exact_address_space() {
    use access::{Alias, AliasKind, Observation};

    let (mut m, s) = mapped(1);
    let key = s.key;
    let mut pages = Snapshot {
        active: key.slot,
        leaves: [m.lookup(&s, VA).map(Observation::Private), None, None],
        looked_up: Default::default(),
        active_calls: Default::default(),
    };
    let check = |pages: &Snapshot, write| {
        access::permits(
            pages,
            &m.live,
            m.ledger.records(),
            key,
            VA + PAGE - 1,
            2,
            write,
        )
    };
    let mut alias = Alias {
        kind: AliasKind::Text,
        space: key,
        va: VA + PAGE,
        perm: Perm::Execute,
    };
    for (kind, perm, readable, writable) in [
        (AliasKind::Text, Perm::Execute, true, false),
        (AliasKind::Text, Perm::Write, false, false),
        (AliasKind::Anonymous, Perm::Write, true, true),
        (AliasKind::Anonymous, Perm::Execute, false, false),
        (AliasKind::File, Perm::Read, true, false),
        (AliasKind::File, Perm::None, false, false),
    ] {
        alias.kind = kind;
        alias.perm = perm;
        pages.leaves[1] = Some(Observation::Alias(alias));
        assert_eq!(check(&pages, false), readable);
        assert_eq!(check(&pages, true), writable);
    }
    let alias = Alias {
        perm: Perm::Write,
        ..alias
    };
    for wrong in [
        Alias { va: VA, ..alias },
        Alias {
            space: SpaceKey {
                slot: key.slot + 1,
                ..key
            },
            ..alias
        },
        Alias {
            space: SpaceKey {
                generation: key.generation + 1,
                ..key
            },
            ..alias
        },
    ] {
        pages.leaves[1] = Some(Observation::Alias(wrong));
        assert!(!check(&pages, false));
        assert!(!check(&pages, true));
    }
    m.destroy(s);
}

#[test]
fn no_access_anonymous_reservation_survives_fork_and_replacement() {
    let (mut m, mut s) = mapped(1);
    let end = VA + (FRAMES + 2) * PAGE;
    m.map_anonymous(&mut s, VA..end, Perm::None, true).unwrap();
    assert_eq!(m.available(), FRAMES);
    assert!(m.mapped(&s, VA) && m.mapped(&s, end - 1));
    assert_eq!(
        m.file_fault(&s, VA, true, false),
        Some(FileFault::Permission)
    );
    assert_eq!(
        m.map_anonymous(&mut s, VA..end, Perm::Read, false),
        Err(NO_MEMORY)
    );
    assert_eq!(
        m.map_anonymous(&mut s, VA..VA + PAGE, Perm::None, false),
        Err(17)
    );
    m.protect(&mut s, VA, end, Perm::None).unwrap();
    let mut child = m.duplicate(&s).unwrap();
    assert_eq!(m.available(), FRAMES);
    // Demand for the whole range exceeds capacity, but the child can
    // still enable the last two pages in a different region.
    assert_eq!(m.protect(&mut child, VA, end, Perm::Read), Err(NO_MEMORY));
    assert_eq!(m.available(), FRAMES);
    assert_eq!(m.protect(&mut child, VA, VA + PAGE, Perm::Execute), Err(13));
    m.protect(&mut child, end - 2 * PAGE, end, Perm::Write)
        .unwrap();
    assert_eq!(m.available(), FRAMES - 2);
    m.activate(&child);
    let mut bytes = [9; 8];
    m.read(&child, end - PAGE - 4, &mut bytes).unwrap();
    assert_eq!(bytes, [0; 8]);
    m.write(&child, end - 5, b"child").unwrap();
    m.protect(&mut child, end - PAGE, end, Perm::None).unwrap();
    m.protect(&mut child, end - PAGE, end, Perm::Read).unwrap();
    m.read(&child, end - 5, &mut bytes[..5]).unwrap();
    assert_eq!(&bytes[..5], b"child");
    // File holes installed over these slots must lose the zero marker.
    m.map_private(
        &mut child,
        VA..VA + PAGE,
        Perm::None,
        0,
        true,
        |_| unreachable!(),
    )
    .unwrap();
    m.protect(&mut child, VA, VA + PAGE, Perm::Read).unwrap();
    assert_eq!(
        m.file_fault(&child, VA, false, false),
        Some(FileFault::BeyondEof)
    );
    m.activate(&s);
    assert_eq!(m.check(&s, end - 1, 1, false), Err(BAD_ADDRESS));
    m.protect(&mut s, end - PAGE, end, Perm::Read).unwrap();
    m.read(&s, end - 5, &mut bytes[..5]).unwrap();
    assert_eq!(bytes, [0; 8]);
    m.destroy(child);
    m.destroy(s);
    assert_eq!(m.available(), FRAMES);
}

#[test]
fn protect_reserves_new_and_existing_page_identities_together() {
    let (mut m, mut s) = mapped(1);
    let next = VA + PAGE;
    let end = next + PAGE;
    m.map_anonymous(&mut s, next..end, Perm::None, false)
        .unwrap();
    m.serial = u64::MAX - 2;
    assert_eq!(m.protect(&mut s, VA, end, Perm::Read), Err(NO_MEMORY));
    assert_eq!(m.available(), FRAMES - 1);
    assert_eq!(m.check(&s, VA, 1, true), Ok(()));
    assert_eq!(m.check(&s, next, 1, false), Err(BAD_ADDRESS));
    assert_eq!(m.serial, u64::MAX - 2);
    m.serial -= 1;
    m.protect(&mut s, VA, end, Perm::Read).unwrap();
    assert_eq!(m.serial, u64::MAX);
    assert_eq!(m.available(), FRAMES - 2);
    m.destroy(s);
}

#[test]
fn sparse_whole_window_and_fragmented_reservations_do_not_need_leaf_tables() {
    let mut m = bank();
    let mut s = m.space().unwrap();
    m.activate(&s);
    let serial = m.serial;
    let start = crate::vm::START;
    let end = crate::vm::END;
    m.map_anonymous(&mut s, start..end, Perm::None, false)
        .unwrap();
    assert_eq!(
        s.pages(),
        PageStats {
            mapped: (end - start) / PAGE,
            resident: 0
        }
    );
    assert!(s.regions.iter().all(|r| r.base == EMPTY));
    assert_eq!(m.available(), FRAMES);
    assert_eq!(m.serial, serial);
    for va in [start, start + 63 * PAGE, start + 64 * PAGE, end - PAGE] {
        assert!(m.mapped(&s, va) && m.mapped(&s, va + PAGE - 1));
        assert_eq!(
            m.file_fault(&s, va, false, false),
            Some(FileFault::Permission)
        );
        assert_eq!(m.check(&s, va, 1, false), Err(BAD_ADDRESS));
        assert_eq!(m.check(&s, va, 1, true), Err(BAD_ADDRESS));
        assert_eq!(
            m.map_anonymous(&mut s, va..va + PAGE, Perm::None, false),
            Err(17)
        );
    }
    assert!(!m.mapped(&s, start - 1) && !m.mapped(&s, end));
    m.unmap(&mut s, start + PAGE, end - PAGE).unwrap();
    for i in 1..=33 {
        let va = start + i * REGION;
        m.map_anonymous(&mut s, va..va + PAGE, Perm::None, false)
            .unwrap();
        assert!(m.mapped(&s, va));
    }
    assert_eq!(s.sparse, 35);
    assert!(s.regions.iter().all(|r| r.base == EMPTY));
    let slot = s.key.slot;
    let old = s.key.generation;
    m.destroy(s);
    let fresh = m.space().unwrap();
    assert_eq!(fresh.key.slot, slot);
    assert!(fresh.key.generation > old);
    assert_eq!(fresh.pages(), PageStats::EMPTY);
    assert!(!m.mapped(&fresh, start) && !m.mapped(&fresh, end - 1));
    m.destroy(fresh);
    m.assert_drained();
}

#[test]
fn sparse_activation_preflights_region_capacity_before_changing_the_first_page() {
    let mut m = bank();
    let mut s = m.space().unwrap();
    m.activate(&s);
    // 31 and then 32 occupied regions, plus a sparse page in region 33.
    for i in 0..REGIONS - 1 {
        let va = VA + i * REGION;
        m.map(&mut s, va, va + PAGE, Perm::Read, &[]).unwrap();
    }
    let last = VA + REGIONS * REGION - PAGE;
    let end = last + 3 * PAGE;
    m.map_anonymous(&mut s, last..end, Perm::None, false)
        .unwrap();
    let before = s.pages();
    let serial = m.serial;
    assert_eq!(m.protect(&mut s, last, end, Perm::Write), Err(NO_MEMORY));
    assert_eq!(m.serial, serial);
    assert_eq!(s.pages(), before);
    assert_eq!(s.sparse, 3);
    m.protect(&mut s, last, last + PAGE, Perm::Write).unwrap();
    m.write(&s, last, b"kept").unwrap();
    assert_eq!(s.pages().resident, REGIONS);
    let serial = m.serial;
    assert_eq!(m.protect(&mut s, last, end, Perm::Read), Err(NO_MEMORY));
    assert_eq!(m.serial, serial);
    assert_eq!(m.check(&s, last, 4, true), Ok(()));
    assert_eq!(m.check(&s, last + PAGE, 1, false), Err(BAD_ADDRESS));
    assert_eq!(s.sparse, 2);
    assert_eq!(
        m.map_anonymous(&mut s, last..end, Perm::Write, true),
        Err(NO_MEMORY)
    );
    let mut buf = [0; 4];
    m.read(&s, last, &mut buf).unwrap();
    assert_eq!(&buf, b"kept");
    m.unmap(&mut s, VA, VA + PAGE).unwrap();
    m.protect(&mut s, last, end, Perm::Read).unwrap();
    assert_eq!(s.sparse, 0);
    assert_eq!(m.check(&s, last, 1, true), Err(BAD_ADDRESS));
    m.read(&s, last + PAGE, &mut buf).unwrap();
    assert_eq!(buf, [0; 4]);
    m.destroy(s);
    m.assert_drained();
}

#[test]
fn sparse_partial_replacement_preserves_holes_and_fork_snapshots() {
    let mut m = bank();
    let mut s = m.space().unwrap();
    m.activate(&s);
    let end = VA + 96 * 1024 * 1024;
    m.map_anonymous(&mut s, VA..end, Perm::None, false).unwrap();
    let mid = VA + REGION - PAGE;
    m.protect(&mut s, mid, mid + 2 * PAGE, Perm::Write).unwrap();
    m.write(&s, mid + PAGE - 2, b"seen").unwrap();
    m.protect(&mut s, mid, mid + 2 * PAGE, Perm::None).unwrap();
    let mut child = m.duplicate(&s).unwrap();
    m.activate(&child);
    m.unmap(&mut child, mid + PAGE, mid + 2 * PAGE).unwrap();
    let serial = m.serial;
    assert_eq!(
        m.protect(&mut child, mid - PAGE, mid + 3 * PAGE, Perm::Read),
        Err(NO_MEMORY)
    );
    assert_eq!(m.serial, serial);
    assert!(m.sparse(&child, mid - PAGE));
    assert_eq!(m.check(&child, mid, 1, false), Err(BAD_ADDRESS));
    assert!(!m.mapped(&child, mid + PAGE));
    m.map_anonymous(&mut child, mid..mid + 2 * PAGE, Perm::None, true)
        .unwrap();
    m.protect(&mut child, mid, mid + 2 * PAGE, Perm::Read)
        .unwrap();
    let mut buf = [7; 4];
    m.read(&child, mid + PAGE - 2, &mut buf).unwrap();
    assert_eq!(buf, [0; 4]);
    m.activate(&s);
    m.protect(&mut s, mid, mid + 2 * PAGE, Perm::Read).unwrap();
    m.read(&s, mid + PAGE - 2, &mut buf).unwrap();
    assert_eq!(&buf, b"seen");
    m.destroy(child);
    m.destroy(s);
    m.assert_drained();
}

#[cfg(feature = "bootstrap")]
#[test]
fn developer_mappings_keep_the_supervisor_gap_and_recycle_directory_slots() {
    let mut m = bank();
    let mut s = m.space().unwrap();
    m.activate(&s);
    let low = 0x4000_0000 - PAGE;
    let high = crate::vm::START;
    let last = crate::vm::END - PAGE;
    for addr in [low, high, last] {
        m.map(&mut s, addr, addr + PAGE, Perm::Write, &[1]).unwrap();
    }
    for addr in [
        low + PAGE,
        0x6400_0000,
        0x8000_0000,
        high - PAGE,
        last + PAGE,
    ] {
        assert_eq!(m.map(&mut s, addr, addr + PAGE, Perm::Read, &[]), Err(22));
        assert!(!m.mapped(&s, addr));
        assert_eq!(m.read(&s, addr, &mut [0]), Err(BAD_ADDRESS));
    }
    assert!(!Memory::valid(low, high + PAGE));
    assert_eq!(m.read(&s, low + PAGE - 1, &mut [0; 2]), Err(BAD_ADDRESS));
    let saved = s.region(high).unwrap();
    let other = m.duplicate(&s).unwrap();
    m.unmap(&mut s, high, high + PAGE).unwrap();
    assert_eq!(s.region(high), None);
    assert!(m.mapped(&other, high));
    let next = high + REGION;
    m.map(&mut s, next, next + PAGE, Perm::Read, &[2]).unwrap();
    assert_eq!(s.region(next), Some(saved));
    assert!(!m.mapped(&s, high));
    assert_eq!(m.read(&s, high, &mut [0]), Err(BAD_ADDRESS));
    m.destroy(other);
    m.destroy(s);
    assert_eq!(m.available(), FRAMES);
}
