use super::*;
use crate::memory::{BAD_ADDRESS, test_bank};
use keruba_linux::vfs::{OpenOptions, ROOT, tmpfs::Options};

const VA: usize = 0x1800_0000;

fn file(ram: &mut [u8]) -> (Vfs<'_>, Node) {
    let mut fs = Vfs::new(ram);
    let covered = fs.mkdir(ROOT, b"run", 0o755, 0).unwrap();
    fs.mount_tmpfs(covered, b"tmpfs", 0, Options::parse(b"size=64K").unwrap())
        .unwrap();
    let node = fs
        .open(
            ROOT,
            b"run/seqnum",
            OpenOptions {
                write: true,
                read: true,
                create: true,
                mode: 0o600,
                ..OpenOptions::default()
            },
        )
        .unwrap();
    fs.fallocate_tmpfs(node, 0, 0, 24).unwrap();
    (fs, node)
}

fn mapping(node: Node, va: usize) -> Mapping {
    Mapping {
        range: va..va + PAGE,
        node,
        offset: 0,
        perm: Perm::Write,
        writable: true,
        replace: false,
    }
}

#[test]
fn memfd_aliases_share_offsets_and_retain_the_inode_after_close() {
    let mut ram = [0; PAGE * 3];
    let mut fs = Vfs::new(&mut ram);
    let node = fs.memfd(b"event", 0).unwrap().node();
    fs.truncate(node, 12).unwrap();
    let mut m = test_bank();
    let mut s = m.space().unwrap();
    m.activate(&s);
    let other = VA + PAGE;
    for va in [VA, other] {
        m.map_shared(&mut s, &mut fs, mapping(node, va)).unwrap();
    }
    assert_eq!(m.shared.used, 1);
    let first = m.shared_word(&s, VA + 4).unwrap();
    assert!(m.shared_word(&s, other + 4) == Some(first));
    assert!(m.shared_word(&s, other + 8) != Some(first));
    m.write(&s, VA + 4, b"send").unwrap();
    m.flush_shared(&mut fs, node, 4..8);
    assert_eq!(&fs.regular(node).unwrap()[4..8], b"send");
    fs.write(node, 4, b"recv", false).unwrap();
    m.update_shared(&fs, node, 4..8);
    fs.release(node).unwrap();
    m.unmap(&mut s, VA, VA + PAGE).unwrap();
    m.release_idle(&mut fs);
    let mut data = [0; 4];
    m.read(&s, other + 4, &mut data).unwrap();
    assert_eq!(&data, b"recv");
    assert!(fs.has_shared_pages(node));
    m.destroy(s);
    m.release_idle(&mut fs);
    assert_eq!(fs.stat(node), Err(2));
    fs.assert_drained();
    m.assert_drained();
}

#[test]
fn memfd_write_seals_distinguish_inherited_rights_and_new_readers() {
    use keruba_linux::vfs::memfd::*;
    let mut ram = [0; PAGE * 3];
    let mut fs = Vfs::new(&mut ram);
    let node = fs.memfd(b"queue", ALLOW_SEALING).unwrap().node();
    fs.truncate(node, 16).unwrap();
    let mut m = test_bank();
    let mut s = m.space().unwrap();
    m.activate(&s);
    let end = VA + PAGE;
    let reader = |va| Mapping {
        perm: Perm::Read,
        ..mapping(node, va)
    };
    m.map_shared(&mut s, &mut fs, reader(VA)).unwrap();
    let child = m.duplicate(&s).unwrap();
    assert!(m.has_shared_writer(node));
    let seal = |fs: &mut Vfs<'_>, m: &Memory, mask| {
        fs.add_memfd_seals(node, mask, m.has_shared_writer(node))
    };
    assert_eq!(seal(&mut fs, &m, SEAL_WRITE | SEAL_GROW), Err(16));
    assert_eq!(fs.memfd_seals(node), Ok(0));
    seal(&mut fs, &m, SEAL_FUTURE_WRITE).unwrap();
    assert_eq!(fs.write(node, 0, b"x", false), Err(1));
    assert_eq!(m.map_shared(&mut s, &mut fs, mapping(node, end)), Err(1));
    m.map_shared(&mut s, &mut fs, reader(end)).unwrap();
    assert_eq!(m.protect(&mut s, end, end + PAGE, Perm::Write), Err(13));
    m.protect(&mut s, VA, end, Perm::Write).unwrap();
    m.write(&s, VA, b"ok").unwrap();
    m.protect(&mut s, VA, end, Perm::None).unwrap();
    m.unmap(&mut s, VA, end).unwrap();
    assert!(m.has_shared_writer(node));
    assert_eq!(seal(&mut fs, &m, SEAL_WRITE), Err(16));
    m.destroy(child);
    assert!(!m.has_shared_writer(node));
    seal(&mut fs, &m, SEAL_WRITE).unwrap();
    assert_eq!(fs.memfd_seals(node), Ok(SEAL_WRITE | SEAL_FUTURE_WRITE));
    assert_eq!(m.map_shared(&mut s, &mut fs, mapping(node, VA)), Err(1));
    m.flush_shared(&mut fs, node, 0..2);
    assert_eq!(&fs.regular(node).unwrap()[..2], b"ok");
    m.destroy(s);
    m.release_idle(&mut fs);
    fs.release(node).unwrap();
    fs.assert_drained();
    m.assert_drained();
}

#[test]
fn futex_identity_survives_aliasing_but_not_recycling_an_anonymous_page() {
    let mut m = test_bank();
    let mut s = m.space().unwrap();
    m.map_shared_anonymous(&mut s, VA..VA + PAGE, Perm::Write, false)
        .unwrap();
    let first = m.shared_word(&s, VA + 4).unwrap();
    let other = m.duplicate(&s).unwrap();
    assert!(m.shared_word(&other, VA + 4) == Some(first));
    assert!(m.shared_word(&s, VA + 8) != Some(first));
    m.destroy(other);
    m.unmap(&mut s, VA, VA + PAGE).unwrap();
    m.map_shared_anonymous(&mut s, VA..VA + PAGE, Perm::Write, false)
        .unwrap();
    assert!(m.shared_word(&s, VA + 4).unwrap() != first);
    m.destroy(s);
    m.assert_drained();
}

