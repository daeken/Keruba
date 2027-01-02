//! Tegra address reservations and DMA bindings share the hardware VM
//! builder with Nouveau. An inactive address space retains a checked plan.
//! A live channel must install and invalidate it before old pins can go.
extern crate alloc;

use self::alloc::{rc::Rc, vec::Vec};
use super::{
    address_space::{self, AddressSpace, PAGE_4K, Placement},
    mapping::MapRequest,
};
use crate::{
    fd::prime::Buffer,
    nouveau::{Ranges, submit::BindOp, syncobj::UserMemory},
    vfs::Result,
};

struct Mapping {
    va: u64,
    bytes: u64,
    automatic: bool,
    refs: u32,
}

pub struct Vm {
    area: AddressSpace,
    maps: Vec<Mapping>,
    pub(super) retired_lanes: u8,
    ranges: Ranges,
}

impl Vm {
    pub fn new(area: AddressSpace) -> Self {
        Self {
            area,
            maps: Vec::new(),
            retired_lanes: 0,
            ranges: Ranges::new(),
        }
    }

    pub fn ranges(&self) -> &Ranges {
        &self.ranges
    }

    pub(super) fn map_counter(
        &mut self,
        id: u32,
        install: impl FnOnce(&Ranges) -> Result<()>,
    ) -> Result<()> {
        let ids = self.ranges.syncpoints_mut();
        if ids.contains(&id) {
            return Err(17);
        }
        ids.try_reserve(1).map_err(|_| 12)?;
        ids.push(id);
        if let Err(e) = install(&self.ranges) {
            self.ranges.syncpoints_mut().pop();
            return Err(e);
        }
        Ok(())
    }

    pub(super) fn drop_counter(&mut self, id: u32) {
        self.ranges.syncpoints_mut().retain(|point| *point != id);
    }

    pub fn query(
        &mut self,
        request: u32,
        data: &mut [u8],
        user: &mut impl UserMemory,
    ) -> Result<()> {
        if !matches!(
            request,
            address_space::GET_SYNC_RO_MAP | address_space::GET_VA_REGIONS
        ) {
            return Err(25);
        }
        self.area.ioctl(request, data, user)
    }

    /// R32 keeps sparse intervals alive across individual unmaps. Freeing
    /// the reservation removes every mapping within it, including duplicate
    /// references. Never release a BO before the new root has been installed.
    pub fn change_area(
        &mut self,
        request: u32,
        data: &mut [u8],
        install: impl FnOnce(&Ranges) -> Result<()>,
    ) -> Result<()> {
        match request {
            address_space::ALLOC_SPACE => {
                let region = self.area.allocate(data)?;
                let result = if self.overlaps(region.start, region.end) {
                    Err(16)
                } else if region.sparse {
                    let op = BindOp::ReserveSparse {
                        addr: region.start,
                        bytes: region.bytes(),
                    };
                    self.rebuild(op, install)
                } else {
                    Ok(())
                };
                if let Err(err) = result {
                    self.area.release(region.start);
                    return Err(err);
                }
                data[16..24].copy_from_slice(&region.start.to_le_bytes());
                Ok(())
            }
            address_space::FREE_SPACE => {
                let data = data.get(..16).ok_or(14)?;
                let address = u64::from_le_bytes(data[..8].try_into().unwrap());
                let Some(region) = self.area.reservation(address, 1) else {
                    return Ok(());
                };
                let addr = region.start;
                let bytes = region.bytes();
                if region.sparse {
                    self.rebuild(BindOp::ReleaseSparse { addr, bytes }, install)?;
                } else if self.overlaps(addr, region.end) {
                    if self.maps.iter().any(|m| m.automatic && m.va == addr) {
                        // An automatic MAP_BUFFER owns its own VA allocation.
                        // It has no matching ALLOC_SPACE to release.
                        return Ok(());
                    }
                    self.rebuild(BindOp::Unmap { addr, bytes }, install)?;
                }
                self.maps.retain(|m| m.va < addr || m.va >= region.end);
                self.area.release(addr);
                Ok(())
            }
            _ => Err(25),
        }
    }

