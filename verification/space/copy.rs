// The two adapter queries describe a stable view during an immutable borrow.
// The concrete hardware observations are still caller obligations.
verus! {

trait PageSource {
    spec fn is_active(&self, slot: usize) -> bool;
    spec fn observed(&self, page: usize) -> Option<Observation>;

    fn active(&self, slot: usize) -> (yes: bool)
        ensures yes == self.is_active(slot);

    fn lookup(&self, page: usize) -> (out: Option<Observation>)
        requires user_page(page),
        ensures out == self.observed(page);
}

spec fn exact_record(slots: &[Authority], records: &[Record],
                     key: SpaceKey, e: Effect, write: bool) -> bool {
    &&& key.slot < slots.len()
    &&& e.frame < records.len()
    &&& slots@[key.slot as int] == Authority(Slot::Live(key))
    &&& records@[e.frame as int] == Record(State::Active(e))
    &&& e.space == key
    &&& if write { e.perm == Perm::Write } else { e.perm != Perm::None }
}

spec fn exact_alias(alias: Alias, key: SpaceKey, page: usize, write: bool) -> bool {
    &&& alias.space == key
    &&& alias.va == page
    &&& match (alias.kind, alias.perm) {
        (_, Perm::None) | (AliasKind::Text, Perm::Write)
        | (AliasKind::Anonymous | AliasKind::File, Perm::Execute) => false,
        (_, Perm::Read) | (AliasKind::Text, Perm::Execute) => !write,
        (AliasKind::Anonymous | AliasKind::File, Perm::Write) => true,
    }
}

spec fn page_ok<S: PageSource>(pages: &S, slots: &[Authority], records: &[Record],
                              key: SpaceKey, write: bool, page: usize) -> bool {
    match pages.observed(page) {
        Some(Observation::Private(e)) => e.va == page && exact_record(slots, records, key, e, write),
        Some(Observation::Alias(alias)) => exact_alias(alias, key, page, write),
        None => false,
    }
}

spec fn intersects(addr: usize, len: usize, page: usize) -> bool {
    &&& page % PAGE_SIZE == 0
    &&& (page as int) < addr as int + len as int
    &&& (addr as int) < page as int + PAGE_SIZE as int
}

spec fn prefix<S: PageSource>(pages: &S, slots: &[Authority], records: &[Record], key: SpaceKey,
                             addr: usize, len: usize, write: bool, stop: usize) -> bool {
    &&& valid_span(addr as int, addr as int + len as int)
    &&& forall |page: usize| page < stop && intersects(addr, len, page)
        ==> #[trigger] page_ok(pages, slots, records, key, write, page)
}

spec fn exact_range<S: PageSource>(pages: &S, slots: &[Authority], records: &[Record], key: SpaceKey,
                                  addr: usize, len: usize, write: bool) -> bool {
    len == 0 || {
        &&& valid_span(addr as int, addr as int + len as int)
        &&& key.slot < slots.len()
        &&& slots@[key.slot as int] == Authority(Slot::Live(key))
        &&& pages.is_active(key.slot)
        &&& forall |page: usize| intersects(addr, len, page)
                ==> #[trigger] page_ok(pages, slots, records, key, write, page)
    }
}

} // verus!

macro_rules! checked_scan {
    ($vis:vis fn $name:ident <$source:ident: $bound:ident> ($($args:tt)*) -> ($result:ident : $ret:ty)
        [$($contracts:tt)*] { $($start:tt)* } loop [$($invariants:tt)*] $body:block) => {
        ::vstd::prelude::verus! {
            fn $name<$source: $bound>($($args)*) -> ($result: $ret)
                $($contracts)*
            {
                $($start)*
                loop $($invariants)* $body
            }
        }
    };
}

macro_rules! checked_copy_proof {
    ($($ghost:tt)*) => {
        ::vstd::prelude::verus_exec_expr! { proof { $($ghost)* } }
    };
}

access_source!(checked_data, checked_body, checked_scan, checked_copy_proof);
