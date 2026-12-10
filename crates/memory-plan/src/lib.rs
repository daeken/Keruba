#![no_std]
//! Keruba M2b pure physical interval planner (host-testable).
//!
//! This module plans the pinned M2b geometry described in
//! `docs/m2b-platform.md` §2 from bounded plain values: five half-open byte
//! spans and at most ten declared non-RAM spans. It is geometry and rejection
//! only. It never dereferences a physical address, touches page tables, mints
//! `CheckedRam`, a capability, a receipt or a raw pointer, and a successful
//! plan says nothing about the real machine: not that the declared bank is RAM,
//! not that the declared exclusions are complete, and not that no DMA initiator
//! can reach the pool.
//!
//! The planner does not see a profile ID, ELF children, linker symbols or the
//! device inventory. The admission adapter checks the exact profile and non-RAM
//! inventory and the raw linker/load observations against their envelope; being
//! planned here is not being admitted there.

use vstd::prelude::*;

verus! {

/// Page size of the one reviewed M2b AArch64 regime.
pub const PAGE_SIZE: u64 = 4096;

/// The pinned extent set. Only the image end may vary; every other extent a
/// successful plan returns is one of these constants.
pub const RAM_LO: u64 = 0x4000_0000;
pub const RAM_HI: u64 = 0x4800_0000;
pub const BOOT_PREFIX_LO: u64 = 0x4000_0000;
pub const BOOT_PREFIX_HI: u64 = 0x4008_0000;
pub const IMAGE_START: u64 = 0x4008_0000;
/// Greatest accepted page-rounded image end: the first table page. An image
/// envelope must end at or below it, never inside or beyond the tables.
pub const IMAGE_LIMIT: u64 = 0x4020_0000;
pub const TABLES_LO: u64 = 0x4020_0000;
pub const TABLES_HI: u64 = 0x4021_0000;
pub const POOL_LO: u64 = 0x4400_0000;
pub const POOL_HI: u64 = 0x4400_2000;

/// At most ten declared non-RAM spans. The count is rejected before the list is
/// walked, so no entry beyond the bound is ever indexed.
pub const MAX_NON_RAM: usize = 10;

/// The reviewed non-RAM inventory from `docs/m2b-platform.md` §1. These are the
/// reference input values, not authority: a caller may pass anything, and the
/// planner never derives permission from them.
pub const FLASH_LO: u64 = 0x0000_0000;
pub const FLASH_HI: u64 = 0x0800_0000;
pub const GICD_LO: u64 = 0x0800_0000;
pub const GICD_HI: u64 = 0x0801_0000;
pub const GICR_LO: u64 = 0x080a_0000;
pub const GICR_HI: u64 = 0x080c_0000;
pub const PL011_LO: u64 = 0x0900_0000;
pub const PL011_HI: u64 = 0x0900_1000;
pub const RTC_LO: u64 = 0x0901_0000;
pub const RTC_HI: u64 = 0x0901_1000;
pub const FWCFG_LO: u64 = 0x0902_0000;
pub const FWCFG_HI: u64 = 0x0902_1000;
pub const GPIO_LO: u64 = 0x0903_0000;
pub const GPIO_HI: u64 = 0x0903_1000;
pub const PLATFORM_BUS_LO: u64 = 0x0c00_0000;
pub const PLATFORM_BUS_HI: u64 = 0x0e00_0000;
pub const PCI_LO: u64 = 0x1000_0000;
pub const PCI_HI: u64 = 0x4000_0000;
pub const CXL_LO: u64 = 0x0040_0000_0000;
pub const CXL_HI: u64 = 0x0040_0010_0000;

/// A half-open byte interval `[lo, hi)`. Input only; the planner validates it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Extent {
    pub lo: u64,
    pub hi: u64,
}

/// The bounded plain-value input of the planner: the five declared spans and at
/// most ten declared non-RAM spans. `image` is the raw observation: `lo` is the
/// linker's image start and `hi` is the observed image end, which need not be
/// page-aligned. Nothing here is authority, and nothing here is checked against
/// a real machine.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Descriptor {
    pub ram: Extent,
    pub boot_prefix: Extent,
    pub image: Extent,
    pub tables: Extent,
    pub candidate: Extent,
    pub non_ram: [Extent; MAX_NON_RAM],
    pub non_ram_count: usize,
}

/// Closed rejection taxonomy. Rejection returns no partial geometry at all.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PlanError {
    /// `non_ram_count` exceeds `MAX_NON_RAM`.
    BadCount,
    /// An input span is empty (`lo == hi`).
    Empty,
    /// An input span is reversed (`hi < lo`).
    Reversed,
    /// Page rounding a span end would exceed `u64::MAX`.
    Overflow,
    /// A span that must be page-aligned is not.
    Unaligned,
    /// `ram` is not the one pinned bank.
    BadRam,
    /// `boot_prefix` is not the pinned boot/loader prefix.
    BadPrefix,
    /// The image base is not pinned, or the rounded envelope leaves the pinned
    /// image window (including any envelope that would reach the tables).
    BadImage,
    /// `tables` is not the pinned translation arena.
    BadTables,
    /// `candidate` is not the pinned two-page pool.
    BadCandidate,
    /// Two declared non-RAM spans are byte-identical.
    Duplicate,
    /// Two declared non-RAM spans partially intersect. Adjacent endpoints are
    /// not an intersection, and sharing only after page rounding is allowed.
    Overlap,
    /// A non-RAM span, rounded outward to whole pages, intersects the bank.
    NonRamInBank,
}