#[test]
fn anonymous_shared_pages_survive_fork_and_scrub_on_last_unmap() {
    let mut m = test_bank();
    let mut parent = m.space().unwrap();
    m.activate(&parent);
    let pool = m.user_pool_bytes();
    m.map_shared_anonymous(&mut parent, VA..VA + 2 * PAGE, Perm::Write, false)
        .unwrap();
    let other = VA + 2 * PAGE;
    m.map_shared_anonymous(&mut parent, other..other + PAGE, Perm::Write, false)
        .unwrap();
    m.write(&parent, VA, b"one").unwrap();
    let mut data = [1; 3];
    m.read(&parent, other, &mut data).unwrap();
    assert_eq!(data, [0; 3]);
    let mut child = m.duplicate(&parent).unwrap();
    assert_eq!(m.user_pool_bytes(), pool);
    assert_eq!(m.shared.used, 3);
    assert_eq!(m.shared.write_reserved, 0);
    m.activate(&child);
    m.read(&child, VA, &mut data).unwrap();
    assert_eq!(&data, b"one");
    m.write(&child, VA, b"two").unwrap();
    // Protections are per-address-space even when the bytes are shared.
    m.protect(&mut child, VA, VA + PAGE, Perm::Read).unwrap();
    assert_eq!(m.write(&child, VA, b"bad"), Err(BAD_ADDRESS));
    m.activate(&parent);
    m.read(&parent, VA, &mut data).unwrap();
    assert_eq!(&data, b"two");
    m.write(&parent, VA, b"new").unwrap();
    m.unmap(&mut parent, VA, VA + PAGE).unwrap();
    m.destroy(parent);
    assert_eq!(m.shared.used, 3);
    m.activate(&child);
    m.read(&child, VA, &mut data).unwrap();
    assert_eq!(&data, b"new");
    let slot = m.alias(&child, VA).unwrap().index();
    m.unmap(&mut child, VA, VA + PAGE).unwrap();
    assert_eq!(m.shared.used, 2);
    assert!(!m.shared.pending);
    let mut raw = [0xff; PAGE];
    m.mmu.load_cache(slot, &mut raw);
    assert_eq!(raw, [0; PAGE]);
    m.map_shared_anonymous(&mut child, VA..VA + PAGE, Perm::None, false)
        .unwrap();
    assert_eq!(m.alias(&child, VA).unwrap().index(), slot);
    m.protect(&mut child, VA, VA + PAGE, Perm::Write).unwrap();
    m.read(&child, VA, &mut data).unwrap();
    assert_eq!(data, [0; 3]);
    m.destroy(child);
    m.assert_drained();
}

#[test]
fn anonymous_and_file_aliases_reuse_only_free_slots_and_sync_only_files() {
    let mut ram = [0; PAGE * 3];
    let (mut fs, node) = file(&mut ram);
    let mut m = test_bank();
    let mut s = m.space().unwrap();
    m.activate(&s);
    m.map_shared_anonymous(&mut s, VA..VA + PAGE, Perm::Write, false)
        .unwrap();
    m.write(&s, VA, b"ram").unwrap();
    m.map_shared(&mut s, &mut fs, mapping(node, VA + PAGE))
        .unwrap();
    m.write(&s, VA + PAGE, b"fs!").unwrap();
    assert_eq!((m.shared.used, m.shared.write_reserved), (2, 1));
    m.sync_mapping(&mut fs, &s, VA, VA + 2 * PAGE).unwrap();
    assert_eq!(&fs.regular(node).unwrap()[..3], b"fs!");
    m.unmap(&mut s, VA + PAGE, VA + 2 * PAGE).unwrap();
    assert!(m.shared.pending);
    // A file awaiting writeback is still occupied. It must not be reused.
    m.map_shared_anonymous(&mut s, VA + PAGE..VA + 2 * PAGE, Perm::Write, false)
        .unwrap();
    assert_eq!(m.shared.used, 3);
    m.release_idle(&mut fs);
    assert!(!fs.has_shared_pages(node));
    assert_eq!(
        (m.shared.used, m.shared.upper, m.shared.write_reserved),
        (2, 3, 0)
    );
    let mut data = [0; 3];
    m.read(&s, VA, &mut data).unwrap();
    assert_eq!(&data, b"ram");
    m.read(&s, VA + PAGE, &mut data).unwrap();
    assert_eq!(data, [0; 3]);
    m.destroy(s);
    fs.release(node).unwrap();
    fs.assert_drained();
    m.assert_drained();
}

#[test]
fn shared_anonymous_fixed_replacement_preflights_capacity_and_permissions() {
    let mut m = test_bank();
    let mut s = m.space().unwrap();
    m.activate(&s);
    let one = VA..VA + PAGE;
    m.map_shared_anonymous(&mut s, one.clone(), Perm::Write, false)
        .unwrap();
    m.write(&s, VA, b"old").unwrap();
    assert_eq!(
        m.map_shared_anonymous(&mut s, one.clone(), Perm::Read, false),
        Err(17)
    );
    assert_eq!(
        m.map_shared_anonymous(&mut s, one.clone(), Perm::Execute, true),
        Err(13)
    );
    let full = VA..VA + m.shared.capacity() * PAGE;
    assert_eq!(
        m.map_shared_anonymous(&mut s, full, Perm::Write, true),
        Err(NO_MEMORY)
    );
    let mut data = [0; 3];
    m.read(&s, VA, &mut data).unwrap();
    assert_eq!(&data, b"old");
    m.map_shared_anonymous(&mut s, one, Perm::Read, true)
        .unwrap();
    assert_eq!(m.shared.used, 1);
    m.read(&s, VA, &mut data).unwrap();
    assert_eq!(data, [0; 3]);
    m.destroy(s);
    m.assert_drained();
}

