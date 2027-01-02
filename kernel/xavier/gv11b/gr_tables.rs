//! Borrowed R32 GV11B graphics software-table operations, in GPU BAR0 byte offsets.
//! Call each replay at its corresponding device or golden-context setup phase.
//! Topology programming, context switching and hardware access belong to the caller.
//!
//! R32 general table replay and idle polling:
//! https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/gk20a/gr_gk20a.c#L1289-L1364
//! https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/gk20a/gr_gk20a.c#L4328-L4399
//! https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/gk20a/gr_gk20a.c#L305-L381
//! Pinned GV11B per-VEID replay, also in gfx-ref/r32/gv11b/gr_gv11b.c:2722-2781:
//! https://github.com/OE4T/linux-nvgpu/blob/cd26a9e24802bf0c6be4c9d7faa112906c1b8977/drivers/gpu/nvgpu/gv11b/gr_gv11b.c#L2722-L2781

use super::netlist::{Netlist, Section};
use core::iter::once;
#[cfg(test)]
use core::iter::successors;

const BUNDLE_ADDRESS: u32 = 0x400200;
const BUNDLE_DATA: u32 = 0x400204;
const BUNDLE_CONFIG: u32 = 0x400208;
const GO_IDLE_TIMEOUT: u32 = 0x404154;
const MME_INDEX: u32 = 0x404488;
const MME_DATA: u32 = 0x40448c;
const GO_IDLE: u32 = 0xe100;
const VEID_MASK: u32 = 0x3f << 20;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Idle {
    FrontEnd,
    Graphics,
}

#[cfg(test)]
impl Idle {
    /// R32 sleeps in these microsecond ranges after each unsuccessful poll.
    /// The caller supplies its deadline and stops polling as soon as idle.
    pub fn retry_delays_us(self) -> impl Iterator<Item = core::ops::RangeInclusive<u32>> {
        successors(Some(10u32), |&delay| Some((delay * 2).min(200))).map(|delay| delay..=delay * 2)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Operation {
    Write { offset: u32, value: u32 },
    Wait(Idle),
}

const fn write(offset: u32, value: u32) -> Operation {
    Operation::Write { offset, value }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RegisterTable {
    NonContext,
    Context,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    Missing(Section),
    Register(u32),
    SubcontextCount(u32),
    OccupiedVeidField(u32),
}

fn section<'a>(netlist: &Netlist<'a>, id: Section) -> Result<&'a [u8], Error> {
    netlist
        .section(id)
        .map(|r| r.bytes)
        .ok_or(Error::Missing(id))
}

// Netlist::parse verifies record lengths. Both direct formats put data last.
fn records(bytes: &[u8], stride: usize) -> impl Iterator<Item = (u32, u32)> + Clone {
    bytes.chunks_exact(stride).map(move |row| {
        let addr = u32::from_le_bytes(*row.first_chunk().unwrap());
        let data = u32::from_le_bytes(*row.last_chunk().unwrap());
        (addr, data)
    })
}

fn direct(bytes: &[u8], stride: usize) -> Result<impl Iterator<Item = Operation> + '_, Error> {
    let rows = records(bytes, stride);
    for (offset, _) in rows.clone() {
        // Direct writes are limited to aligned registers in the GR pages used
        // by the R32.6.1 silicon graphics tables. New pages need source review.
        if offset & 3 != 0
            || !matches!(
                offset >> 12,
                0x400 | 0x404..=0x408 | 0x40a | 0x418 | 0x419 | 0x41b | 0x481
            )
        {
            return Err(Error::Register(offset));
        }
    }
    Ok(rows.map(|(offset, value)| write(offset, value)))
}

/// Replay direct writes in source order. Context triples carry an index between
/// offset and data. The device-specific setup around these lists supplies its
/// own waits, including reset-time memory scrubbing for the non-context list.
pub fn registers<'a>(
    netlist: &Netlist<'a>,
    table: RegisterTable,
) -> Result<impl Iterator<Item = Operation> + 'a, Error> {
    let (id, stride) = match table {
        RegisterTable::NonContext => (Section::SwNonCtxLoad, 8),
        RegisterTable::Context => (Section::SwCtxLoad, 12),
    };
    direct(section(netlist, id)?, stride)
}

// Each table has an independent data latch. Its first value must be written,
// even when zero. Every row still issues its own index or address trigger.
fn latched(bytes: &[u8]) -> impl Iterator<Item = (u32, Option<u32>)> + '_ {
    records(bytes, 8).scan(None, |last, (addr, data)| {
        let changed = last.replace(data) != Some(data);
        Some((addr, changed.then_some(data)))
    })
}