pub open spec fn empty(e: Extent) -> bool { e.lo == e.hi }
pub open spec fn reversed(e: Extent) -> bool { e.hi < e.lo }
pub open spec fn well_formed(e: Extent) -> bool { e.lo < e.hi }
pub open spec fn aligned(a: u64) -> bool { a as int % PAGE_SIZE as int == 0 }

pub open spec fn inside(inner: Extent, outer: Extent) -> bool {
    outer.lo <= inner.lo && inner.hi <= outer.hi
}

pub open spec fn disjoint(a: Extent, b: Extent) -> bool {
    a.hi <= b.lo || b.hi <= a.lo
}

pub open spec fn byte_len(e: Extent) -> int {
    e.hi as int - e.lo as int
}

/// Least page-aligned start at or below `start`.
pub open spec fn rounded_page_start(start: u64) -> int {
    start as int - start as int % (PAGE_SIZE as int)
}

/// Least page-aligned end at or above `end`.
pub open spec fn rounded_page_end(end: u64) -> int {
    if end as int % PAGE_SIZE as int == 0 {
        end as int
    } else {
        end as int + (PAGE_SIZE as int - end as int % PAGE_SIZE as int)
    }
}

/// Page rounding this span outward would not be representable as a `u64`.
pub open spec fn rounds_out_of_range(e: Extent) -> bool {
    rounded_page_end(e.hi) > u64::MAX as int
}

/// The span's page-exclusion footprint — `[align_down(lo), align_up(hi))` —
/// touches the bank. Any byte in a page excludes the whole page, so the bank is
/// never allowed to intersect this footprint even when the declared span itself
/// stays outside the bank.
pub open spec fn rounded_intersects_ram(e: Extent, ram: Extent) -> bool {
    (rounded_page_start(e.lo) < (ram.hi as int))
        && ((ram.lo as int) < rounded_page_end(e.hi))
}

fn is_aligned(a: u64) -> (r: bool)
    ensures r == aligned(a)
{
    a % PAGE_SIZE == 0
}

fn well_formed_extent(e: Extent) -> (r: bool)
    ensures r == well_formed(e)
{
    e.lo < e.hi
}

/// Turn a malformed extent into its exact reason.
fn extent_error(e: Extent) -> (r: PlanError)
    requires !well_formed(e)
    ensures
        match r {
            PlanError::Empty => empty(e),
            PlanError::Reversed => reversed(e),
            _ => false,
        }
{
    if e.hi < e.lo { PlanError::Reversed } else { PlanError::Empty }
}

/// One pair of same-class extents: identical is `Duplicate`, a partial
/// intersection is `Overlap`, and touching or separated is fine.
fn pair_conflict(a: Extent, b: Extent) -> (r: Option<PlanError>)
    ensures
        match r {
            Some(PlanError::Duplicate) => a.lo == b.lo && a.hi == b.hi,
            Some(PlanError::Overlap) => !(a.lo == b.lo && a.hi == b.hi) && !disjoint(a, b),
            Some(_) => false,
            None => disjoint(a, b),
        }
{
    if a.lo == b.lo && a.hi == b.hi {
        Some(PlanError::Duplicate)
    } else if !(a.hi <= b.lo || b.hi <= a.lo) {
        Some(PlanError::Overlap)
    } else {
        None
    }
}

fn round_down_page(start: u64) -> (v: u64)
    ensures
        v <= start,
        v as int == rounded_page_start(start),
{
    let r = start % PAGE_SIZE;
    assert(r <= start);
    start - r
}

fn round_up_page(end: u64) -> (r: Option<u64>)
    ensures
        match r {
            Some(v) => aligned(v) && v as int == rounded_page_end(end) && end <= v,
            None => rounded_page_end(end) > u64::MAX as int,
        }
{
    let rem = end % PAGE_SIZE;
    if rem == 0 {
        Some(end)
    } else {
        let add = PAGE_SIZE - rem;
        if end > u64::MAX - add {
            None
        } else {
            Some(end + add)
        }
    }
}

/// The validated result: exactly the five planned extents. A `Plan` is plain
/// numbers and confers nothing. Only a value returned by `plan` carries the
/// contract stated in `plan_geometry`/`plan_ok`; a `Plan` assembled by hand is
/// meaningless. It is not `CheckedRam`, a capability, a pointer, a receipt or
/// evidence about the real platform. The complement of these extents inside the
/// bank stays withheld and is deliberately not materialized.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Plan {
    pub ram: Extent,
    pub boot_prefix: Extent,
    /// The page-rounded static image/boot-stack envelope.
    pub image: Extent,
    pub tables: Extent,
    /// The only candidate pool: the two fixed frame pages.
    pub pool: Extent,
}