#[test]
fn plan_counts_each_file_offset_once_across_overlapping_aliases() {
    let mut ram = [0; PAGE * 10];
    let (mut fs, node) = file(&mut ram);
    let other = fs
        .open(
            ROOT,
            b"run/other",
            OpenOptions {
                read: true,
                write: true,
                create: true,
                mode: 0o600,
                ..OpenOptions::default()
            },
        )
        .unwrap();
    for n in [node, other] {
        fs.fallocate_tmpfs(n, 0, 0, (4 * PAGE) as i64).unwrap();
    }
    let mut m = test_bank();
    // Each of four offsets may be absent, read-only, or reserved through
    // an O_RDWR alias. Another file has a writer at every one of them.
    for layout in 0..3_usize.pow(4) {
        let mut s = m.space().unwrap();
        m.activate(&s);
        let mut resident = 0_u32;
        let mut writers = 0_u32;
        for i in [2, 0, 3, 1] {
            let va = VA + i * PAGE;
            let alias = |file, start, writable| Mapping {
                offset: i * PAGE,
                perm: Perm::Read,
                writable,
                ..mapping(file, start)
            };
            m.map_shared(&mut s, &mut fs, alias(other, va, true))
                .unwrap();
            let mode = layout / 3_usize.pow(i as u32) % 3;
            if mode == 0 {
                continue;
            }
            resident |= 1 << i;
            for page in [4, 8] {
                let map = alias(node, va + page * PAGE, mode == 2);
                m.map_shared(&mut s, &mut fs, map).unwrap();
            }
            if mode == 2 {
                writers |= 1 << i;
            }
        }
        assert_eq!(m.shared.used, 4 + resident.count_ones() as usize);
        assert_eq!(m.shared.write_reserved, 4 + writers.count_ones() as usize);
        for start in 0..4 {
            for end in start + 1..=4 {
                let plan = m.shared.plan(node, start * PAGE, end * PAGE);
                let requested = (1_u32 << end) - (1 << start);
                assert_eq!(plan.missing, (requested & !resident).count_ones() as usize);
                assert_eq!(
                    plan.writers_outside,
                    (writers & !requested).count_ones() as usize
                );
            }
        }
        m.destroy(s);
        m.release_idle(&mut fs);
        m.shared.assert_drained();
    }
}

#[test]
fn alias_plan_tracks_discontiguous_pages_and_new_writer_permissions() {
    let mut ram = [0; PAGE * 6];
    let (mut fs, node) = file(&mut ram);
    fs.fallocate_tmpfs(node, 0, 0, (PAGE * 5) as i64).unwrap();
    let mut m = test_bank();
    let mut s = m.space().unwrap();
    m.activate(&s);
    for i in [3, 1] {
        let map = Mapping {
            offset: i * PAGE,
            perm: Perm::Read,
            ..mapping(node, VA + i * PAGE)
        };
        m.map_shared(&mut s, &mut fs, map).unwrap();
    }
    let plan = m.shared.plan(node, PAGE, 5 * PAGE);
    assert_eq!(plan.missing, 2);
    assert_eq!(
        [plan.at(0), plan.at(1), plan.at(2), plan.at(3)],
        [Some(1), None, Some(0), None]
    );
    assert!(!m.shared.pages[0].user_writable && !m.shared.pages[1].user_writable);
    m.protect(&mut s, VA + PAGE, VA + 2 * PAGE, Perm::Write)
        .unwrap();
    m.write(&s, VA + PAGE, b"abc").unwrap();
    m.protect(&mut s, VA + PAGE, VA + 2 * PAGE, Perm::Read)
        .unwrap();
    assert!(!m.shared.pages[0].user_writable && m.shared.pages[1].user_writable);
    let full = Mapping {
        range: VA..VA + 5 * PAGE,
        perm: Perm::Read,
        replace: true,
        ..mapping(node, VA)
    };
    m.map_shared(&mut s, &mut fs, full).unwrap();
    assert_eq!(m.shared.used, 5);
    let mut bytes = [0; 3];
    m.read(&s, VA + PAGE, &mut bytes).unwrap();
    assert_eq!(&bytes, b"abc");
    m.destroy(s);
    m.release_idle(&mut fs);
    assert_eq!(&fs.regular(node).unwrap()[PAGE..PAGE + 3], b"abc");
    m.shared.assert_drained();
}

#[test]
fn shared_tail_and_aliases_keep_one_pinned_page_until_the_last_exit() {
    let mut ram = [0; PAGE * 3];
    let (mut fs, node) = file(&mut ram);
    let mut mem = test_bank();
    let mut space = mem.space().unwrap();
    mem.activate(&space);
    for va in [VA, VA + PAGE] {
        mem.map_shared(&mut space, &mut fs, mapping(node, va))
            .unwrap();
    }
    assert_eq!(mem.shared.used, 1);
    assert_eq!(space.resident(), 2);
    mem.write(&space, VA, b"one").unwrap();
    let mut out = [0; 3];
    mem.read(&space, VA + PAGE, &mut out).unwrap();
    assert_eq!(&out, b"one");
    mem.write(&space, VA + 24, b"tail").unwrap();
    mem.sync_mapping(&mut fs, &space, VA, VA + PAGE).unwrap();
    assert_eq!(fs.regular(node).unwrap().len(), 24);
    assert_eq!(&fs.regular(node).unwrap()[..3], b"one");
    let child = mem.duplicate(&space).unwrap();
    assert_eq!(child.resident(), 2);
    mem.destroy(space);
    mem.release_idle(&mut fs);
    assert!(fs.has_shared_pages(node));
    mem.activate(&child);
    mem.write(&child, VA + PAGE, b"two").unwrap();
    mem.destroy(child);
    mem.release_idle(&mut fs);
    assert!(!fs.has_shared_pages(node));
    assert_eq!(&fs.regular(node).unwrap()[..3], b"two");
    assert_eq!(fs.regular(node).unwrap().len(), 24);
    fs.release(node).unwrap();
    fs.assert_drained();
    mem.assert_drained();
}