fn method_ops(bytes: &[u8]) -> impl Iterator<Item = Operation> + '_ {
    latched(bytes)
        .flat_map(|(index, data)| {
            data.map(|value| write(MME_DATA, value))
                .into_iter()
                .chain(once(write(MME_INDEX, index | (1 << 31))))
        })
        .chain(once(Operation::Wait(Idle::Graphics)))
}

/// Initialize MME shadow RAM with the full class/method index from each row.
pub fn methods<'a>(netlist: &Netlist<'a>) -> Result<impl Iterator<Item = Operation> + 'a, Error> {
    Ok(method_ops(section(netlist, Section::SwMethodInit)?))
}

/// R32 restores these settings if a bundle wait fails. An abandoned iterator
/// has no side effects. A future executor must perform this cleanup itself.
pub const fn bundle_cleanup() -> [Operation; 2] {
    [write(BUNDLE_CONFIG, 0), write(GO_IDLE_TIMEOUT, 0x1800)]
}

fn bundle_ops<'a>(
    ordinary: &'a [u8],
    per_veid: &'a [u8],
    subcontexts: u32,
) -> Result<impl Iterator<Item = Operation> + 'a, Error> {
    if !(1..=64).contains(&subcontexts) {
        return Err(Error::SubcontextCount(subcontexts));
    }
    for (addr, _) in records(per_veid, 8) {
        if addr & VEID_MASK != 0 {
            return Err(Error::OccupiedVeidField(addr));
        }
    }

    let global = latched(ordinary).flat_map(|(addr, data)| {
        [
            data.map(|v| write(BUNDLE_DATA, v)),
            Some(write(BUNDLE_ADDRESS, addr)),
            (addr & 0xffff == GO_IDLE).then_some(Operation::Wait(Idle::Graphics)),
            Some(Operation::Wait(Idle::FrontEnd)),
        ]
        .into_iter()
        .flatten()
    });
    let veid = latched(per_veid).flat_map(move |(addr, data)| {
        let go_idle = addr & 0xffff == GO_IDLE;
        let triggers = if go_idle { 1 } else { subcontexts };
        let wait = if go_idle {
            Idle::Graphics
        } else {
            Idle::FrontEnd
        };
        data.map(|v| write(BUNDLE_DATA, v))
            .into_iter()
            .chain((0..triggers).flat_map(move |id| {
                [
                    write(BUNDLE_ADDRESS, addr | (id << 20)),
                    Operation::Wait(wait),
                ]
            }))
    });

    let [disable_override, restore_timeout] = bundle_cleanup();
    Ok([write(GO_IDLE_TIMEOUT, 0), write(BUNDLE_CONFIG, 1 << 31)]
        .into_iter()
        .chain(global)
        .chain(veid)
        .chain([
            disable_override,
            Operation::Wait(Idle::Graphics),
            restore_timeout,
        ]))
}