/// Everything a successful plan asserts. The four fixed extents are pinned by
/// equality, which fixes their sizes, alignment and mutual disjointness; only
/// the image envelope varies. These clauses restate the approved geometry so a
/// change to a pinned constant is caught by verification.
pub open spec fn plan_ok(p: Plan) -> bool {
    &&& p.ram == (Extent { lo: RAM_LO, hi: RAM_HI })
    &&& p.boot_prefix == (Extent { lo: BOOT_PREFIX_LO, hi: BOOT_PREFIX_HI })
    &&& p.tables == (Extent { lo: TABLES_LO, hi: TABLES_HI })
    &&& p.pool == (Extent { lo: POOL_LO, hi: POOL_HI })
    &&& well_formed(p.image)
    &&& aligned(p.image.lo) && aligned(p.image.hi)
    &&& p.image.lo == IMAGE_START
    &&& p.image.hi <= IMAGE_LIMIT
    &&& inside(p.boot_prefix, p.ram)
    &&& inside(p.image, p.ram)
    &&& inside(p.tables, p.ram)
    &&& inside(p.pool, p.ram)
    &&& disjoint(p.boot_prefix, p.image)
    &&& disjoint(p.boot_prefix, p.tables)
    &&& disjoint(p.boot_prefix, p.pool)
    &&& disjoint(p.image, p.tables)
    &&& disjoint(p.image, p.pool)
    &&& disjoint(p.tables, p.pool)
    // Independently stated literals, not derived from the constants above: the
    // extents and their byte cardinalities are restated numerically, so editing a
    // pinned constant (growing the pool, moving the tables) fails verification
    // instead of silently redefining what success means.
    &&& p.ram.lo == 0x4000_0000 && p.ram.hi == 0x4800_0000
    &&& p.boot_prefix.lo == 0x4000_0000 && p.boot_prefix.hi == 0x4008_0000
    &&& p.image.lo == 0x4008_0000
    &&& p.image.hi <= 0x4020_0000
    &&& p.tables.lo == 0x4020_0000 && p.tables.hi == 0x4021_0000
    &&& p.pool.lo == 0x4400_0000 && p.pool.hi == 0x4400_2000
    &&& byte_len(p.ram) == 134_217_728
    &&& byte_len(p.boot_prefix) == 524_288
    &&& byte_len(p.tables) == 65_536
    &&& byte_len(p.pool) == 8_192
}

/// The declared non-RAM spans are usable: bounded, nonempty, pairwise disjoint
/// as declared, representable after page rounding, and page-disjoint from the
/// bank. Adjacent declarations may share a rounded page; that only ever withholds
/// more, never less.
pub open spec fn non_ram_ok(d: Descriptor) -> bool {
    &&& d.non_ram_count <= MAX_NON_RAM
    &&& d.non_ram.len() == MAX_NON_RAM
    &&& forall |i: int| 0 <= i < d.non_ram_count ==> well_formed(d.non_ram@[i])
    &&& forall |i: int| 0 <= i < d.non_ram_count ==> !rounds_out_of_range(d.non_ram@[i])
    &&& forall |i: int| 0 <= i < d.non_ram_count
        ==> !rounded_intersects_ram(d.non_ram@[i], d.ram)
    &&& forall |i: int, j: int| 0 <= i < j < d.non_ram_count
        ==> disjoint(d.non_ram@[i], d.non_ram@[j])
}

/// The planner's complete, no-precondition notion of an admissible input: the
/// exact pinned geometry, page alignment, a nonempty *raw* image whose end
/// rounds representably into the pinned window, and usable non-RAM declarations.
/// The image clause is on the declared span, not on its padded envelope: a
/// zero-length raw image is explicitly invalid, and that is a rule of its own --
/// at the pinned aligned base, outward rounding would add nothing, so
/// inadmissibility is not a side effect of the padding arithmetic.
/// `plan` returns `Ok` exactly when this holds and `Err` exactly when it does
/// not; which reason is reported for a multiply malformed input is informative
/// only, and no priority is promised. The reason set is closed and each variant
/// is exercised by host tests, but the classification ("this input is rejected
/// *because* of that defect") is not formally characterized: acceptance is the
/// only thing proved exact.
pub open spec fn admissible(d: Descriptor) -> bool {
    &&& d.non_ram_count <= MAX_NON_RAM
    &&& d.non_ram@.len() == MAX_NON_RAM
    &&& well_formed(d.ram) && well_formed(d.boot_prefix) && well_formed(d.image)
    &&& well_formed(d.tables) && well_formed(d.candidate)
    &&& aligned(d.ram.lo) && aligned(d.ram.hi)
    &&& aligned(d.boot_prefix.lo) && aligned(d.boot_prefix.hi)
    &&& aligned(d.image.lo)
    &&& aligned(d.tables.lo) && aligned(d.tables.hi)
    &&& aligned(d.candidate.lo) && aligned(d.candidate.hi)
    &&& d.ram == (Extent { lo: RAM_LO, hi: RAM_HI })
    &&& d.boot_prefix == (Extent { lo: BOOT_PREFIX_LO, hi: BOOT_PREFIX_HI })
    &&& d.image.lo == IMAGE_START
    &&& d.tables == (Extent { lo: TABLES_LO, hi: TABLES_HI })
    &&& d.candidate == (Extent { lo: POOL_LO, hi: POOL_HI })
    &&& rounded_page_end(d.image.hi) <= u64::MAX as int
    &&& rounded_page_end(d.image.hi) <= 0x4020_0000 as int
    &&& non_ram_ok(d)
}

/// What a successful plan states about its input: the returned extents come from
/// the descriptor, with the image end page-rounded outward exactly once, and
/// every geometry and exclusion obligation holds. On rejection there is no plan
/// value at all.
pub open spec fn plan_geometry(d: Descriptor, p: Plan) -> bool {
    &&& p.ram == d.ram
    &&& p.boot_prefix == d.boot_prefix
    &&& p.tables == d.tables
    &&& p.pool == d.candidate
    &&& p.image.lo == d.image.lo
    &&& p.image.hi as int == rounded_page_end(d.image.hi)
    &&& plan_ok(p)
    &&& non_ram_ok(d)
}