#[test]
fn read_only_file_authority_applies_to_every_mixed_page_before_a_copy_or_protect() {
    let mut ram = [0; PAGE * 2];
    let (mut fs, node) = file(&mut ram);
    let mut mem = test_bank();
    let mut s = mem.space().unwrap();
    mem.activate(&s);
    mem.map(&mut s, VA, VA + PAGE, Perm::Write, &[]).unwrap();
    mem.write(&s, VA + PAGE - 1, b"a").unwrap();
    let mut map = mapping(node, VA + PAGE);
    map.writable = false;
    assert_eq!(mem.map_shared(&mut s, &mut fs, map), Err(13));
    assert!(!fs.has_shared_pages(node));
    mem.map_shared(
        &mut s,
        &mut fs,
        Mapping {
            perm: Perm::Read,
            writable: false,
            ..mapping(node, VA + PAGE)
        },
    )
    .unwrap();
    assert_eq!(mem.write(&s, VA + PAGE - 1, b"bc"), Err(BAD_ADDRESS));
    let mut bytes = [0; 2];
    mem.read(&s, VA + PAGE - 1, &mut bytes).unwrap();
    assert_eq!(&bytes, b"a\0");
    assert_eq!(mem.protect(&mut s, VA, VA + 2 * PAGE, Perm::Write), Err(13));
    assert_eq!(
        mem.protect(&mut s, VA + PAGE, VA + 2 * PAGE, Perm::Execute),
        Err(13)
    );
    assert_eq!(mem.check(&s, VA + PAGE, 1, true), Err(BAD_ADDRESS));
    mem.protect(&mut s, VA + PAGE, VA + 2 * PAGE, Perm::None)
        .unwrap();
    assert_eq!(mem.read(&s, VA + PAGE, &mut bytes), Err(BAD_ADDRESS));
    assert_eq!(mem.check(&s, usize::MAX, 2, false), Err(BAD_ADDRESS));
    assert_eq!(mem.check(&s, usize::MAX, 0, false), Ok(()));
    mem.destroy(s);
    mem.release_idle(&mut fs);
    fs.release(node).unwrap();
    fs.assert_drained();
    mem.assert_drained();
}

#[cfg(feature = "server-root")]
#[test]
fn mixed_copy_visits_all_four_page_kinds_before_touching_bytes() {
    let mut ram = [0; 3 * PAGE];
    let (mut fs, node) = file(&mut ram);
    fs.fallocate_tmpfs(node, 0, 0, PAGE as i64).unwrap();
    let mut m = test_bank();
    let mut space = m.space().unwrap();
    let anon = VA + PAGE;
    let file = anon + PAGE;
    let text = file + PAGE;
    m.activate(&space);
    m.map(&mut space, VA, anon, Perm::Write, &[]).unwrap();
    m.map_shared_anonymous(&mut space, anon..file, Perm::Write, false)
        .unwrap();
    m.map_shared(&mut space, &mut fs, mapping(node, file))
        .unwrap();
    assert!(
        m.map_text(&mut space, text..text + PAGE, ROOT, 0, b"TXT", false)
            .unwrap()
    );

    m.write(&space, anon - 1, b"pa").unwrap();
    m.write(&space, file - 1, b"sf").unwrap();
    m.write(&space, text - 1, b"F").unwrap();
    let start = anon - 1;
    let mut across = [0; 2 * PAGE + 4];
    m.read(&space, start, &mut across).unwrap();
    assert_eq!(&across[..2], b"pa");
    assert_eq!(&across[PAGE..PAGE + 2], b"sf");
    assert_eq!(&across[2 * PAGE..], b"FTXT");

    assert_eq!(m.write(&space, text - 1, b"no"), Err(BAD_ADDRESS));
    m.protect(&mut space, text, text + PAGE, Perm::None)
        .unwrap();
    across.fill(0xcc);
    assert_eq!(m.read(&space, start, &mut across), Err(BAD_ADDRESS));
    assert!(across.iter().all(|&byte| byte == 0xcc));
    m.protect(&mut space, text, text + PAGE, Perm::Read)
        .unwrap();
    m.read(&space, start, &mut across).unwrap();
    assert_eq!(&across[2 * PAGE..], b"FTXT");

    m.destroy(space);
    m.release_idle(&mut fs);
    fs.release(node).unwrap();
    fs.assert_drained();
    m.assert_drained();
}