    fn rebuild(&mut self, op: BindOp, install: impl FnOnce(&Ranges) -> Result<()>) -> Result<()> {
        let next = self.ranges.plan(&[op], |_| Err(22))?;
        install(&next)?;
        self.ranges = next;
        Ok(())
    }

    fn overlaps(&self, start: u64, end: u64) -> bool {
        self.maps
            .iter()
            .any(|m| m.va < end && start < m.va + m.bytes)
    }

    pub fn map(
        &mut self,
        req: MapRequest,
        buffer: &Buffer,
        install: impl FnOnce(&Ranges) -> Result<()>,
    ) -> Result<u64> {
        // Linear dma-buf backing. The hardware message selector and
        // L2 policy both belong to the GPU mapping, not the backing.
        // Both IO_COHERENT and PLATFORM_ATOMIC use that aperture.
        // Retain coherence even if the caller does not request it.
        if !buffer.linear() || !buffer.layout.coherent {
            return Err(95);
        }
        let span = req.span(buffer.layout.size)?;
        let automatic = req.va.is_none();
        if automatic && self.area.userspace_managed() {
            return Err(22);
        }
        // Re-import of the same pages (including via a duplicated fd)
        // retains the GPU mapping independently of the CPU description.
        // The R32 userspace-managed mode has no mapping cache. Every
        // fixed request must name a completely free span.
        let managed = self.area.userspace_managed();
        if !managed {
            for m in &mut self.maps {
                if m.automatic != automatic
                    || req.va.is_some_and(|a| a != m.va)
                    || m.bytes != span.bytes
                {
                    continue;
                }
                let binding = self.ranges.lookup(m.va).ok_or(5)?;
                if binding.offset == span.offset
                    && binding.kind == req.kind as u8
                    && binding.gpu_cacheable == req.cacheable
                    && Rc::ptr_eq(binding.backing, &buffer.pages)
                {
                    m.refs = m.refs.checked_add(1).ok_or(75)?;
                    return Ok(m.va);
                }
            }
        }
        self.maps.try_reserve(1).map_err(|_| 12)?;
        let va = match req.va {
            Some(va) => {
                self.area.region_for(va, span.bytes, PAGE_4K).ok_or(22)?;
                if self.area.reservation(va, span.bytes).is_none()
                    && (!managed
                        || self
                            .area
                            .reservations()
                            .iter()
                            .any(|r| r.start < va + span.bytes && va < r.end))
                {
                    return Err(22);
                }
                if self.overlaps(va, va + span.bytes) {
                    return Err(16);
                }
                va
            }
            None => {
                let pages = u32::try_from(span.bytes / u64::from(PAGE_4K)).map_err(|_| 22)?;
                self.area
                    .reserve(pages, PAGE_4K, Placement::Aligned(0))?
                    .start
            }
        };
        let op = BindOp::Map {
            addr: va,
            bytes: span.bytes,
            handle: req.fd + 1,
            offset: span.offset,
            kind: req.kind as u8,
        };
        let next = self
            .ranges
            .plan_with_cache(&[op], req.cacheable, |_| {
                Ok((buffer.pages.clone(), buffer.layout.size))
            })
            .and_then(|next| {
                install(&next)?;
                Ok(next)
            });
        match next {
            Ok(next) => {
                self.ranges = next;
                self.maps.push(Mapping {
                    va,
                    bytes: span.bytes,
                    automatic,
                    refs: 1,
                });
                Ok(va)
            }
            Err(error) => {
                if automatic {
                    self.area.release(va);
                }
                Err(error)
            }
        }
    }