/// Plan the pinned M2b geometry from bounded plain values.
///
/// Every rejection is total: the returned `Err` carries a closed reason and no
/// partially validated extent. There is deliberately no priority promise when
/// several inputs are malformed at once.
pub fn plan(d: Descriptor) -> (r: Result<Plan, PlanError>)
    ensures
        // Biconditional with no preconditions: an always-rejecting planner, or a
        // planner that rejects an admissible input, fails this contract.
        r.is_ok() == admissible(d),
        // Exact result geometry whenever it succeeds.
        match r {
            Ok(p) => plan_geometry(d, p),
            Err(_) => true,
        }
{
    // 1. Bound the count before anything indexes the list.
    if d.non_ram_count > MAX_NON_RAM {
        return Err(PlanError::BadCount);
    }

    // 2. Ordered, nonempty endpoints for every declared span.
    if !well_formed_extent(d.ram) {
        return Err(extent_error(d.ram));
    }
    if !well_formed_extent(d.boot_prefix) {
        return Err(extent_error(d.boot_prefix));
    }
    if !well_formed_extent(d.image) {
        return Err(extent_error(d.image));
    }
    if !well_formed_extent(d.tables) {
        return Err(extent_error(d.tables));
    }
    if !well_formed_extent(d.candidate) {
        return Err(extent_error(d.candidate));
    }

    // 3. The four fixed spans and the image base are page-aligned on arrival.
    if !is_aligned(d.ram.lo) || !is_aligned(d.ram.hi) {
        return Err(PlanError::Unaligned);
    }
    if !is_aligned(d.boot_prefix.lo) || !is_aligned(d.boot_prefix.hi) {
        return Err(PlanError::Unaligned);
    }
    if !is_aligned(d.image.lo) {
        return Err(PlanError::Unaligned);
    }
    if !is_aligned(d.tables.lo) || !is_aligned(d.tables.hi) {
        return Err(PlanError::Unaligned);
    }
    if !is_aligned(d.candidate.lo) || !is_aligned(d.candidate.hi) {
        return Err(PlanError::Unaligned);
    }

    // 4. Success is pinned. Sizes, alignment and mutual disjointness of these
    //    four spans follow from these equalities; nothing is clipped or moved.
    if d.ram.lo != RAM_LO || d.ram.hi != RAM_HI {
        return Err(PlanError::BadRam);
    }
    if d.boot_prefix.lo != BOOT_PREFIX_LO || d.boot_prefix.hi != BOOT_PREFIX_HI {
        return Err(PlanError::BadPrefix);
    }
    if d.image.lo != IMAGE_START {
        return Err(PlanError::BadImage);
    }
    if d.tables.lo != TABLES_LO || d.tables.hi != TABLES_HI {
        return Err(PlanError::BadTables);
    }
    if d.candidate.lo != POOL_LO || d.candidate.hi != POOL_HI {
        return Err(PlanError::BadCandidate);
    }

    // 5. The image envelope: the observed end is rounded outward with checked
    //    arithmetic and may not reach the first table page.
    let ih = match round_up_page(d.image.hi) {
        Some(v) => v,
        None => return Err(PlanError::Overflow),
    };
    if ih > IMAGE_LIMIT {
        return Err(PlanError::BadImage);
    }
    let image = Extent { lo: IMAGE_START, hi: ih };

    // 6. Declared non-RAM spans: well-formed, pairwise disjoint as declared,
    //    roundable, and page-disjoint from the bank.
    assert(d.non_ram@.len() == MAX_NON_RAM);
    let mut i = 0;
    while i < d.non_ram_count
        invariant
            0 <= i <= d.non_ram_count,
            d.non_ram_count <= MAX_NON_RAM,
            d.non_ram@.len() == MAX_NON_RAM,
            forall |j: int| 0 <= j < i ==> well_formed(d.non_ram@[j]),
            forall |j: int| 0 <= j < i ==> !rounds_out_of_range(d.non_ram@[j]),
            forall |j: int| 0 <= j < i ==> !rounded_intersects_ram(d.non_ram@[j], d.ram),
            forall |a: int, b: int| 0 <= a < b < i ==> disjoint(d.non_ram@[a], d.non_ram@[b]),
        decreases d.non_ram_count - i,
    {
        assert(i < MAX_NON_RAM);
        let e = d.non_ram[i];
        if !well_formed_extent(e) {
            return Err(extent_error(e));
        }
        let mut j = 0;
        while j < i
            invariant
                0 <= j <= i,
                i < d.non_ram_count,
                d.non_ram_count <= MAX_NON_RAM,
                d.non_ram@.len() == MAX_NON_RAM,
                e == d.non_ram@[i as int],
                forall |k: int| 0 <= k < i ==> well_formed(d.non_ram@[k]),
                forall |k: int| 0 <= k < j ==> disjoint(d.non_ram@[k], e),
                forall |a: int, b: int| 0 <= a < b < i ==> disjoint(d.non_ram@[a], d.non_ram@[b]),
            decreases i - j,
        {
            assert(j < MAX_NON_RAM);
            let o = d.non_ram[j];
            match pair_conflict(o, e) {
                Some(err) => {
                    // Both classes are a declaration conflict: an identical pair
                    // of nonempty spans is not disjoint, and a partial
                    // intersection is not disjoint either. Admissibility requires
                    // every declared pair to be disjoint, so this rejects.
                    assert(!disjoint(o, e));
                    assert(o == d.non_ram@[j as int]);
                    assert(e == d.non_ram@[i as int]);
                    assert(!disjoint(d.non_ram@[j as int], d.non_ram@[i as int]));
                    assert(!admissible(d));
                    return Err(err);
                }
                None => {}
            }
            j = j + 1;
        }
        let lo_r = round_down_page(e.lo);
        let hi_r = match round_up_page(e.hi) {
            Some(v) => v,
            None => return Err(PlanError::Overflow),
        };
        if lo_r < d.ram.hi && d.ram.lo < hi_r {
            return Err(PlanError::NonRamInBank);
        }
        i = i + 1;
    }

    let p = Plan {
        ram: d.ram,
        boot_prefix: d.boot_prefix,
        image,
        tables: d.tables,
        pool: d.candidate,
    };
    assert(plan_geometry(d, p));
    Ok(p)
}