#[test]
fn mixed_copy_observes_per_fork_permissions_and_last_file_alias_removal() {
    let mut ram = [0; 2 * PAGE];
    let (mut fs, node) = file(&mut ram);
    let mut m = test_bank();
    let mut parent = m.space().unwrap();
    let shared = VA + PAGE;
    let file = shared + PAGE;
    m.activate(&parent);
    m.map(&mut parent, VA, shared, Perm::Write, &[]).unwrap();
    m.map_shared_anonymous(&mut parent, shared..file, Perm::Write, false)
        .unwrap();
    m.map_shared(&mut parent, &mut fs, mapping(node, file))
        .unwrap();
    m.write(&parent, shared - 1, b"pa").unwrap();
    m.write(&parent, file - 1, b"sf").unwrap();

    let mut child = m.duplicate(&parent).unwrap();
    m.activate(&child);
    m.write(&child, shared - 1, b"qb").unwrap();
    m.protect(&mut child, file, file + PAGE, Perm::Read)
        .unwrap();
    assert_eq!(m.write(&child, file - 1, b"xx"), Err(BAD_ADDRESS));
    let mut pair = [0; 2];
    m.read(&child, file - 1, &mut pair).unwrap();
    assert_eq!(&pair, b"sf");
    m.unmap(&mut child, file, file + PAGE).unwrap();
    assert_eq!(m.read(&child, file - 1, &mut pair), Err(BAD_ADDRESS));
    assert_eq!(&pair, b"sf");

    m.activate(&parent);
    m.read(&parent, shared - 1, &mut pair).unwrap();
    assert_eq!(&pair, b"pb");
    m.write(&parent, file - 1, b"tg").unwrap();
    m.unmap(&mut parent, file, file + PAGE).unwrap();
    assert_eq!(m.write(&parent, file - 1, b"xx"), Err(BAD_ADDRESS));
    assert_eq!(m.read(&parent, file - 1, &mut pair[..1]), Ok(()));
    assert_eq!(pair[0], b't');

    m.release_idle(&mut fs);
    assert_eq!(fs.regular(node).unwrap()[0], b'g');
    assert!(!fs.has_shared_pages(node));
    m.destroy(child);
    m.destroy(parent);
    fs.release(node).unwrap();
    fs.assert_drained();
    m.assert_drained();
}

#[test]
fn fixed_replacements_clean_up_only_superseded_pages() {
    let mut ram = [0; PAGE * 3];
    let (mut fs, node) = file(&mut ram);
    let mut mem = test_bank();
    let mut s = mem.space().unwrap();
    mem.activate(&s);
    mem.map_shared(&mut s, &mut fs, mapping(node, VA)).unwrap();
    assert_eq!(fs.truncate(node, 0), Err(16));
    mem.write(&s, VA, b"store").unwrap();
    assert_eq!(mem.map_shared(&mut s, &mut fs, mapping(node, VA)), Err(17));
    let invalid = Mapping {
        offset: PAGE,
        replace: true,
        ..mapping(node, VA)
    };
    assert_eq!(mem.map_shared(&mut s, &mut fs, invalid), Err(95));
    mem.map_shared(
        &mut s,
        &mut fs,
        Mapping {
            replace: true,
            ..mapping(node, VA)
        },
    )
    .unwrap();
    mem.release_idle(&mut fs);
    assert_eq!(mem.shared.used, 1);
    let mut bytes = [0; 5];
    mem.read(&s, VA, &mut bytes).unwrap();
    assert_eq!(&bytes, b"store");
    mem.map_private(&mut s, VA..VA + PAGE, Perm::Write, PAGE, true, |_| b"local")
        .unwrap();
    mem.release_idle(&mut fs);
    assert_eq!(mem.shared.used, 0);
    assert_eq!(&fs.regular(node).unwrap()[..5], b"store");
    mem.read(&s, VA, &mut bytes).unwrap();
    assert_eq!(&bytes, b"local");
    fs.truncate(node, 0).unwrap();
    fs.release(node).unwrap();
    fs.assert_drained();
    mem.destroy(s);
    mem.assert_drained();
}

#[cfg(feature = "server-root")]
#[test]
fn immutable_text_keeps_exact_contents_permissions_and_fork_references() {
    let mut m = test_bank();
    let before = m.available();
    let mut s = m.space().unwrap();
    let end = VA + 2 * PAGE;
    let mut input = [b'x'; PAGE + 3];
    assert!(m.map_text(&mut s, VA..end, ROOT, 0, &input, false).unwrap());
    assert_eq!(m.available(), before);
    assert_eq!(s.resident(), 2);
    assert_eq!(s.sharing(1).aliases, s.sharing(1).snapshots);
    assert_eq!(m.shared.snapshots.used, 2);
    let first = m.alias(&s, VA).unwrap();
    assert_eq!(first.perm(), Perm::Execute);
    assert!(first.text_index().is_some());
    assert_eq!(m.map_text(&mut s, VA..end, ROOT, 0, &input, false), Err(17));
    let child = m.duplicate(&s).unwrap();
    assert_eq!(m.shared.snapshots.used, 2);
    m.activate(&s);
    assert!(m.executable(&s, VA));
    // AArch64 requires aligned instruction starts, x86 permits byte offsets.
    assert_eq!(m.executable(&s, VA + 1), cfg!(keruba_x86));
    assert_eq!(m.write(&s, VA, b"change"), Err(BAD_ADDRESS));
    assert_eq!(m.protect(&mut s, VA, end, Perm::Write), Err(13));
    m.protect(&mut s, VA, end, Perm::None).unwrap();
    assert_eq!(m.check(&s, VA, 1, false), Err(BAD_ADDRESS));
    m.protect(&mut s, VA, end, Perm::Read).unwrap();
    assert!(!m.executable(&s, VA));
    let mut bytes = [0xff; 8];
    m.read(&s, VA + PAGE - 2, &mut bytes).unwrap();
    assert_eq!(&bytes, b"xxxxx\0\0\0");
    m.protect(&mut s, VA, end, Perm::Execute).unwrap();
    assert!(m.executable(&s, VA));

    // Same node and offset, different last page. The new mapping reuses
    // only the unchanged page. The old bytes remain readable in the child.
    input[PAGE] = b'z';
    assert!(m.map_text(&mut s, VA..end, ROOT, 0, &input, true).unwrap());
    assert_eq!(m.alias(&s, VA), Some(first));
    assert_eq!(m.shared.snapshots.used, 3);
    m.read(&s, VA + PAGE, &mut bytes).unwrap();
    assert_eq!(&bytes, b"zxx\0\0\0\0\0");
    let mut fs = Vfs::new(&mut []);
    m.sync_mapping(&mut fs, &s, VA, end).unwrap();
    m.activate(&child);
    m.read(&child, VA + PAGE, &mut bytes).unwrap();
    assert_eq!(&bytes, b"xxx\0\0\0\0\0");
    m.destroy(child);
    assert_eq!(m.shared.snapshots.used, 2);
    m.activate(&s);
    m.map_anonymous(&mut s, VA..end, Perm::Write, true).unwrap();
    m.shared.snapshots.assert_drained();
    assert_eq!(m.available(), before - 2);
    assert!(!m.executable(&s, VA));
    m.destroy(s);
    m.shared.assert_drained();
}

