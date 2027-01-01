//! Exact read-only mapping of the PVH module after the early root is retired.

use super::{BLOCK, NX, OFFSET, PAGE, PRESENT, Tables, layout};
use core::{arch::x86_64::__cpuid, ops::Range};
use keruba_linux::pvh::MemoryMap;

pub(super) const ARCHIVE: usize = layout::INPUTS.start;
pub(super) const INPUT_TABLES: usize = layout::MAX_ARCHIVE.div_ceil(BLOCK);

const _: () = {
    assert!(ARCHIVE.is_multiple_of(BLOCK));
    assert!(ARCHIVE + INPUT_TABLES * BLOCK <= super::SCRATCH);
};

pub(super) fn supports_ram(
    map: &MemoryMap,
    archive: &Range<usize>,
    high_mmio: Option<&Range<usize>>,
) -> bool {
    let end = map
        .ranges()
        .last()
        .map_or(0, |bank| bank.end)
        .max(archive.end)
        .max(high_mmio.map_or(0, |window| window.end));
    let bits = usize::BITS - (end - 1).leading_zeros();
    __cpuid(0x8000_0000).eax >= 0x8000_0008 && __cpuid(0x8000_0008).eax & 0xff >= bits
}

pub(super) fn map_inputs(tables: &mut Tables, archive: Range<usize>) {
    assert!(archive.start.is_multiple_of(PAGE) && archive.len() <= layout::MAX_ARCHIVE);
    let start = (ARCHIVE - OFFSET) / BLOCK;
    for (i, pa) in archive.step_by(PAGE).enumerate() {
        let (dir, leaf) = (i / 512, i % 512);
        let table = &mut tables.inputs[dir];
        if leaf == 0 {
            assert_eq!(tables.ram.get(start + dir), 0);
            tables.ram.set(start + dir, table.supervisor());
        }
        table.set(leaf, pa as u64 | PRESENT | NX);
    }
}
