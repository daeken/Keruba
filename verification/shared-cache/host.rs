#![allow(dead_code)]

#[path = "../../kernel/linux/src/fdt.rs"]
mod fdt;
#[path = "../../kernel/linux/src/layout.rs"]
mod layout;
#[cfg(feature = "server-root")]
#[path = "../../kernel/linux/src/shared_cache_geometry.rs"]
mod shared_cache;

use std::collections::HashSet;

const PAGE: usize = 4096;
const BASE_START: usize = 0x4e00_0000;
const BASE_END: usize = 0x4f00_0000;
const EXTRA_START: usize = 0x4820_0000;
const EXTRA_END: usize = 0x4a00_0000;

#[cfg(not(keruba_shared))]
#[test]
fn low_bank_enumerates_every_frame_between_image_and_pool() {
    let mut selected = HashSet::new();
    assert_eq!(layout::IMAGE.end, 0x43e0_0000);
    assert_eq!(layout::POOL.start, 0x4400_0000);
    assert!(layout::POOL.end <= layout::INPUTS.start);
    assert_eq!(
        layout::dtb_range(layout::SHARED.start, layout::MAX_DTB),
        Err(layout::Error::Dtb)
    );
    assert!(layout::dtb_range(layout::INPUTS.start, layout::MAX_DTB).is_ok());
    for index in 0..512 {
        let start = layout::shared_cache_address(index).unwrap();
        assert_eq!(start, layout::IMAGE.end + index * PAGE);
        assert!(selected.insert(start));
        assert!(start + PAGE <= layout::POOL.start);
        assert_eq!(start - 0x4000_0000, 0x03e0_0000 + index * PAGE);
    }
    for index in [512, 513, usize::MAX / PAGE, usize::MAX] {
        assert_eq!(layout::shared_cache_address(index), None);
    }
}

#[cfg(keruba_shared)]
#[test]
fn compiled_layout_selects_every_cache_page_exactly_once() {
    let base = (BASE_START..BASE_END).step_by(PAGE);
    let extra = (EXTRA_START..EXTRA_END).step_by(PAGE);
    let mut expected: Vec<_> = base.collect();
    if cfg!(feature = "server-root") {
        expected.extend(extra);
    }
    let mut selected = HashSet::with_capacity(expected.len());
    for (index, &address) in expected.iter().enumerate() {
        let actual = layout::shared_cache_address(index).unwrap();
        assert_eq!(actual, address, "cache index {index}");
        assert_eq!(actual % PAGE, 0);
        assert!(
            selected.insert(actual),
            "duplicate physical page {actual:#x}"
        );
    }
    assert_eq!(selected.len(), expected.len());
    for index in [
        expected.len(),
        expected.len() + 1,
        11_776,
        usize::MAX / PAGE,
        usize::MAX,
    ] {
        assert_eq!(
            layout::shared_cache_address(index),
            None,
            "cache index {index}"
        );
    }
}

#[cfg(feature = "server-root")]
#[test]
fn either_supplied_extent_disables_the_extra_cache_if_it_has_a_common_byte() {
    let points = [
        0,
        EXTRA_START - 1,
        EXTRA_START,
        EXTRA_START + 1,
        EXTRA_END - 1,
        EXTRA_END,
        EXTRA_END + 1,
        usize::MAX,
    ];
    for start in points {
        for end in points {
            let first_common_byte = start.max(EXTRA_START);
            let has_common_byte = first_common_byte < end.min(EXTRA_END);
            assert_eq!(
                shared_cache::extra_available(start, end, 0, 0),
                !has_common_byte
            );
            assert_eq!(
                shared_cache::extra_available(0, 0, start, end),
                !has_common_byte
            );
        }
    }
    assert!(!shared_cache::extra_available(
        EXTRA_START,
        EXTRA_END,
        0,
        EXTRA_START
    ));
    assert!(!shared_cache::extra_available(
        EXTRA_END,
        usize::MAX,
        EXTRA_START,
        EXTRA_END
    ));
}