#[cfg(feature = "server-root")]
#[test]
fn snapshot_capacity_failure_returns_pins_and_preserves_the_old_mapping() {
    let mut m = test_bank();
    let mut s = m.space().unwrap();
    let data = vec![0x31; PAGE * (TEXT_SLOTS - 1)];
    let end = VA + data.len();
    assert!(m.map_text(&mut s, VA..end, ROOT, 0, &data, false).unwrap());
    assert_eq!(m.shared.snapshots.used, TEXT_SLOTS - 1);
    assert!(m.map_text(&mut s, VA..end, ROOT, 0, &data, true).unwrap());
    let before = m.alias(&s, VA);
    let change = [0x77; PAGE * 2];
    assert!(
        !m.map_text(&mut s, VA..VA + PAGE * 2, ROOT, 0, &change, true)
            .unwrap()
    );
    assert_eq!(m.alias(&s, VA), before);
    assert_eq!(m.shared.snapshots.used, TEXT_SLOTS - 1);
    assert!(
        !m.map_text(&mut s, VA..VA + PAGE * 2, ROOT, 0, b"", true)
            .unwrap()
    );
    assert_eq!(m.alias(&s, VA), before);
    m.activate(&s);
    let mut got = [0; 4];
    m.read(&s, VA, &mut got).unwrap();
    assert_eq!(got, [0x31; 4]);
    m.destroy(s);
    m.shared.assert_drained();
}

#[cfg(feature = "server-root")]
#[test]
fn full_snapshot_store_shares_a_library_prefix_and_keeps_the_rest_private() {
    check_mixed_library(false);
}

#[cfg(feature = "server-root")]
#[test]
fn loader_can_replace_a_reservation_with_shared_text_and_a_private_tail() {
    check_mixed_library(true);
}

#[cfg(feature = "server-root")]
fn check_mixed_library(replace: bool) {
    use crate::memory::FileFault;
    let mut m = test_bank();
    let mut owner = m.space().unwrap();
    let mut client = m.space().unwrap();
    let free = m.available();
    let library = vec![0x35; TEXT_SLOTS * PAGE];
    assert!(
        m.map_text(&mut owner, VA..VA + library.len(), ROOT, 0, &library, false)
            .unwrap()
    );

    // Model an existing library whose writable segment was remapped by
    // the first loader. The second loader requests one longer span.
    let offset = library.len() - 2 * PAGE;
    let mut image = library[offset..].to_vec();
    image.extend_from_slice(&[0x73; PAGE + 3]);
    let start = VA + REGION - PAGE;
    let split = start + 2 * PAGE;
    let eof = split + 2 * PAGE;
    let end = eof + PAGE;
    if replace {
        m.map_anonymous(&mut client, start..end, Perm::None, false)
            .unwrap();
        assert_eq!(m.available(), free);
    }
    assert!(
        m.map_text(&mut client, start..end, ROOT, offset, &image, replace)
            .unwrap()
    );
    assert_eq!(m.alias(&client, start), m.alias(&owner, VA + offset));
    assert_eq!(
        m.alias(&client, start + PAGE),
        m.alias(&owner, VA + offset + PAGE)
    );
    assert!(m.alias(&client, split).is_none());
    assert_eq!(client.resident(), 4);
    assert_eq!(m.available(), free - 2);
    m.activate(&client);
    let mut got = [0; 4];
    m.read(&client, split - 2, &mut got).unwrap();
    assert_eq!(got, [0x35, 0x35, 0x73, 0x73]);
    m.read(&client, split + PAGE, &mut got).unwrap();
    assert_eq!(got, [0x73, 0x73, 0x73, 0]);
    assert!(m.executable(&client, split));
    assert_eq!(
        m.file_fault(&client, eof, false, true),
        Some(FileFault::BeyondEof)
    );
    assert_eq!(m.protect(&mut client, start, eof, Perm::Write), Err(13));
    assert_eq!(m.write(&client, split, b"x"), Err(BAD_ADDRESS));

    let child = m.duplicate(&client).unwrap();
    assert_eq!(m.available(), free - 4);
    m.map_anonymous(&mut client, split..eof, Perm::Write, true)
        .unwrap();
    m.write(&client, split, b"data").unwrap();
    m.destroy(owner);
    m.destroy(client);
    m.activate(&child);
    m.read(&child, split - 2, &mut got).unwrap();
    assert_eq!(got, [0x35, 0x35, 0x73, 0x73]);
    assert_eq!(m.shared.snapshots.used, 2);
    m.destroy(child);
    m.shared.assert_drained();
    assert_eq!(m.available(), free);
}