// ---------------------------------------------------------------------------
// Reference values and a verified positive witness
// ---------------------------------------------------------------------------

/// A synthetic image end, not an observation of any real M2b image: no M2b link,
/// ELF or linker script exists yet. It is unaligned so the witness and tests
/// exercise outward page rounding, growing the envelope to `0x400B_B000`. The
/// real value comes from the linker and is compared by the admission adapter; it
/// is not authority here.
pub const REF_IMAGE_END: u64 = 0x400B_A123;
pub const REF_IMAGE_ROUNDED_END: u64 = 0x400B_B000;

/// The witness input, spelled as independent literals rather than through the
/// crate's constants. The executable `reference_descriptor` is proved equal to
/// it, so editing a pinned constant or a reviewed exclusion fails verification
/// here instead of silently moving the witness with it.
pub open spec fn witness_input() -> Descriptor {
    Descriptor {
        ram: Extent { lo: 0x4000_0000, hi: 0x4800_0000 },
        boot_prefix: Extent { lo: 0x4000_0000, hi: 0x4008_0000 },
        image: Extent { lo: 0x4008_0000, hi: 0x400B_A123 },
        tables: Extent { lo: 0x4020_0000, hi: 0x4021_0000 },
        candidate: Extent { lo: 0x4400_0000, hi: 0x4400_2000 },
        non_ram: [
            Extent { lo: 0x0000_0000, hi: 0x0800_0000 },
            Extent { lo: 0x0800_0000, hi: 0x0801_0000 },
            Extent { lo: 0x080a_0000, hi: 0x080c_0000 },
            Extent { lo: 0x0900_0000, hi: 0x0900_1000 },
            Extent { lo: 0x0901_0000, hi: 0x0901_1000 },
            Extent { lo: 0x0902_0000, hi: 0x0902_1000 },
            Extent { lo: 0x0903_0000, hi: 0x0903_1000 },
            Extent { lo: 0x0c00_0000, hi: 0x0e00_0000 },
            Extent { lo: 0x1000_0000, hi: 0x4000_0000 },
            Extent { lo: 0x0040_0000_0000, hi: 0x0040_0010_0000 },
        ],
        non_ram_count: 10,
    }
}

/// The exact plan the witness must produce, again as independent literals: the
/// only variable extent is the image end, here rounded from `0x400B_A123` to
/// `0x400B_B000`, and the pool is literally two pages.
pub open spec fn witness_plan() -> Plan {
    Plan {
        ram: Extent { lo: 0x4000_0000, hi: 0x4800_0000 },
        boot_prefix: Extent { lo: 0x4000_0000, hi: 0x4008_0000 },
        image: Extent { lo: 0x4008_0000, hi: 0x400B_B000 },
        tables: Extent { lo: 0x4020_0000, hi: 0x4021_0000 },
        pool: Extent { lo: 0x4400_0000, hi: 0x4400_2000 },
    }
}

/// The reviewed input values from `docs/m2b-platform.md`, as bounded plain data.
/// This is not authority: a caller may pass anything, and passing these values
/// admits nothing.
pub fn reference_descriptor() -> (d: Descriptor)
    ensures d == witness_input()
{
    Descriptor {
        ram: Extent { lo: RAM_LO, hi: RAM_HI },
        boot_prefix: Extent { lo: BOOT_PREFIX_LO, hi: BOOT_PREFIX_HI },
        image: Extent { lo: IMAGE_START, hi: REF_IMAGE_END },
        tables: Extent { lo: TABLES_LO, hi: TABLES_HI },
        candidate: Extent { lo: POOL_LO, hi: POOL_HI },
        non_ram: [
            Extent { lo: FLASH_LO, hi: FLASH_HI },
            Extent { lo: GICD_LO, hi: GICD_HI },
            Extent { lo: GICR_LO, hi: GICR_HI },
            Extent { lo: PL011_LO, hi: PL011_HI },
            Extent { lo: RTC_LO, hi: RTC_HI },
            Extent { lo: FWCFG_LO, hi: FWCFG_HI },
            Extent { lo: GPIO_LO, hi: GPIO_HI },
            Extent { lo: PLATFORM_BUS_LO, hi: PLATFORM_BUS_HI },
            Extent { lo: PCI_LO, hi: PCI_HI },
            Extent { lo: CXL_LO, hi: CXL_HI },
        ],
        non_ram_count: MAX_NON_RAM,
    }
}

/// Verified nonvacuity with no preconditions: the literal witness input is
/// proved `admissible` by computation over the literal ten-span list, the real
/// `plan` is called on it, and the result is proved to be exactly the literal
/// two-page plan. An always-rejecting planner, or one with a changed pin, cannot
/// satisfy this postcondition.
///
/// The result is an `Option` so the unreachable rejection arm cannot hand back a
/// plausible-looking plan: Verus erases `assert(false)`, and an executable
/// fallback equal to the expected plan would let the host witness pass even if
/// `plan` really rejected this input at runtime. Returning `None` there keeps the
/// runtime evidence honest -- the postcondition still forces `Some`, and a
/// runtime rejection would fail the witness test instead of impersonating it.
pub fn positive_scenario() -> (p: Option<Plan>)
    ensures p == Some(witness_plan())
{
    let d = reference_descriptor();
    assert(d == witness_input());
    proof {
        assert(admissible(witness_input())) by (compute);
        assert(rounded_page_end(0x400B_A123) == 0x400B_B000) by (compute);
    }
    assert(admissible(d));
    let r = plan(d);
    let p = match r {
        Ok(p) => {
            assert(p.ram == (Extent { lo: 0x4000_0000, hi: 0x4800_0000 }));
            assert(p.boot_prefix == (Extent { lo: 0x4000_0000, hi: 0x4008_0000 }));
            assert(p.image == (Extent { lo: 0x4008_0000, hi: 0x400B_B000 }));
            assert(p.tables == (Extent { lo: 0x4020_0000, hi: 0x4021_0000 }));
            assert(p.pool == (Extent { lo: 0x4400_0000, hi: 0x4400_2000 }));
            assert(p == witness_plan());
            p
        }
        Err(_) => {
            // `plan` rejects exactly the inadmissible inputs, and this one is
            // admissible, so this arm is unreachable. It returns `None` rather
            // than a copy of the expected plan: `assert(false)` is erased, so a
            // plan-shaped fallback would make the host witness pass on a real
            // rejection, while `None` fails it.
            assert(!admissible(d));
            assert(false);
            return None;
        }
    };
    Some(p)
}

} // verus!

