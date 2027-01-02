//! First-fit arithmetic and rejection of precisely the starts a probe skips.
#![no_std]
#![allow(dead_code)]

#[macro_use]
#[path = "../../kernel/linux/src/vm/placement/step.rs"]
mod production;

mod checked {
    use vstd::prelude::*;

    macro_rules! checked_data {
        ($($item:tt)*) => { verus! { $($item)* } };
    }

    macro_rules! checked_step {
        ($vis:vis fn $name:ident ($($args:tt)*) -> ($out:ident : $ret:ty)
         [$($contract:tt)*] $body:block) => {
            verus! {
                fn $name($($args)*) -> ($out : $ret)
                    $($contract)*
                    $body
            }
        };
    }

    placement_source!(checked_data, checked_step);

    verus! {

    spec fn page(addr: int) -> bool {
        addr % PAGE as int == 0
    }

    spec fn occupied_prefix(mapped: Set<int>, base: int, prefix: int) -> bool {
        forall |va: int| base <= va < prefix && page(va) ==> #[trigger] mapped.contains(va)
    }

    spec fn free_at(mapped: Set<int>, start: int, bytes: int) -> bool {
        forall |va: int| start <= va < start + bytes && page(va) ==> !#[trigger] mapped.contains(va)
    }

    spec fn excluded(mapped: Set<int>, base: int, cursor: int, bytes: int) -> bool {
        forall |start: int| base <= start < cursor && page(start)
            ==> !#[trigger] free_at(mapped, start, bytes)
    }

    spec fn fits(mapped: Set<int>, base: int, end: int, bytes: int, start: int) -> bool {
        base <= start && page(start) && start + bytes <= end && free_at(mapped, start, bytes)
    }

    proof fn start_at_prefix(mapped: Set<int>, base: int, prefix: int, bytes: int)
        requires bytes > 0, occupied_prefix(mapped, base, prefix),
        ensures excluded(mapped, base, prefix, bytes),
    {
        assert forall |start: int| base <= start < prefix && page(start)
            implies !#[trigger] free_at(mapped, start, bytes) by {
            assert(mapped.contains(start));
        }
    }

    fn checked_probe(end: usize, bytes: usize, candidate: usize) -> (out: Option<usize>)
        requires bytes > 0, page(bytes as int), page(candidate as int),
        ensures match out {
            Some(stop) => stop <= end && stop as int == candidate as int + bytes as int
                && page(stop as int),
            None => (end as int) < candidate as int + bytes as int,
        },
    {
        match last_start(end, bytes) {
            Some(last) => probe_end(candidate, last, bytes),
            None => None,
        }
    }

    fn reject_probe(
        prefix: &mut usize, candidate: usize, end: usize, bytes: usize, hit: usize,
        Ghost(mapped): Ghost<Set<int>>, Ghost(base): Ghost<int>,
    ) -> (next: usize)
        requires
            base <= *old(prefix) as int <= candidate as int,
            candidate <= hit < end,
            page(hit as int), page(end as int),
            end as int == candidate as int + bytes as int,
            mapped.contains(hit as int),
            occupied_prefix(mapped, base, *old(prefix) as int),
            excluded(mapped, base, candidate as int, bytes as int),
        ensures
            candidate < next <= end,
            page(next as int),
            *old(prefix) <= *final(prefix) <= next,
            excluded(mapped, base, next as int, bytes as int),
            occupied_prefix(mapped, base, *final(prefix) as int),
    {
        let previous = *prefix;
        assert(hit as int + PAGE as int <= end as int);
        let next = advance(prefix, hit);
        proof {
            assert forall |start: int| base <= start < next as int && page(start)
                implies !#[trigger] free_at(mapped, start, bytes as int) by {
                if start >= candidate as int {
                    // Every aligned start before next is at or before hit.
                    assert(start <= hit as int);
                    assert((hit as int) < start + bytes as int);
                }
            }

            assert forall |va: int| base <= va < *prefix as int && page(va)
                implies #[trigger] mapped.contains(va) by {
                if va >= previous as int {
                    assert(previous == hit);
                    assert(va == hit as int);
                }
            }
        }
        next
    }

    proof fn accept_probe(mapped: Set<int>, base: int, end: int, bytes: int, candidate: int)
        requires
            bytes > 0, base <= candidate, page(candidate), candidate + bytes <= end,
            free_at(mapped, candidate, bytes),
            excluded(mapped, base, candidate, bytes),
        ensures
            fits(mapped, base, end, bytes, candidate),
            forall |start: int| start < candidate ==> !#[trigger] fits(mapped, base, end, bytes, start),
    {
        assert forall |start: int| start < candidate
            implies !#[trigger] fits(mapped, base, end, bytes, start) by {
            if base <= start && page(start) {
                assert(!free_at(mapped, start, bytes));
            }
        }
    }

    proof fn search_exhausted(mapped: Set<int>, base: int, end: int, bytes: int, candidate: int)
        requires
            end < candidate + bytes,
            excluded(mapped, base, candidate, bytes),
        ensures forall |start: int| !#[trigger] fits(mapped, base, end, bytes, start),
    {
        assert forall |start: int| true implies !#[trigger] fits(mapped, base, end, bytes, start) by {
            if base <= start < candidate && page(start) {
                assert(!free_at(mapped, start, bytes));
            }
        }
    }

    fn reopen_after_change(
        prefix: usize, start: usize, Ghost(base): Ghost<int>,
        Ghost(before): Ghost<Set<int>>, Ghost(after): Ghost<Set<int>>,
    ) -> (next: usize)
        requires
            base <= prefix as int, base <= start as int, page(prefix as int), page(start as int),
            occupied_prefix(before, base, prefix as int),
            forall |va: int| va < start as int && #[trigger] before.contains(va) ==> after.contains(va),
        ensures base <= next as int <= prefix as int, page(next as int),
            occupied_prefix(after, base, next as int),
    {
        let next = reopen(prefix, start);
        proof {
            assert forall |va: int| base <= va < next as int && page(va)
                implies #[trigger] after.contains(va) by {
                assert(before.contains(va));
            }
        }
        next
    }

    }
}