#[cfg(feature = "server-root")]
#[test]
fn failed_private_remainder_releases_new_and_reused_snapshot_pins() {
    let mut m = test_bank();
    let mut owner = m.space().unwrap();
    let mut client = m.space().unwrap();
    let free = m.available();
    let library = vec![0x34; PAGE * (TEXT_SLOTS - 1)];
    assert!(
        m.map_text(&mut owner, VA..VA + library.len(), ROOT, 0, &library, false)
            .unwrap()
    );
    // Page zero is present, page one takes the final snapshot slot and
    // page two requires a private mapping identity, which is exhausted.
    let mut request = [0x34; 3 * PAGE];
    request[PAGE..].fill(0x57);
    let mut occupied = m.space().unwrap();
    let end = VA + request.len();
    m.map_anonymous(&mut occupied, VA..end, Perm::Write, false)
        .unwrap();
    m.activate(&occupied);
    m.write(&occupied, VA, b"old").unwrap();
    m.write(&occupied, end - 4, b"tail").unwrap();
    m.serial = u64::MAX;
    assert_eq!(
        m.map_text(
            &mut client,
            VA..VA + request.len(),
            ROOT,
            0,
            &request,
            false
        ),
        Err(NO_MEMORY)
    );
    assert_eq!(client.resident(), 0);
    assert!((0..3).all(|i| !m.mapped(&client, VA + i * PAGE)));
    assert_eq!(m.shared.snapshots.used, TEXT_SLOTS - 1);
    assert_eq!(
        m.map_text(&mut occupied, VA..end, ROOT, 0, &request, true),
        Err(NO_MEMORY)
    );
    assert_eq!(m.shared.snapshots.used, TEXT_SLOTS - 1);
    assert_eq!(m.available(), free - 3);
    let mut got = [0; 4];
    m.read(&occupied, VA, &mut got).unwrap();
    assert_eq!(&got, b"old\0");
    m.read(&occupied, end - 4, &mut got).unwrap();
    assert_eq!(&got, b"tail");
    m.write(&occupied, VA, b"ok").unwrap();
    m.write(&occupied, end - 4, b"ok").unwrap();
    m.destroy(occupied);
    assert_eq!(m.available(), free);
    m.destroy(client);
    m.destroy(owner);
    m.shared.assert_drained();
}

#[cfg(feature = "server-root")]
#[test]
fn executable_span_shares_only_the_file_prefix_and_preserves_eof_faults() {
    use crate::memory::FileFault;
    let mut m = test_bank();
    let mut s = m.space().unwrap();
    let base = VA + REGION - PAGE;
    let tail = base + PAGE;
    let end = tail + PAGE * 3;
    let free = m.available();
    assert!(
        m.map_text(&mut s, base..end, ROOT, PAGE, b"elf", false)
            .unwrap()
    );
    m.activate(&s);
    assert_eq!(s.resident(), 1);
    let mut bytes = [1; 4];
    m.read(&s, base, &mut bytes).unwrap();
    assert_eq!(&bytes, b"elf\0");
    assert!(m.executable(&s, base));
    assert!(!m.executable(&s, tail));
    assert_eq!(
        m.file_fault(&s, tail, false, true),
        Some(FileFault::BeyondEof)
    );
    assert_eq!(
        m.file_fault(&s, end - 1, true, false),
        Some(FileFault::Permission)
    );
    assert_eq!(m.protect(&mut s, tail, end, Perm::Write), Err(13));
    assert_eq!(
        m.map_anonymous(&mut s, tail..end, Perm::None, false),
        Err(17)
    );
    let child = m.duplicate(&s).unwrap();
    assert_eq!(m.available(), free);
    m.map_anonymous(&mut s, tail..end, Perm::Write, true)
        .unwrap();
    assert_eq!(m.file_fault(&s, tail, false, false), None);
    assert_eq!(
        m.file_fault(&child, tail, false, false),
        Some(FileFault::BeyondEof)
    );
    assert_eq!(m.shared.snapshots.used, 1);
    m.destroy(s);
    m.destroy(child);
    m.shared.assert_drained();
    assert_eq!(m.available(), free);
}

#[test]
fn a_late_read_error_scrubs_only_unpublished_frames_before_fixed_replacement() {
    let mut ram = [0; PAGE * 8];
    let (mut fs, node) = file(&mut ram);
    fs.fallocate_tmpfs(node, 0, 0, (6 * PAGE) as i64).unwrap();
    let mut m = test_bank();
    let mut s = m.space().unwrap();
    m.activate(&s);
    let old = VA + PAGE;
    m.map_shared(
        &mut s,
        &mut fs,
        Mapping {
            offset: PAGE,
            ..mapping(node, old)
        },
    )
    .unwrap();
    m.write(&s, old, b"live").unwrap();

    let map = Mapping {
        range: VA..VA + 6 * PAGE,
        replace: true,
        perm: Perm::Read,
        writable: false,
        ..mapping(node, VA)
    };
    let plan = m.check_aliases(&s, &map, 6 * PAGE).unwrap();
    assert_eq!(plan.missing, 5);
    let mut staging = [[0; PAGE]; 2];
    assert_eq!(
        m.stage_aliases(&plan, 6, &mut [], false, |_, _| unreachable!()),
        Err(NO_MEMORY)
    );
    let mut calls = Vec::new();
    let result = m.stage_aliases(&plan, 6, &mut staging, false, |i, data| {
        calls.push((i, data.len() / PAGE));
        data.fill(0xcd);
        if i == 4 { Err(5) } else { Ok(()) }
    });
    assert_eq!(result, Err(5));
    assert_eq!(calls, [(0, 1), (2, 2), (4, 2)]);
    assert_eq!(m.shared.used, 1);
    assert_eq!(m.shared.write_reserved, 1);
    for (_, slot) in plan.fresh(4) {
        let mut page = [0xff; PAGE];
        m.mmu.load_cache(slot, &mut page);
        assert_eq!(page, [0; PAGE]);
    }
    let mut data = [0; 4];
    assert!(!m.mapped(&s, VA));
    m.read(&s, old, &mut data).unwrap();
    assert_eq!(&data, b"live");
    m.write(&s, old, b"keep").unwrap();

    m.stage_aliases(&plan, 6, &mut staging, false, |i, data| {
        for (j, page) in data.chunks_mut(PAGE).enumerate() {
            page.fill((i + j) as u8);
        }
        Ok(())
    })
    .unwrap();
    fs.pin_shared(node, plan.missing).unwrap();
    m.install_aliases(&mut s, map, &plan);
    m.read(&s, old, &mut data).unwrap();
    assert_eq!(&data, b"keep");
    assert_eq!(m.write(&s, old, b"hold"), Err(BAD_ADDRESS));
    m.read(&s, VA + 6 * PAGE - 4, &mut data).unwrap();
    assert_eq!(data, [5; 4]);
    assert_eq!(m.shared.used, 6);
    assert_eq!(m.shared.write_reserved, 1);
    m.destroy(s);
    m.release_idle(&mut fs);
    m.shared.assert_drained();
}