#[cfg(test)]
extern crate std;

#[cfg(test)]
mod tests {
    use super::*;

    /// The reviewed values: the ten-span inventory, within `MAX_NON_RAM`.
    fn base() -> Descriptor {
        reference_descriptor()
    }

    fn expect_plan(d: Descriptor) -> Plan {
        match plan(d) {
            Ok(p) => p,
            Err(e) => panic!("expected a plan, got {e:?}"),
        }
    }

    fn expect_err(d: Descriptor) -> PlanError {
        match plan(d) {
            Ok(p) => panic!("expected rejection, got {p:?}"),
            Err(e) => e,
        }
    }

    fn with_non_ram(spans: &[Extent]) -> Descriptor {
        let mut d = base();
        let mut arr = [Extent { lo: 0, hi: 0 }; MAX_NON_RAM];
        let mut n = 0usize;
        while n < spans.len() && n < MAX_NON_RAM {
            arr[n] = spans[n];
            n += 1;
        }
        d.non_ram = arr;
        d.non_ram_count = n;
        d
    }

    #[test]
    fn positive_witness_is_the_exact_literal_plan() {
        // `None` here would mean the real `plan` rejected the reviewed input at
        // runtime; the proof says that cannot happen, and this comparison is what
        // would catch the mismatch instead of silently accepting a fallback.
        assert_eq!(
            positive_scenario(),
            Some(Plan {
                ram: Extent { lo: 0x4000_0000, hi: 0x4800_0000 },
                boot_prefix: Extent { lo: 0x4000_0000, hi: 0x4008_0000 },
                image: Extent { lo: 0x4008_0000, hi: 0x400B_B000 },
                tables: Extent { lo: 0x4020_0000, hi: 0x4021_0000 },
                pool: Extent { lo: 0x4400_0000, hi: 0x4400_2000 },
            })
        );
    }

    #[test]
    fn alternate_valid_inputs_plan_to_the_same_pinned_geometry() {
        // A different observed image end still plans, rounded outward.
        let mut d = base();
        d.image.hi = 0x4012_3456;
        let p = expect_plan(d);
        assert_eq!(p.image, Extent { lo: IMAGE_START, hi: 0x4012_4000 });

        // A different exclusion list plans when its declarations are usable.
        let d = with_non_ram(&[
            Extent { lo: 0x0800_0000, hi: 0x0801_0000 },
            Extent { lo: 0x0904_0000, hi: 0x0904_2000 },
        ]);
        let p = expect_plan(d);
        assert_eq!(p.pool, Extent { lo: POOL_LO, hi: POOL_HI });
    }

    #[test]
    fn a_nonempty_raw_image_is_required() {
        // A zero-length raw image is explicitly invalid, not merely a rounding
        // artifact: the base is pinned and page-aligned, so padding an empty
        // span would add nothing anyway.
        let mut d = base();
        d.image = Extent { lo: IMAGE_START, hi: IMAGE_START };
        assert_eq!(expect_err(d), PlanError::Empty);
    }

    #[test]
    fn exact_two_page_result() {
        let p = expect_plan(base());
        assert_eq!(p.ram, Extent { lo: RAM_LO, hi: RAM_HI });
        assert_eq!(p.boot_prefix, Extent { lo: BOOT_PREFIX_LO, hi: BOOT_PREFIX_HI });
        assert_eq!(p.image, Extent { lo: IMAGE_START, hi: REF_IMAGE_ROUNDED_END });
        assert_eq!(p.tables, Extent { lo: TABLES_LO, hi: TABLES_HI });
        assert_eq!(p.pool, Extent { lo: POOL_LO, hi: POOL_HI });
        assert_eq!(p.pool.hi - p.pool.lo, 2 * PAGE_SIZE);
        assert_eq!(p.tables.hi - p.tables.lo, 16 * PAGE_SIZE);
        assert_eq!(p.boot_prefix.hi, p.image.lo);
        assert!(p.image.hi <= p.tables.lo);
    }

    #[test]
    fn the_reviewed_inventory_uses_the_whole_bound() {
        assert_eq!(base().non_ram_count, MAX_NON_RAM);
        assert!(plan(base()).is_ok());
    }

    #[test]
    fn image_ending_at_the_first_table_page_is_accepted() {
        let mut d = base();
        d.image.hi = TABLES_LO;
        let p = expect_plan(d);
        assert_eq!(p.image, Extent { lo: IMAGE_START, hi: TABLES_LO });
        assert_eq!(p.image.hi, p.tables.lo);
    }

