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
    ranges: Ranges,
}

impl Vm {
    pub fn new(area: AddressSpace) -> Self {
        Self {
            area,
            maps: Vec::new(),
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

    pub fn control(
        &mut self,
        request: u32,
        data: &mut [u8],
        user: &mut impl UserMemory,
    ) -> Result<()> {
        if request == address_space::FREE_SPACE {
            let start = u64::from_le_bytes(data.get(..8).ok_or(14)?.try_into().unwrap());
            if let Some(region) = self.area.reservation(start, 1)
                && self.overlaps(region.start, region.end)
            {
                return Err(16);
            }
        }
        self.area.ioctl(request, data, user)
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
        // The current GV11B PTE is volatile, pitch-linear, system coherent.
        // Coherence is maintained even if not required by the caller.
        if req.cacheable || !buffer.linear() || !buffer.layout.coherent {
            return Err(95);
        }
        let span = req.span(buffer.layout.size)?;
        let automatic = req.va.is_none();
        if automatic && self.area.userspace_managed() {
            return Err(22);
        }
        // Re-import of the same pages (including via a duplicated fd)
        // retains the GPU mapping independently of the CPU description.
        for m in &mut self.maps {
            if m.automatic != automatic
                || req.va.is_some_and(|a| a != m.va)
                || m.bytes != span.bytes
            {
                continue;
            }
            let binding = self.ranges.lookup(m.va).ok_or(5)?;
            if binding.offset == span.offset && Rc::ptr_eq(binding.backing, &buffer.pages) {
                m.refs = m.refs.checked_add(1).ok_or(75)?;
                return Ok(m.va);
            }
        }
        self.maps.try_reserve(1).map_err(|_| 12)?;
        let va = match req.va {
            Some(va) => {
                self.area.region_for(va, span.bytes, PAGE_4K).ok_or(22)?;
                self.area.reservation(va, span.bytes).ok_or(22)?;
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
            kind: 0,
        };
        let next = self
            .ranges
            .plan(&[op], |_| Ok((buffer.pages.clone(), buffer.layout.size)))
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
        struct NoMemory;
        impl UserMemory for NoMemory {
            fn read(&mut self, _: u64, _: &mut [u8]) -> Result<()> {
                unreachable!()
            }
            fn write(&mut self, _: u64, _: &[u8]) -> Result<()> {
                unreachable!()
            }
        }
        let mut free = [0; 16];
        free[..8].copy_from_slice(&va.to_le_bytes());
        assert_eq!(
            vm.control(address_space::FREE_SPACE, &mut free, &mut NoMemory),
            Err(16)
        );
        vm.unmap(va, |_| Ok(())).unwrap();
        assert_eq!(vm.area.reservations().len(), 1);
        vm.control(address_space::FREE_SPACE, &mut free, &mut NoMemory)
            .unwrap();
        assert!(vm.area.reservations().is_empty());
    }
}