#[cfg(feature = "server-root")]
#[test]
fn optional_file_cache_stays_disjoint_from_text_and_preserves_writeback_budget() {
    let mut ram = [0; PAGE * 3];
    let (_fs, node) = file(&mut ram);
    let mut m = test_bank();
    let s = m.space().unwrap();
    m.activate(&s);
    let size = SLOTS * PAGE;
    let mut map = Mapping {
        range: VA..VA + size,
        perm: Perm::Read,
        writable: false,
        ..mapping(node, VA)
    };
    assert_eq!(m.check_aliases(&s, &map, size).err(), Some(NO_MEMORY));
    m.enable_extra_shared();
    let plan = m.check_aliases(&s, &map, size).unwrap();
    assert_eq!(plan.missing, SLOTS);
    for (page, slot) in plan.fresh(SLOTS) {
        assert_eq!(page, slot);
        let entry = Entry::new(slot, Perm::Read, false);
        assert_eq!(entry.index(), slot);
        assert_eq!(entry.text_index(), None);
        assert!(!entry.allows(Perm::Write));
    }
    for i in 0..TEXT_SLOTS {
        let entry = Entry::new(SLOTS + i, Perm::Execute, false);
        assert_eq!(entry.text_index(), Some(i));
        assert_eq!(entry.perm(), Perm::Execute);
    }
    map.writable = true;
    map.range.end = VA + BASE_SLOTS * PAGE;
    assert!(m.check_aliases(&s, &map, size).is_ok());
    map.range.end += PAGE;
    assert_eq!(m.check_aliases(&s, &map, size).err(), Some(NO_MEMORY));
    m.destroy(s);
    m.shared.assert_drained();
}

#[cfg(feature = "server-root")]
#[test]
fn journal_rotation_reserves_each_file_once_and_rejects_later_single_file_overflow() {
    let size = BASE_SLOTS * PAGE;
    let mut ram = std::vec![0; size + 4 * PAGE];
    let mut fs = Vfs::new(&mut ram);
    let root = fs.mkdir(ROOT, b"run", 0o755, 0).unwrap();
    fs.mount_tmpfs(root, b"tmpfs", 0, Options::parse(b"size=32M").unwrap())
        .unwrap();
    let mut make = |path: &[u8], len: usize| {
        let n = fs
            .open(
                ROOT,
                path,
                OpenOptions {
                    read: true,
                    write: true,
                    create: true,
                    mode: 0o600,
                    ..OpenOptions::default()
                },
            )
            .unwrap();
        fs.fallocate_tmpfs(n, 0, 0, len as i64).unwrap();
        n
    };
    let old = make(b"run/old", size + PAGE);
    let next = make(b"run/new", PAGE);
    let mut m = test_bank();
    m.enable_extra_shared();
    let mut s = m.space().unwrap();
    m.activate(&s);

    // A read-only mapping through a writable descriptor can gain write
    // access later. It already consumes the full reserve for this inode.
    m.map_shared(
        &mut s,
        &mut fs,
        Mapping {
            range: VA..VA + size,
            perm: Perm::Read,
            ..mapping(old, VA)
        },
    )
    .unwrap();
    let alias = VA + size;
    m.map_shared(&mut s, &mut fs, mapping(old, alias)).unwrap();
    assert_eq!(m.shared.write_reserved, BASE_SLOTS);
    let fresh = alias + PAGE;
    let overflow = Mapping {
        offset: size,
        ..mapping(old, fresh)
    };
    assert_eq!(m.map_shared(&mut s, &mut fs, overflow), Err(NO_MEMORY));
    assert!(!m.mapped(&s, fresh));

    m.map_shared(&mut s, &mut fs, mapping(next, fresh)).unwrap();
    assert_eq!(m.shared.write_reserved, BASE_SLOTS + 1);
    m.write(&s, alias, b"old").unwrap();
    m.write(&s, fresh, b"new").unwrap();
    m.destroy(s);
    m.release_idle(&mut fs);
    m.shared.assert_drained();
    assert_eq!(&fs.regular(old).unwrap()[..3], b"old");
    assert_eq!(&fs.regular(next).unwrap()[..3], b"new");
}

#[test]
fn sparse_and_shared_pages_reject_partial_permission_changes_and_replace_cleanly() {
    let mut m = test_bank();
    let mut space = m.space().unwrap();
    m.activate(&space);
    let next = VA + PAGE;
    let end = next + PAGE;
    m.map_anonymous(&mut space, VA..end, Perm::None, false)
        .unwrap();
    m.map_shared_anonymous(&mut space, VA..next, Perm::Write, true)
        .unwrap();
    assert_eq!(space.pages().mapped, 2);
    assert_eq!(space.pages().resident, 1);
    assert_eq!(space.sparse, 1);
    m.write(&space, VA, b"A").unwrap();
    m.serial = u64::MAX - 1;
    assert_eq!(m.protect(&mut space, VA, end, Perm::Read), Err(NO_MEMORY));
    m.write(&space, VA, b"B").unwrap();
    assert_eq!(m.check(&space, next, 1, false), Err(BAD_ADDRESS));
    m.map_anonymous(&mut space, VA..end, Perm::None, true)
        .unwrap();
    assert_eq!(space.pages().resident, 0);
    assert_eq!(space.sparse, 2);
    assert_eq!(
        m.file_fault(&space, VA, false, false),
        Some(crate::memory::FileFault::Permission)
    );
    m.destroy(space);
    m.assert_drained();
}
