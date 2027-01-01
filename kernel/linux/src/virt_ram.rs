//! AArch64 virt boot on a firmware-sized frame pool. The FDT is consumed
//! with translation off. Only the admitted initrd needs a persistent view.
use super::{
    __image_end, BLOCK, Inputs, KERNEL, PAGE, RO, TABLES, Tables, Uart, dynamic, fdt, layout,
    poweroff, runtime, start_personality,
};
use core::{
    ops::Range,
    ptr::{addr_of_mut, read_volatile},
};
use keruba_linux::{vfs::info::CommandLine, xavier::MemoryMap};

const DIRECTORY: usize = 512 * BLOCK;
const WINDOW: Range<usize> = 96 * DIRECTORY..128 * DIRECTORY;
const DIRS: usize = (WINDOW.end - WINDOW.start) / DIRECTORY;
// At most two boundary blocks need individual page descriptors.
pub(super) const INPUT_TABLES: usize = DIRS + 2;
const _: () = {
    assert!(super::super::USER_LIMIT <= WINDOW.start);
    assert!(WINDOW.end == super::dynamic::METADATA_START);
};

struct Handoff {
    memory: MemoryMap,
    archive: Range<usize>,
    cmdline: CommandLine,
    root: Option<bool>,
    cpus: usize,
    audit: bool,
}

/// Preserve the physical offset within a 2 MiB block so fully covered
/// blocks can use one L2 descriptor. Partial blocks never alias free RAM.
fn alias(physical: &Range<usize>) -> Option<Range<usize>> {
    if physical.is_empty() {
        return Some(0..0);
    }
    let start = WINDOW.start + physical.start % BLOCK;
    let end = start.checked_add(physical.len())?;
    (end <= WINDOW.end).then_some(start..end)
}

pub(super) fn map_inputs(tables: &mut Tables, physical: Range<usize>) {
    let view = alias(&physical).expect("validated initrd view");
    let mut edge = DIRS;
    let mut pa = physical.start / PAGE * PAGE;
    let mut va = view.start / PAGE * PAGE;
    while va < view.end {
        let root = va / DIRECTORY;
        let dir = root - WINDOW.start / DIRECTORY;
        let index = va / BLOCK % 512;
        let descriptor = tables.inputs[dir].descriptor();
        if tables.root.get(root) == 0 {
            tables.root.set(root, descriptor);
        }
        assert_eq!(tables.root.get(root), descriptor);
        assert_eq!(tables.inputs[dir].get(index), 0);
        if va.is_multiple_of(BLOCK) && view.end - va >= BLOCK {
            tables.inputs[dir].set(index, pa as u64 | KERNEL | RO | 1);
            va += BLOCK;
            pa += BLOCK;
        } else {
            let limit = (va / BLOCK + 1) * BLOCK;
            let leaf = &mut tables.inputs[edge];
            while va < limit.min(view.end) {
                leaf.set(va / PAGE % 512, pa as u64 | KERNEL | RO | 3);
                va += PAGE;
                pa += PAGE;
            }
            let word = leaf.descriptor();
            tables.inputs[dir].set(index, word);
            edge += 1;
        }
    }
}

/// The boot ABI supplies a readable FDT at x0. Bound the reads before
/// parsing. Nothing borrowed from the physical FDT survives this function.
unsafe fn preflight(dtb: usize) -> Result<Handoff, &'static str> {
    const PA_END: usize = 1 << 40;
    let image_end = (&raw const __image_end) as usize;
    if !dtb.is_multiple_of(8) || dtb < layout::RAM.start || dtb > PA_END - 40 {
        return Err("DTB placement");
    }
    // SAFETY: x0 supplies a readable, aligned boot header with translation off.
    let size = u32::from_be(unsafe { read_volatile((dtb + 4) as *const u32) }) as usize;
    if !(40..=layout::MAX_DTB).contains(&size)
        || size > PA_END - dtb
        || (dtb < image_end && dtb + size > layout::IMAGE.start)
    {
        return Err("DTB extent");
    }
    // SAFETY: the loader owns this immutable extent until admission completes.
    let blob = unsafe { core::slice::from_raw_parts(dtb as *const u8, size) };
    let (info, cpus, memory) =
        fdt::parse_memory(blob, image_end, dtb).map_err(|_| "firmware memory map")?;
    #[cfg(feature = "disk")]
    let root = info.disk_root();
    #[cfg(not(feature = "disk"))]
    let root = None;
    let archive = info.initrd_start..info.initrd_end;
    let has = |arg: &[u8]| info.bootargs.split(|b| *b == b' ').any(|s| s == arg);
    if root.is_none() && (!has(b"rdinit=/init") || archive.is_empty()) {
        return Err("rdinit");
    }
    alias(&archive).ok_or("initrd view")?;
    Ok(Handoff {
        memory,
        archive,
        cpus,
        root,
        audit: has(b"keruba.audit=memory"),
        cmdline: CommandLine::new(info.bootargs),
    })
}

fn refuse(uart: &Uart, reason: &str) -> ! {
    uart.write_args(format_args!("Keruba boot refused {reason}\n"));
    uart.sync();
    poweroff()
}

#[unsafe(no_mangle)]
unsafe extern "C" fn linux_boot(dtb: usize) -> ! {
    // SAFETY: the unique primary enters with translation off and x0 provided
    // by the loader. No children are running and no previous boot refs exist.
    let result = unsafe { preflight(dtb) };
    let archive = result.as_ref().map_or(0..0, |h| h.archive.clone());
    let tables = unsafe { &mut *addr_of_mut!(TABLES) };
    // SAFETY: activation maps the linked image and devices, plus at most
    // one read-only input. A failed parse leaves the input view absent.
    unsafe { tables.activate(archive) };
    let (uart, tick) = unsafe { runtime::claim() }.expect("virt platform");
    uart.write_args(format_args!("Keruba arm64 / FDT {dtb:#x}\n"));
    let h = result.unwrap_or_else(|why| refuse(&uart, why));
    // SAFETY: preflight excluded the linked image and both loader inputs.
    let pages = unsafe { dynamic::initialize(tables, &uart, h.memory) }
        .unwrap_or_else(|| refuse(&uart, "physical memory workspace"));
    let inputs = Inputs {
        cmdline: h.cmdline,
        cpus: h.cpus,
        root: h.root,
        audit: h.audit,
        archive: alias(&h.archive).expect("validated initrd view"),
        pages,
    };
    // SAFETY: CPU 0 hands over its unique tables, device tokens and pages.
    unsafe { start_personality(tables, uart, tick, inputs) }
}
