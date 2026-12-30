//! Independent arithmetic specifications for the linked JBD2 placements.
#![no_std]
#![allow(dead_code)]

#[macro_use]
#[path = "../../kernel/linux/src/ext4/journal/plan.rs"]
mod production;

mod checked {
    use vstd::prelude::*;

    macro_rules! checked_item {
        ($(#[$attr:meta])* $vis:vis fn $name:ident ($($args:tt)*) -> ($result:ident : $ret:ty)
            [$($contracts:tt)*] $body:block) => {
            verus! {
                fn $name($($args)*) -> ($result: $ret)
                    $($contracts)*
                    $body
            }
        };
        ($vis:vis const $name:ident : $ty:ty = $value:expr;) => {
            verus! { const $name: $ty = $value; }
        };
        ($($item:tt)*) => { verus! { $($item)* } };
    }
    macro_rules! facts {
        ($($body:tt)*) => { ::vstd::prelude::verus_exec_expr! { proof { $($body)* } } };
    }
    journal_plan_source!(checked_item, facts);

    verus! {
    spec fn batches(count: int) -> int {
        (count + 253) / 254
    }

    spec fn footprint(count: int) -> int {
        1 + count + batches(count) + 1 + 1
    }

    spec fn fits(log_blocks: u32, count: usize) -> bool {
        &&& 1024 <= log_blocks <= 32768
        &&& count <= 32768
        &&& footprint(count as int) <= log_blocks as int
    }

    spec fn valid_layout(layout: Layout) -> bool {
        &&& layout.tags <= 32768
        &&& layout.descriptors as int == batches(layout.tags as int)
        &&& layout.descriptors <= 130
        &&& (layout.descriptors > 0 ==> (layout.descriptors as int - 1) * 254 < layout.tags as int)
        &&& layout.commit as int == footprint(layout.tags as int) - 2
        &&& layout.terminator as int == layout.commit as int + 1
        &&& layout.terminator < 32768
    }

    spec fn layout_result(log_blocks: u32, count: usize, result: Option<Layout>) -> bool {
        match result {
            Some(layout) => {
                &&& fits(log_blocks, count)
                &&& valid_layout(layout)
                &&& layout.tags as int == count as int
                &&& layout.terminator < log_blocks
            },
            None => !fits(log_blocks, count),
        }
    }

    spec fn valid_batch(batch: Batch) -> bool {
        &&& 1 <= batch.descriptor
        &&& 1 <= batch.tags <= 254
        &&& batch.descriptor as int + (batch.tags as int) < 32768
    }

    spec fn descriptor_at(index: int) -> int {
        1 + index * 255
    }

    spec fn batch_result(layout: Layout, index: usize, result: Option<Batch>) -> bool {
        let ordinal = index as int;
        let first = ordinal * 254;
        let remaining = layout.tags as int - first;
        match result {
            Some(batch) => {
                &&& index < layout.descriptors
                &&& valid_batch(batch)
                &&& batch.descriptor as int == descriptor_at(ordinal)
                &&& batch.tags as int == if remaining < 254 { remaining } else { 254 }
                &&& batch.descriptor as int + (batch.tags as int) < layout.commit as int
                &&& if ordinal + 1 == layout.descriptors as int {
                    batch.descriptor as int + batch.tags as int + 1 == layout.commit as int
                } else {
                    batch.descriptor as int + batch.tags as int + 1 == descriptor_at(ordinal + 1)
                }
            },
            None => index >= layout.descriptors,
        }
    }

    spec fn tag_result(batch: Batch, index: usize, result: Option<Tag>) -> bool {
        let ordinal = index as int;
        match result {
            Some(tag) => {
                &&& index < batch.tags
                &&& tag.block as int == batch.descriptor as int + 1 + ordinal
                &&& batch.descriptor < tag.block
                &&& tag.block as int <= batch.descriptor as int + batch.tags as int
                &&& tag.offset as int == 12 + ordinal * 16 + if ordinal == 0 { 0int } else { 16int }
                &&& tag.offset as int + 16 <= 4092
                &&& if ordinal == 0 { tag.offset as int + 32 <= 4092 } else { 44 <= tag.offset }
                &&& tag.last == (ordinal + 1 == batch.tags as int)
            },
            None => index >= batch.tags,
        }
    }

    // The descriptor count jumps before tag 1017, so a 1024-block log has
    // one unused block after its largest fitting transaction.
    proof fn endpoint_capacity(count: usize)
        ensures
            fits(1024, count) == (count <= 1016),
            fits(32768, count) == (count <= 32636),
    {
    }
    }
}