    pub fn unmap(&mut self, va: u64, install: impl FnOnce(&Ranges) -> Result<()>) -> Result<()> {
        let Some(i) = self.maps.iter().position(|m| m.va == va) else {
            return Ok(());
        };
        let map = &mut self.maps[i];
        if map.refs > 1 {
            map.refs -= 1;
            return Ok(());
        }
        let next = self.ranges.plan(
            &[BindOp::Unmap {
                addr: va,
                bytes: map.bytes,
            }],
            |_| unreachable!(),
        )?;
        install(&next)?;
        if map.automatic {
            self.area.release(va);
        }
        self.ranges = next;
        self.maps.swap_remove(i);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::{address_space::XAVIER_REGIONS, mapping};
    use super::*;
    use crate::nouveau::gem::Allocation;

    fn vm() -> Vm {
        Vm::new(AddressSpace::new(&XAVIER_REGIONS).unwrap())
    }
    fn buffer() -> Buffer {
        Buffer {
            pages: Rc::new(12),
            layout: Allocation::linear_kms(8192).unwrap(),
        }
    }
    fn request(va: Option<u64>) -> MapRequest {
        let mut bytes = [0; 40];
        bytes[..4].copy_from_slice(&(0x100u32 | u32::from(va.is_some())).to_le_bytes());
        bytes[4..6].fill(255);
        bytes[32..].copy_from_slice(&va.unwrap_or(0).to_le_bytes());
        let mapping::Operation::Map(r) = mapping::decode(mapping::MAP_BUFFER_EX, &bytes).unwrap()
        else {
            panic!()
        };
        r
    }
    #[test]
    fn automatic_va_rolls_back_and_pages_live_until_the_last_successful_unmap() {
        let mut vm = vm();
        let b = buffer();
        let r = request(None);
        assert_eq!(vm.map(r, &b, |_| Err(28)), Err(28));
        assert_eq!(Rc::strong_count(&b.pages), 1);
        assert!(vm.area.reservations().is_empty());
        let va = vm
            .map(r, &b, |p| {
                assert_eq!(p.lookup(XAVIER_REGIONS[0].start).unwrap().bytes, 8192);
                Ok(())
            })
            .unwrap();
        let mut dup = r;
        dup.fd = 7;
        assert_eq!(vm.map(dup, &b, |_| unreachable!()), Ok(va));
        vm.unmap(va, |_| unreachable!()).unwrap();
        assert_eq!(vm.unmap(va, |_| Err(5)), Err(5));
        assert_eq!(Rc::strong_count(&b.pages), 2);
        assert!(vm.ranges().lookup(va).is_some());
        vm.unmap(va, |p| {
            assert!(p.bindings().is_empty());
            Ok(())
        })
        .unwrap();
        assert!(vm.area.reservations().is_empty());
        assert_eq!(Rc::strong_count(&b.pages), 1);
    }

    fn area_args(pages: u32, flags: u32, offset: u64) -> [u8; 24] {
        let mut data = [0; 24];
        data[..4].copy_from_slice(&pages.to_le_bytes());
        data[4..8].copy_from_slice(&PAGE_4K.to_le_bytes());
        data[8..12].copy_from_slice(&flags.to_le_bytes());
        data[16..].copy_from_slice(&offset.to_le_bytes());
        data
    }

    fn userspace() -> Vm {
        Vm::new(
            AddressSpace::for_alloc(
                address_space::AllocRequest {
                    big_page_size: 0,
                    userspace_managed: true,
                },
                &XAVIER_REGIONS,
            )
            .unwrap(),
        )
    }

    #[test]
    fn atomic_mappings_need_real_coherent_pages_and_a_volatile_leaf() {
        let va = XAVIER_REGIONS[0].start;
        let mut vm = userspace();
        let mut raw = [0u8; 40];
        raw[0..4].copy_from_slice(&0x311u32.to_le_bytes());
        raw[4..6].fill(0xff);
        raw[12..16].copy_from_slice(&PAGE_4K.to_le_bytes());
        raw[24..32].copy_from_slice(&4096u64.to_le_bytes());
        raw[32..40].copy_from_slice(&va.to_le_bytes());
        let mapping::Operation::Map(r) = mapping::decode(mapping::MAP_BUFFER_EX, &raw).unwrap()
        else {
            unreachable!()
        };
        let mut b = buffer();
        b.layout.coherent = false;
        assert_eq!(vm.map(r, &b, |_| unreachable!()), Err(95));
        b.layout.coherent = true;

        assert!(vm.ranges().bindings().is_empty());
        assert_eq!(
            vm.map(r, &b, |ranges| {
                assert_eq!(ranges.lookup(va).unwrap().bytes, 4096);
                assert!(!ranges.lookup(va).unwrap().gpu_cacheable);
                assert!(ranges.lookup(va + 4096).is_none());
                Ok(())
            }),
            Ok(va)
        );
    }

    #[test]
    fn l2_policy_survives_rebuilds_and_separates_imports() {
        let mut vm = vm();
        let b = buffer();
        let plain = request(None);
        let mut cached = plain;
        cached.cacheable = true;
        let a = vm.map(plain, &b, |_| Ok(())).unwrap();
        assert_eq!(vm.map(cached, &b, |_| Err(5)), Err(5));
        assert_eq!(vm.ranges().bindings().len(), 1);
        let c = vm
            .map(cached, &b, |plan| {
                assert!(!plan.lookup(a).unwrap().gpu_cacheable);
                assert!(plan.bindings()[1].gpu_cacheable);
                Ok(())
            })
            .unwrap();
        assert_ne!(a, c);
        assert_eq!(vm.map(cached, &b, |_| unreachable!()), Ok(c));
        vm.unmap(a, |_| Ok(())).unwrap();
        vm.unmap(c, |_| unreachable!()).unwrap();
        assert!(vm.ranges().lookup(c).unwrap().gpu_cacheable);
        vm.unmap(c, |_| Ok(())).unwrap();
        assert!(vm.ranges().bindings().is_empty());
    }

    #[test]
    fn imports_keep_distinct_pitch_and_sm_message_ptes_across_rebuilds() {
        use mapping::DirectKind::*;
        let mut vm = vm();
        let b = buffer();
        let mut req = request(None);
        req.cacheable = true;
        let mut vas = [0; 3];
        for (i, kind) in [Pitch, SmSkedMessage, SmHostMessage]
            .into_iter()
            .enumerate()
        {
            req.kind = kind;
            let va = vm.map(req, &b, |_| Ok(())).unwrap();
            assert!(!vas.contains(&va));
            vas[i] = va;
            assert_eq!(vm.map(req, &b, |_| unreachable!()), Ok(va));
            vm.unmap(va, |_| unreachable!()).unwrap();
        }
        for (va, expected) in vas.into_iter().zip([0, 0xca, 0xcb]) {
            let binding = vm.ranges().lookup(va).unwrap();
            assert_eq!(binding.kind, expected);
            assert!(binding.gpu_cacheable);
            assert!(Rc::ptr_eq(binding.backing, &b.pages));
            vm.unmap(va, |_| Ok(())).unwrap();
        }
        assert!(vm.ranges().bindings().is_empty());
    }

    #[test]
    fn managed_fixed_maps_have_no_implicit_reservation_or_cache() {
        let mut vm = userspace();
        let b = buffer();
        let va = XAVIER_REGIONS[0].start + 0x4000;
        assert_eq!(vm.map(request(None), &b, |_| unreachable!()), Err(22));
        assert_eq!(vm.map(request(Some(va)), &b, |_| Ok(())), Ok(va));
        assert!(vm.area.reservations().is_empty());
        assert_eq!(vm.map(request(Some(va)), &b, |_| unreachable!()), Err(16));
        let mut allocation = area_args(1, 1, va);
        assert_eq!(
            vm.change_area(
                address_space::ALLOC_SPACE,
                &mut allocation,
                |_| unreachable!()
            ),
            Err(16)
        );
        assert!(vm.area.reservations().is_empty());
        vm.unmap(va, |_| Ok(())).unwrap();
        assert_eq!(Rc::strong_count(&b.pages), 1);
        vm.change_area(
            address_space::ALLOC_SPACE,
            &mut allocation,
            |_| unreachable!(),
        )
        .unwrap();
        assert_eq!(vm.map(request(Some(va)), &b, |_| unreachable!()), Err(22));
        assert_eq!(
            vm.map(request(Some(va - 4096)), &b, |_| unreachable!()),
            Err(22)
        );
        assert_eq!(
            vm.map(request(Some(va + 4096)), &b, |_| Ok(())),
            Ok(va + 4096)
        );
        assert_eq!(
            vm.map(
                request(Some(address_space::XAVIER_SYNC_RO.base)),
                &b,
                |_| unreachable!()
            ),
            Err(22)
        );
    }

    #[test]
    fn sparse_holes_survive_unmap_and_live_backing_is_freed_atomically() {
        for (mut vm, flags, hint) in [
            (vm(), 2, 0),
            (userspace(), 3, XAVIER_REGIONS[0].start + 0x4000),
        ] {
            let mut allocation = area_args(8, flags, hint);
            let initial = allocation;
            let b = buffer();
            assert_eq!(
                vm.change_area(address_space::ALLOC_SPACE, &mut allocation, |p| {
                    assert_eq!(p.sparse_ranges().len(), 1);
                    Err(28)
                }),
                Err(28)
            );
            assert_eq!(allocation, initial);
            assert!(vm.area.reservations().is_empty());
            assert!(vm.ranges.sparse_ranges().is_empty());
            vm.change_area(address_space::ALLOC_SPACE, &mut allocation, |_| Ok(()))
                .unwrap();
            let base = u64::from_le_bytes(allocation[16..].try_into().unwrap());
            let left = base + 4096;
            let right = base + 4 * 4096;
            assert_eq!(vm.map(request(Some(left)), &b, |_| Ok(())), Ok(left));
            vm.unmap(left, |p| {
                assert!(p.bindings().is_empty());
                assert_eq!(p.sparse_ranges().len(), 1);
                Ok(())
            })
            .unwrap();
            for va in [left, right] {
                vm.map(request(Some(va)), &b, |_| Ok(())).unwrap();
            }
            let mut free = [0; 16];
            free[..8].copy_from_slice(&(base + 123).to_le_bytes());
            assert_eq!(
                vm.change_area(address_space::FREE_SPACE, &mut free, |p| {
                    assert!(p.bindings().is_empty() && p.sparse_ranges().is_empty());
                    assert_eq!(Rc::strong_count(&b.pages), 3);
                    Err(5)
                }),
                Err(5)
            );
            assert_eq!(vm.ranges.sparse_ranges().len(), 1);
            assert_eq!(vm.maps.len(), 2);
            assert_eq!(Rc::strong_count(&b.pages), 3);
            vm.change_area(address_space::FREE_SPACE, &mut free, |_| Ok(()))
                .unwrap();
            assert_eq!(Rc::strong_count(&b.pages), 1);
            assert!(vm.maps.is_empty() && vm.ranges.sparse_ranges().is_empty());
            let mut normal = area_args(8, 1, base);
            vm.change_area(address_space::ALLOC_SPACE, &mut normal, |_| unreachable!())
                .unwrap();
            assert_eq!(vm.map(request(Some(left)), &b, |_| Ok(())), Ok(left));
        }
    }

    #[test]
    fn fixed_bindings_need_a_reservation_and_never_replace_other_pages() {
        let mut vm = vm();
        let b = buffer();
        let va = XAVIER_REGIONS[0].start;
        let r = request(Some(va));
        assert_eq!(vm.map(r, &b, |_| unreachable!()), Err(22));
        vm.area.reserve(4, PAGE_4K, Placement::Fixed(va)).unwrap();
        assert_eq!(vm.map(r, &b, |_| Ok(())), Ok(va));
        assert_eq!(vm.map(r, &buffer(), |_| unreachable!()), Err(16));
        assert_eq!(
            vm.map(request(Some(va + 4096)), &b, |_| unreachable!()),
            Err(16)
        );
        let mut free = [0; 16];
        free[..8].copy_from_slice(&(va + 1).to_le_bytes());
        assert_eq!(
            vm.change_area(address_space::FREE_SPACE, &mut free, |_| Err(5)),
            Err(5)
        );
        assert_eq!(vm.area.reservations().len(), 1);
        assert!(vm.ranges().lookup(va).is_some());
        vm.change_area(address_space::FREE_SPACE, &mut free, |next| {
            assert!(next.bindings().is_empty());
            Ok(())
        })
        .unwrap();
        assert_eq!(Rc::strong_count(&b.pages), 1);
        assert!(vm.maps.is_empty());
        assert!(vm.area.reservations().is_empty());
    }
}