/// Golden-context bundle replay. The caller supplies the hardware subcontext
/// count. R32 GV11B installs the VEID hook and leaves the separate Bundle64
/// hook unset, so this path emits operations only for sections 4 and 28.
pub fn bundles<'a>(
    netlist: &Netlist<'a>,
    subcontexts: u32,
) -> Result<impl Iterator<Item = Operation> + 'a, Error> {
    bundle_ops(
        section(netlist, Section::SwBundleInit)?,
        section(netlist, Section::SwVeidBundleInit)?,
        subcontexts,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use Operation::Wait;

    fn words(words: &[u32]) -> Vec<u8> {
        words.iter().flat_map(|v| v.to_le_bytes()).collect()
    }

    #[test]
    fn direct_writes_keep_order_and_use_the_last_dword() {
        let aiv = words(&[0x404080, 9, 11, 0x404080, 0x10000, 7]);
        assert_eq!(
            direct(&aiv, 12).unwrap().collect::<Vec<_>>(),
            [write(0x404080, 11), write(0x404080, 7)]
        );
        for bad in [0x404081, 0x100000, 0x409000] {
            let rows = words(&[0x404080, 0, bad, 1]);
            assert_eq!(direct(&rows, 8).err(), Some(Error::Register(bad)));
        }
    }

    #[test]
    fn mme_data_is_latched_but_every_encoded_index_triggers() {
        let rows = words(&[0x0080_902d, 0, 0x0081_c397, 0, 0x0080_902d, 5]);
        assert_eq!(
            method_ops(&rows).collect::<Vec<_>>(),
            [
                write(MME_DATA, 0),
                write(MME_INDEX, 0x8080_902d),
                write(MME_INDEX, 0x8081_c397),
                write(MME_DATA, 5),
                write(MME_INDEX, 0x8080_902d),
                Wait(Idle::Graphics),
            ]
        );
    }

    #[test]
    fn veid_restarts_the_latch_and_go_idle_waits_once_for_all_subcontexts() {
        let ordinary = words(&[0x321, 3, 0x1e100, 3]);
        let per_veid = words(&[0x352, 3, 0x1e100, 7]);
        let operations: Vec<_> = bundle_ops(&ordinary, &per_veid, 2).unwrap().collect();
        assert_eq!(
            operations,
            [
                write(GO_IDLE_TIMEOUT, 0),
                write(BUNDLE_CONFIG, 1 << 31),
                write(BUNDLE_DATA, 3),
                write(BUNDLE_ADDRESS, 0x321),
                Wait(Idle::FrontEnd),
                write(BUNDLE_ADDRESS, 0x1e100),
                Wait(Idle::Graphics),
                Wait(Idle::FrontEnd),
                write(BUNDLE_DATA, 3),
                write(BUNDLE_ADDRESS, 0x352),
                Wait(Idle::FrontEnd),
                write(BUNDLE_ADDRESS, 0x10_0352),
                Wait(Idle::FrontEnd),
                write(BUNDLE_DATA, 7),
                write(BUNDLE_ADDRESS, 0x1e100),
                Wait(Idle::Graphics),
                write(BUNDLE_CONFIG, 0),
                Wait(Idle::Graphics),
                write(GO_IDLE_TIMEOUT, 0x1800),
            ]
        );
    }

    #[test]
    fn veid_field_limits_and_conditional_wait_delays() {
        let rows = words(&[0x352, 1]);
        let last = write(BUNDLE_ADDRESS, 0x03f0_0352);
        assert_eq!(
            bundle_ops(&[], &rows, 64)
                .unwrap()
                .filter(|&op| op == last)
                .count(),
            1
        );
        for n in [0, 65, u32::MAX] {
            assert_eq!(
                bundle_ops(&[], &rows, n).err(),
                Some(Error::SubcontextCount(n))
            );
        }
        let conflict = words(&[1 << 20, 0]);
        assert_eq!(
            bundle_ops(&[], &conflict, 1).err(),
            Some(Error::OccupiedVeidField(1 << 20))
        );
        assert_eq!(
            Idle::FrontEnd.retry_delays_us().take(7).collect::<Vec<_>>(),
            [
                10..=20,
                20..=40,
                40..=80,
                80..=160,
                160..=320,
                200..=400,
                200..=400
            ]
        );
    }

    #[test]
    #[ignore = "requires R32.6.1 NETD_img.bin in KERUBA_GV11B_NETLIST_TEST_DIR"]
    fn stock_netd_graphics_operations() {
        let dir = std::env::var_os("KERUBA_GV11B_NETLIST_TEST_DIR").unwrap();
        let input = std::fs::read(
            std::path::PathBuf::from(dir).join(super::super::netlist::PRODUCTION_FILENAME),
        )
        .unwrap();
        let net = Netlist::parse(&input).unwrap();
        assert_eq!(
            registers(&net, RegisterTable::NonContext).unwrap().count(),
            325
        );
        assert_eq!(
            registers(&net, RegisterTable::Context).unwrap().count(),
            789
        );
        assert_eq!(methods(&net).unwrap().count(), 237 + 1537 + 1);
        // 959 ordinary triggers, four ordinary GO_IDLEs; 21 replicated
        // per-VEID triggers and one global GO_IDLE in the VEID list.
        for n in [1, 64] {
            let mut counts = [0; 5];
            for op in bundles(&net, n).unwrap() {
                let i = match op {
                    Operation::Write {
                        offset: BUNDLE_DATA,
                        ..
                    } => 0,
                    Operation::Write {
                        offset: BUNDLE_ADDRESS,
                        ..
                    } => 1,
                    Wait(Idle::FrontEnd) => 2,
                    Wait(Idle::Graphics) => 3,
                    Operation::Write { .. } => 4,
                };
                counts[i] += 1;
            }
            assert_eq!(
                counts,
                [214 + 9, 959 + 21 * n + 1, 959 + 21 * n, 4 + 1 + 1, 4]
            );
        }
    }
}