    #[test]
    fn image_crossing_the_table_page_by_one_byte_is_rejected() {
        let mut d = base();
        d.image.hi = TABLES_LO + 1;
        assert_eq!(expect_err(d), PlanError::BadImage);
    }

    #[test]
    fn image_crossing_the_table_page_by_one_page_is_rejected() {
        let mut d = base();
        d.image.hi = TABLES_LO + PAGE_SIZE;
        assert_eq!(expect_err(d), PlanError::BadImage);
    }

    #[test]
    fn image_rounding_starts_at_the_observed_end() {
        let mut d = base();
        d.image.hi = IMAGE_START + 1;
        let p = expect_plan(d);
        assert_eq!(p.image, Extent { lo: IMAGE_START, hi: IMAGE_START + PAGE_SIZE });

        let mut d = base();
        d.image.hi = IMAGE_START + PAGE_SIZE;
        let p = expect_plan(d);
        assert_eq!(p.image.hi, IMAGE_START + PAGE_SIZE);
    }

    #[test]
    fn image_rounding_overflow_is_rejected() {
        let mut d = base();
        d.image.hi = u64::MAX;
        assert_eq!(expect_err(d), PlanError::Overflow);

        let mut d = base();
        d.image.hi = u64::MAX - 1;
        assert_eq!(expect_err(d), PlanError::Overflow);
    }

    #[test]
    fn empty_and_reversed_spans_are_rejected() {
        let mut d = base();
        d.ram = Extent { lo: RAM_LO, hi: RAM_LO };
        assert_eq!(expect_err(d), PlanError::Empty);
        let mut d = base();
        d.boot_prefix = Extent { lo: BOOT_PREFIX_LO, hi: BOOT_PREFIX_LO };
        assert_eq!(expect_err(d), PlanError::Empty);
        let mut d = base();
        d.image = Extent { lo: IMAGE_START, hi: IMAGE_START };
        assert_eq!(expect_err(d), PlanError::Empty);
        let mut d = base();
        d.tables = Extent { lo: TABLES_LO, hi: TABLES_LO };
        assert_eq!(expect_err(d), PlanError::Empty);
        let mut d = base();
        d.candidate = Extent { lo: POOL_LO, hi: POOL_LO };
        assert_eq!(expect_err(d), PlanError::Empty);

        let mut d = base();
        d.ram = Extent { lo: RAM_HI, hi: RAM_LO };
        assert_eq!(expect_err(d), PlanError::Reversed);
        let mut d = base();
        d.boot_prefix = Extent { lo: BOOT_PREFIX_HI, hi: BOOT_PREFIX_LO };
        assert_eq!(expect_err(d), PlanError::Reversed);
        let mut d = base();
        d.image = Extent { lo: REF_IMAGE_END, hi: IMAGE_START };
        assert_eq!(expect_err(d), PlanError::Reversed);
        let mut d = base();
        d.tables = Extent { lo: TABLES_HI, hi: TABLES_LO };
        assert_eq!(expect_err(d), PlanError::Reversed);
        let mut d = base();
        d.candidate = Extent { lo: POOL_HI, hi: POOL_LO };
        assert_eq!(expect_err(d), PlanError::Reversed);
    }

    #[test]
    fn non_ram_count_above_the_bound_is_rejected() {
        let mut d = base();
        d.non_ram_count = MAX_NON_RAM + 1;
        assert_eq!(expect_err(d), PlanError::BadCount);
    }

    #[test]
    fn the_planner_does_not_check_the_device_inventory() {
        // Geometry alone is not admission: an empty non-RAM list still plans.
        // Inventory equality is the admission adapter's obligation.
        let p = expect_plan(with_non_ram(&[]));
        assert_eq!(p.image.hi, REF_IMAGE_ROUNDED_END);
    }

    #[test]
    fn unaligned_spans_are_rejected() {
        let mut d = base();
        d.ram.lo = RAM_LO + 0x800;
        assert_eq!(expect_err(d), PlanError::Unaligned);
        let mut d = base();
        d.boot_prefix.hi = BOOT_PREFIX_HI - 1;
        assert_eq!(expect_err(d), PlanError::Unaligned);
        let mut d = base();
        d.image.lo = IMAGE_START + 1;
        assert_eq!(expect_err(d), PlanError::Unaligned);
        let mut d = base();
        d.tables.lo = TABLES_LO + 1;
        assert_eq!(expect_err(d), PlanError::Unaligned);
        let mut d = base();
        d.candidate.hi = POOL_HI - 1;
        assert_eq!(expect_err(d), PlanError::Unaligned);
    }

