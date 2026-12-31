//! Admission, coverage and flat bitmap placement for the linked geometry.
#![no_std]
#![allow(dead_code)]

#[macro_use]
#[path = "../../kernel/linux/src/ext4/groups/geometry.rs"]
mod production;

mod checked {
    use core::ops::Range;
    use vstd::arithmetic::div_mod::lemma_fundamental_div_mod;
    use vstd::prelude::*;

    macro_rules! checked_item {
        ($vis:vis fn $name:ident ($($args:tt)*) -> ($result:ident : $ty:ty)
            [$($contract:tt)*] $body:block) => {
            verus! { fn $name($($args)*) -> ($result: $ty) $($contract)* $body }
        };
        ($($item:tt)*) => { verus! { $($item)* } };
    }

    macro_rules! checked_methods {
        (impl $owner:ty {
            $($(#[$attr:meta])* $vis:vis fn $name:ident ($($args:tt)*) -> ($result:ident : $ty:ty)
              [$($contract:tt)*] $body:block)*
        }) => {
            verus! {
                impl $owner {
                    $(fn $name($($args)*) -> ($result: $ty) $($contract)* $body)*
                }
            }
        };
    }

    macro_rules! facts {
        ($($body:tt)*) => { ::vstd::prelude::verus_exec_expr! { proof { $($body)* } } };
    }
    group_geometry_source!(checked_item, checked_methods, facts);

    verus! {
    // For an admitted size, this counts how many group starts precede its end.
    spec fn covering_groups(blocks: int, width: int) -> int {
        (blocks - 1) / width + 1
    }

    spec fn contains_bit(n: int, width: int, bit: int) -> bool {
        n * width <= bit && bit < n * width + width
    }

    spec fn geometry_fields(blocks: u32, per_group: u32, ipg: u32) -> bool {
        &&& 2048 <= blocks <= 524288
        &&& 256 <= per_group <= 32768
        &&& per_group % 8 == 0
        &&& 16 <= ipg <= 32768
        &&& ipg % 16 == 0
    }

    spec fn admissible(blocks: u32, per_group: u32, inodes: u32, ipg: u32) -> bool {
        &&& geometry_fields(blocks, per_group, ipg)
        &&& blocks as int <= 16 * per_group as int
        &&& 256 <= inodes <= 131072
        &&& inodes as int == covering_groups(blocks as int, per_group as int) * ipg as int
    }

    spec fn valid(g: Geometry) -> bool {
        &&& admissible(g.blocks, g.per_group, g.inodes, g.ipg)
        &&& 1 <= g.count <= 16
        &&& g.count as int == covering_groups(g.blocks as int, g.per_group as int)
        &&& contains_bit(g.count as int - 1, g.per_group as int, g.blocks as int - 1)
        &&& g.inodes as int == g.count as int * g.ipg as int
    }

    spec fn geometry_result(blocks: u32, per_group: u32, inodes: u32, ipg: u32,
                            result: Result<Geometry, i32>) -> bool {
        match result {
            Ok(g) => {
                &&& valid(g)
                &&& g.blocks == blocks && g.per_group == per_group && g.inodes == inodes && g.ipg == ipg
            },
            Err(error) => {
                &&& !admissible(blocks, per_group, inodes, ipg)
                &&& error == if geometry_fields(blocks, per_group, ipg)
                    && blocks as int > 16 * per_group as int { 95i32 } else { 5i32 }
            },
        }
    }

    spec fn blocks_result(g: Geometry, n: usize, result: Option<Range<u32>>) -> bool {
        match result {
            Some(range) => {
                &&& n < g.count
                &&& range.start as int == n as int * g.per_group as int
                &&& range.start < range.end <= g.blocks
                &&& range.end as int - range.start as int <= g.per_group as int
                &&& if n as int + 1 < g.count as int {
                    range.end as int == (n as int + 1) * g.per_group as int
                } else {
                    range.end == g.blocks
                }
            },
            None => n >= g.count,
        }
    }

    spec fn bitmap_span(n: usize, width: u32, range: Range<usize>) -> bool {
        let bytes = width as int / 8;
        &&& range.start as int == n as int * bytes
        &&& range.end as int == (n as int + 1) * bytes
        &&& 0 < range.end as int - range.start as int <= 4096
        &&& range.end <= 65536
    }

    spec fn slot_result(g: Geometry, n: usize, width: u32, result: Option<Range<usize>>) -> bool {
        match result {
            Some(range) => n < g.count && bitmap_span(n, width, range),
            None => n >= g.count,
        }
    }

    spec fn inode_slot_result(g: Geometry, n: usize, result: Option<Range<usize>>) -> bool {
        slot_result(g, n, g.ipg, result) && match result {
            Some(range) => range.end <= 16384,
            None => true,
        }
    }

    spec fn inode_result(g: Geometry, ino: u32, result: Option<(usize, u32)>) -> bool {
        match result {
            Some((group, slot)) => {
                &&& 1 <= ino <= g.inodes
                &&& group < g.count
                &&& slot < g.ipg
                &&& ino as int == group as int * g.ipg as int + slot as int + 1
            },
            None => ino == 0 || ino > g.inodes,
        }
    }

    proof fn small_product_bound(n: int, width: int)
        requires 0 <= n <= 16, 0 <= width <= 32768,
        ensures 0 <= n * width <= 524288,
    {
        assert(0 <= n * width <= 524288) by (nonlinear_arith)
            requires 0 <= n <= 16, 0 <= width <= 32768;
    }

    proof fn ordered_offsets(left: int, right: int, width: int)
        requires left <= right, width >= 0,
        ensures left * width <= right * width,
    {
        assert(left * width <= right * width) by (nonlinear_arith)
            requires left <= right, width >= 0;
    }

    proof fn bitmap_bounds(n: int, bytes: int)
        requires 0 <= n < 16, 1 <= bytes <= 4096,
        ensures 0 <= n * bytes, (n + 1) * bytes <= 65536, (n + 1) * bytes == n * bytes + bytes,
    {
        assert(0 <= n * bytes && (n + 1) * bytes <= 65536) by (nonlinear_arith)
            requires 0 <= n < 16, 1 <= bytes <= 4096;
        adjacent_product(n, bytes);
    }

    proof fn inode_bitmap_bound(g: Geometry, n: usize, end: usize)
        requires valid(g), n < g.count,
                 end as int == (n as int + 1) * (g.ipg as int / 8),
        ensures end <= 16384,
    {
        let width = g.ipg as int;
        let groups = g.count as int;
        let bytes = width / 8;
        lemma_fundamental_div_mod(width, 8);
        assert(width == bytes * 8);
        ordered_offsets(n as int + 1, groups, bytes);
        assert(groups * width == (groups * bytes) * 8) by (nonlinear_arith)
            requires width == bytes * 8;
    }

    proof fn adjacent_product(n: int, width: int)
        ensures (n + 1) * width == n * width + width,
    {
        assert((n + 1) * width == n * width + width) by (nonlinear_arith);
    }

    proof fn group_cut(bit: u32, width: u32, group: usize)
        requires
            1 <= width <= 32768,
            (bit as int) < 16 * width as int,
            group as int == bit as int / width as int,
        ensures
            group < 16,
            contains_bit(group as int, width as int, bit as int),
            group as int + 1 == covering_groups(bit as int + 1, width as int),
    {
        let bit = bit as int;
        let width = width as int;
        lemma_fundamental_div_mod(bit, width);
        assert(0 <= bit % width < width);
        if group >= 16 {
            ordered_offsets(16, group as int, width);
        }
    }

    proof fn block_bounds(g: Geometry, n: usize)
        requires valid(g), n < g.count,
        ensures
            n as int * (g.per_group as int) < g.blocks as int,
            (n as int + 1 < g.count as int ==> (n as int + 1) * (g.per_group as int) < g.blocks as int),
            (n as int + 1 == g.count as int ==> g.blocks as int <= (n as int + 1) * g.per_group as int),
    {
        let width = g.per_group as int;
        let last = g.count as int - 1;
        adjacent_product(last, width);
        ordered_offsets(n as int, last, width);
        if n as int + 1 < g.count as int {
            ordered_offsets(n as int + 1, last, width);
        }
    }

    proof fn inode_in_flat_map(g: Geometry, bit: u32)
        requires valid(g), bit < g.inodes,
        ensures (bit as int) < 16 * g.ipg as int,
    {
        ordered_offsets(g.count as int, 16, g.ipg as int);
    }

    proof fn inode_group_bound(g: Geometry, bit: u32, group: usize)
        requires valid(g), bit < g.inodes, contains_bit(group as int, g.ipg as int, bit as int),
        ensures group < g.count,
    {
        if group >= g.count {
            ordered_offsets(g.count as int, group as int, g.ipg as int);
        }
    }

    // Link the membership proof to the same helpers used by the driver.
    fn coverage(g: Geometry, block: u32) -> (covered: bool)
        requires valid(g), block < g.blocks,
        ensures covered,
    {
        let group = group_at(block, g.per_group);
        proof {
            let width = g.per_group as int;
            adjacent_product(g.count as int - 1, width);
            assert(g.blocks as int <= g.count as int * width);
            if group >= g.count {
                ordered_offsets(g.count as int, group as int, width);
            }
            assert(group < g.count);
            adjacent_product(group as int, width);
        }
        match g.block_range(group) {
            Some(range) => range.start <= block && block < range.end,
            None => false,
        }
    }

    proof fn flat_slots_disjoint(left: usize, right: usize, width: u32,
                                first: Range<usize>, second: Range<usize>)
        requires left < right, bitmap_span(left, width, first), bitmap_span(right, width, second),
        ensures first.end <= second.start,
    {
        ordered_offsets(left as int + 1, right as int, width as int / 8);
    }
    }
}