    #[test]
    fn pinned_geometry_deviations_are_rejected() {
        // Bank: wrong size, then the same size one page lower.
        let mut d = base();
        d.ram.hi = RAM_HI - 0x1000;
        assert_eq!(expect_err(d), PlanError::BadRam);
        let mut d = base();
        d.ram = Extent { lo: RAM_LO - 0x1000, hi: RAM_HI - 0x1000 };
        assert_eq!(expect_err(d), PlanError::BadRam);

        // Boot prefix: shifted or resized.
        let mut d = base();
        d.boot_prefix.hi = BOOT_PREFIX_HI + 0x1000;
        assert_eq!(expect_err(d), PlanError::BadPrefix);
        let mut d = base();
        d.boot_prefix = Extent { lo: BOOT_PREFIX_LO + 0x1000, hi: BOOT_PREFIX_HI + 0x1000 };
        assert_eq!(expect_err(d), PlanError::BadPrefix);

        // Image base: pinned, even when aligned.
        let mut d = base();
        d.image.lo = IMAGE_START + PAGE_SIZE;
        assert_eq!(expect_err(d), PlanError::BadImage);

        // Tables: 15 pages, and the right size at the wrong address.
        let mut d = base();
        d.tables.hi = TABLES_HI - PAGE_SIZE;
        assert_eq!(expect_err(d), PlanError::BadTables);
        let mut d = base();
        d.tables = Extent { lo: 0x4100_0000, hi: 0x4101_0000 };
        assert_eq!(expect_err(d), PlanError::BadTables);

        // Pool, covering the `docs/m2b-platform.md` §2 negative list except the
        // crossing case (its own test): one page, a relocated pair inside the
        // bank, a pair inside a device aperture, and a pair outside the bank.
        let mut d = base();
        d.candidate.hi = POOL_HI - PAGE_SIZE;
        assert_eq!(expect_err(d), PlanError::BadCandidate);
        let mut d = base();
        d.candidate = Extent { lo: 0x4100_0000, hi: 0x4100_2000 };
        assert_eq!(expect_err(d), PlanError::BadCandidate);
        let mut d = base();
        d.candidate = Extent { lo: PL011_LO, hi: PL011_LO + 0x2000 };
        assert_eq!(expect_err(d), PlanError::BadCandidate);
        let mut d = base();
        d.candidate = Extent { lo: 0x5000_0000, hi: 0x5000_2000 };
        assert_eq!(expect_err(d), PlanError::BadCandidate);

        // Pool overlapping the table arena is never relocated.
        let mut d = base();
        d.candidate = Extent { lo: TABLES_LO, hi: TABLES_LO + 0x2000 };
        assert_eq!(expect_err(d), PlanError::BadCandidate);
    }

    #[test]
    fn candidate_crossing_the_bank_boundary_is_rejected() {
        // A candidate that straddles the bank edge is neither wholly inside nor
        // wholly outside, which §2 lists separately. Both spans here are
        // nonempty, ordered and page-aligned, so what rejects them is the pin
        // (and, for the second, that it reaches past the declared RAM), not
        // bounds or alignment.
        let mut d = base();
        d.candidate = Extent { lo: RAM_LO - PAGE_SIZE, hi: RAM_LO + PAGE_SIZE };
        assert_eq!(expect_err(d), PlanError::BadCandidate);

        let mut d = base();
        d.candidate = Extent { lo: RAM_HI - PAGE_SIZE, hi: RAM_HI + PAGE_SIZE };
        assert_eq!(expect_err(d), PlanError::BadCandidate);
    }

    #[test]
    fn duplicate_and_overlapping_non_ram_declarations_are_rejected() {
        let e = Extent { lo: GICD_LO, hi: GICD_HI };
        assert_eq!(expect_err(with_non_ram(&[e, e])), PlanError::Duplicate);

        assert_eq!(
            expect_err(with_non_ram(&[
                Extent { lo: 0x0800_0000, hi: 0x0800_2000 },
                Extent { lo: 0x0800_1000, hi: 0x0800_3000 },
            ])),
            PlanError::Overlap
        );

        assert_eq!(
            expect_err(with_non_ram(&[
                Extent { lo: 0x0800_0000, hi: 0x0800_4000 },
                Extent { lo: 0x0800_1000, hi: 0x0800_2000 },
            ])),
            PlanError::Overlap
        );
    }

    #[test]
    fn adjacent_non_ram_declarations_may_block_the_same_page() {
        let d = with_non_ram(&[
            Extent { lo: 0x0800_0100, hi: 0x0800_0800 },
            Extent { lo: 0x0800_0800, hi: 0x0800_0F00 },
        ]);
        assert!(plan(d).is_ok());
    }

    #[test]
    fn non_ram_inside_the_bank_is_rejected() {
        assert_eq!(
            expect_err(with_non_ram(&[Extent { lo: 0x4100_0000, hi: 0x4100_1000 }])),
            PlanError::NonRamInBank
        );
    }

    #[test]
    fn non_ram_straddling_the_bank_edges_is_rejected() {
        // The last bank page is excluded by a declaration that starts inside it.
        assert_eq!(
            expect_err(with_non_ram(&[
                Extent { lo: RAM_HI - 0x800, hi: RAM_HI + 0x800 },
            ])),
            PlanError::NonRamInBank
        );
        // The first bank page is excluded once the rounded end reaches it.
        assert_eq!(
            expect_err(with_non_ram(&[
                Extent { lo: RAM_LO - 0x800, hi: RAM_LO + 1 },
            ])),
            PlanError::NonRamInBank
        );
    }

    #[test]
    fn non_ram_touching_the_bank_edges_is_accepted() {
        let d = with_non_ram(&[
            Extent { lo: RAM_LO - 0x800, hi: RAM_LO },
            Extent { lo: RAM_HI, hi: RAM_HI + 0x1000 },
        ]);
        assert!(plan(d).is_ok());
    }

    #[test]
    fn non_ram_rounding_overflow_is_rejected() {
        assert_eq!(
            expect_err(with_non_ram(&[
                Extent { lo: u64::MAX - 0x100, hi: u64::MAX },
            ])),
            PlanError::Overflow
        );
    }

    #[test]
    fn non_ram_empty_or_reversed_entry_is_rejected() {
        assert_eq!(
            expect_err(with_non_ram(&[Extent { lo: 0, hi: 0 }])),
            PlanError::Empty
        );
        assert_eq!(
            expect_err(with_non_ram(&[Extent { lo: 0x1000, hi: 0x800 }])),
            PlanError::Reversed
        );
    }

    #[test]
    fn rejection_returns_no_plan() {
        let mut d = base();
        d.non_ram[0] = d.non_ram[1];
        assert!(matches!(plan(d), Err(PlanError::Duplicate)));
    }
}
