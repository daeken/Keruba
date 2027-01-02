//! Jetson Linux R32.6.1 address-space ioctl codec for GPU system RAM.
//!
//! The caller owns dma-buf references, GPU VA reservations and PTE updates.
//! Resolve each span against the real allocated backing and honor its access
//! mode. Use the requested GPU cacheability and I/O coherence, or return an
//! error if the backend cannot provide them.
//!
//! NVIDIA's public UAPI and Linux entry points
//! https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/include/uapi/linux/nvgpu.h
//! https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/os/linux/ioctl_as.c
//! https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/os/linux/vm.c
//! https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/common/mm/vm.c

use super::address_space::{PAGE_4K, VA_END};
use crate::nouveau::syncobj::UserMemory;

const EBADF: i32 = 9;
const EFAULT: i32 = 14;
const EINVAL: i32 = 22;
const ENOTTY: i32 = 25;
const EOPNOTSUPP: i32 = 95;
const PAGE: u64 = PAGE_4K as u64;

const FIXED_OFFSET: u32 = 1 << 0;
const CACHEABLE: u32 = 1 << 2;
const IO_COHERENT: u32 = 1 << 4;
const DIRECT_KIND_CTRL: u32 = 1 << 8;
const PLATFORM_ATOMIC: u32 = 1 << 9;
const SUPPORTED_FLAGS: u32 =
    FIXED_OFFSET | CACHEABLE | IO_COHERENT | DIRECT_KIND_CTRL | PLATFORM_ATOMIC;
const INVALID_KIND: i16 = -1;
// Volta's SM message mappings select a hardware destination. Never
// substitute an ordinary pitch page, or a compressible kind.
// https://github.com/NVIDIA/open-gpu-doc/blob/9fdf5c4062007929d9f4e6cbad9c9771fe61b880/manuals/volta/gv100/dev_mmu.ref.txt#L266-L267
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum DirectKind {
    Pitch = 0,
    SmSkedMessage = 0xca,
    SmHostMessage = 0xcb,
}

const MAP_BYTES: usize = 40;
const UNMAP_BYTES: usize = 8;
pub const BATCH_LIMIT: u32 = 256;

pub const MAX: usize = MAP_BYTES;

const fn code(number: u32, bytes: usize) -> u32 {
    (3 << 30) | ((bytes as u32) << 16) | ((b'A' as u32) << 8) | number
}

pub const BIND_CHANNEL: u32 = code(1, 4);
pub const UNMAP_BUFFER: u32 = code(5, UNMAP_BYTES);
pub const MAP_BUFFER_EX: u32 = code(7, MAP_BYTES);
pub const MAP_BUFFER_BATCH: u32 = code(11, 32);

/// Linux reads the inline envelope and copies it back on success.
pub fn sizes(request: u32) -> Result<(usize, usize), i32> {
    let bytes = match request {
        BIND_CHANNEL => 4,
        UNMAP_BUFFER => UNMAP_BYTES,
        MAP_BUFFER_EX => MAP_BYTES,
        MAP_BUFFER_BATCH => 32,
        _ => return Err(ENOTTY),
    };
    Ok((bytes, bytes))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Operation {
    /// Bind a live channel from this GPU before allocating its GPFIFO.
    BindChannel {
        fd: u32,
    },
    /// Exact mapping base. A key absent from the AS is a native no-op.
    Unmap {
        va: u64,
    },
    Map(MapRequest),
    Batch(Batch),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MapRequest {
    pub fd: u32,
    /// None asks the kernel to choose the VA and requires a kernel-managed AS.
    /// A fixed VA must cover real reserved space in the current AS.
    pub va: Option<u64>,
    pub kind: DirectKind,
    pub cacheable: bool,
    /// Effective aperture requirement, including platform atomics on GV11B.
    pub io_coherent: bool,
    buffer_offset: u64,
    /// None maps the whole backing. Explicit lengths are rounded to 4 KiB.
    bytes: Option<u64>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MapSpan {
    pub offset: u64,
    pub bytes: u64,
}

impl MapRequest {
    /// Resolve a request against the allocated dma-buf's page-rounded size.
    /// The caller checks the AS region, reservation and mapping conflicts.
    pub fn span(self, backing_bytes: u64) -> Result<MapSpan, i32> {
        if backing_bytes == 0 || !backing_bytes.is_multiple_of(PAGE) {
            return Err(EINVAL);
        }
        let bytes = self.bytes.unwrap_or(backing_bytes);
        let end = self.buffer_offset.checked_add(bytes).ok_or(EINVAL)?;
        if end > backing_bytes || bytes > VA_END - PAGE {
            return Err(EINVAL);
        }
        if let Some(va) = self.va {
            check_va(va, bytes)?;
        }
        Ok(MapSpan {
            offset: self.buffer_offset,
            bytes,
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Batch {
    unmaps: u64,
    maps: u64,
    num_unmaps: u32,
    num_maps: u32,
}

impl Batch {
    pub fn num_unmaps(self) -> u32 {
        self.num_unmaps
    }

    pub fn num_maps(self) -> u32 {
        self.num_maps
    }

    /// Process unmaps before maps. The native ioctl retains the successful
    /// prefix on an error and copies the outer envelope only on success.
    pub fn unmap(self, index: u32, user: &mut impl UserMemory) -> Result<u64, i32> {
        let ptr = entry_ptr(self.unmaps, self.num_unmaps, index, UNMAP_BYTES)?;
        let mut bytes = [0; UNMAP_BYTES];
        user.read(ptr, &mut bytes)?;
        Ok(wide(&bytes, 0))
    }

    /// Native batch operations do not copy output VAs into nested map entries.
    pub fn map(self, index: u32, user: &mut impl UserMemory) -> Result<MapRequest, i32> {
        let ptr = entry_ptr(self.maps, self.num_maps, index, MAP_BYTES)?;
        let mut bytes = [0; MAP_BYTES];
        user.read(ptr, &mut bytes)?;
        decode_map(&bytes)
    }
}

pub fn decode(request: u32, data: &[u8]) -> Result<Operation, i32> {
    let (input, _) = sizes(request)?;
    let data = data.get(..input).ok_or(EFAULT)?;
    match request {
        BIND_CHANNEL => {
            let fd = word(data, 0);
            if fd > i32::MAX as u32 {
                return Err(EINVAL);
            }
            Ok(Operation::BindChannel { fd })
        }
        UNMAP_BUFFER => Ok(Operation::Unmap { va: wide(data, 0) }),
        MAP_BUFFER_EX => decode_map(data).map(Operation::Map),
        MAP_BUFFER_BATCH => decode_batch(data).map(Operation::Batch),
        _ => Err(ENOTTY),
    }
}

/// Encode the actual VA after the caller successfully installs the mapping.
/// Stock R32 leaves the input page-size field untouched, including zero.
pub fn encode_map_va(data: &mut [u8], va: u64) -> Result<(), i32> {
    let data = data.get_mut(..MAP_BYTES).ok_or(EFAULT)?;
    check_va(va, PAGE)?;
    data[32..40].copy_from_slice(&va.to_le_bytes());
    Ok(())
}

fn decode_map(data: &[u8]) -> Result<MapRequest, i32> {
    let flags = word(data, 0);
    if flags & DIRECT_KIND_CTRL == 0 {
        return Err(EINVAL);
    }
    if flags & !SUPPORTED_FLAGS != 0
        || !matches!(word(data, 12), 0 | PAGE_4K)
        || half(data, 4) != INVALID_KIND
    {
        return Err(EOPNOTSUPP);
    }
    // Compare the signed 16-bit UAPI field before narrowing it to a PTE.
    let kind = match half(data, 6) {
        0 => DirectKind::Pitch,
        0xca => DirectKind::SmSkedMessage,
        0xcb => DirectKind::SmHostMessage,
        _ => return Err(EOPNOTSUPP),
    };
    let fd = word(data, 8);
    if fd > i32::MAX as u32 {
        return Err(EBADF);
    }

    let buffer_offset = wide(data, 16);
    let size = wide(data, 24);
    let address = wide(data, 32);
    let fixed = flags & FIXED_OFFSET != 0;
    if !buffer_offset.is_multiple_of(PAGE) || (!fixed && (buffer_offset | size | address) != 0) {
        return Err(EINVAL);
    }
    // In the native ABI size zero means the full buffer, so a nonzero offset
    // cannot possibly fit for this form.
    if buffer_offset != 0 && size == 0 {
        return Err(EINVAL);
    }
    let rounded = size.checked_next_multiple_of(PAGE).ok_or(EINVAL)?;
    buffer_offset.checked_add(rounded).ok_or(EINVAL)?;
    if fixed {
        check_va(address, rounded.max(PAGE))?;
    }

    Ok(MapRequest {
        fd,
        kind,
        va: fixed.then_some(address),
        cacheable: flags & CACHEABLE != 0,
        // R32 encodes platform read-modify-write support by selecting
        // SYSMEM_COH. There is no additional atomic bit in the GV11B PTE.
        // https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/gp10b/mm_gp10b.c#L81-L105
        io_coherent: flags & (IO_COHERENT | PLATFORM_ATOMIC) != 0,
        buffer_offset,
        bytes: (size != 0).then_some(rounded),
    })
}

fn decode_batch(data: &[u8]) -> Result<Batch, i32> {
    let batch = Batch {
        unmaps: wide(data, 0),
        maps: wide(data, 8),
        num_unmaps: word(data, 16),
        num_maps: word(data, 20),
    };
    if wide(data, 24) != 0 || batch.num_unmaps > BATCH_LIMIT || batch.num_maps > BATCH_LIMIT {
        return Err(EINVAL);
    }
    Ok(batch)
}

fn entry_ptr(base: u64, count: u32, index: u32, bytes: usize) -> Result<u64, i32> {
    if index >= count {
        return Err(EINVAL);
    }
    let bytes = bytes as u64;
    if base == 0 {
        return Err(EFAULT);
    }
    let end = base
        .checked_add((u64::from(index) + 1) * bytes)
        .ok_or(EFAULT)?;
    Ok(end - bytes)
}

fn check_va(va: u64, bytes: u64) -> Result<(), i32> {
    if va == 0 || !va.is_multiple_of(PAGE) || va.checked_add(bytes).is_none_or(|end| end > VA_END) {
        return Err(EINVAL);
    }
    Ok(())
}

fn half(data: &[u8], offset: usize) -> i16 {
    i16::from_le_bytes(data[offset..offset + 2].try_into().unwrap())
}

fn word(data: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(data[offset..offset + 4].try_into().unwrap())
}

fn wide(data: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes(data[offset..offset + 8].try_into().unwrap())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map_payload(flags: u32, va: u64, offset: u64, size: u64) -> [u8; MAP_BYTES] {
        let mut data = [0; MAP_BYTES];
        data[..4].copy_from_slice(&(DIRECT_KIND_CTRL | flags).to_le_bytes());
        data[4..6].copy_from_slice(&INVALID_KIND.to_le_bytes());
        data[8..12].copy_from_slice(&17u32.to_le_bytes());
        data[16..24].copy_from_slice(&offset.to_le_bytes());
        data[24..32].copy_from_slice(&size.to_le_bytes());
        data[32..40].copy_from_slice(&va.to_le_bytes());
        data
    }

    fn batch_payload(unmaps: u64, maps: u64, num_unmaps: u32, num_maps: u32) -> [u8; 32] {
        let mut data = [0; 32];
        data[..8].copy_from_slice(&unmaps.to_le_bytes());
        data[8..16].copy_from_slice(&maps.to_le_bytes());
        data[16..20].copy_from_slice(&num_unmaps.to_le_bytes());
        data[20..24].copy_from_slice(&num_maps.to_le_bytes());
        data
    }

    #[test]
    fn lp64_requests_and_scalar_arguments() {
        for (request, header, size) in [
            (BIND_CHANNEL, 0xc004_4101, 4),
            (UNMAP_BUFFER, 0xc008_4105, 8),
            (MAP_BUFFER_EX, 0xc028_4107, 40),
            (MAP_BUFFER_BATCH, 0xc020_410b, 32),
        ] {
            assert_eq!(request, header);
            assert_eq!(sizes(request), Ok((size, size)));
            assert_eq!(decode(request, &[0; 40][..size - 1]), Err(EFAULT));
        }
        assert_eq!(sizes(0xc018_4107), Err(ENOTTY));
        assert_eq!(
            decode(BIND_CHANNEL, &6u32.to_le_bytes()),
            Ok(Operation::BindChannel { fd: 6 })
        );
        assert_eq!(decode(BIND_CHANNEL, &[0xff; 4]), Err(EINVAL));
        let va = 0x12_a000_1000u64;
        assert_eq!(
            decode(UNMAP_BUFFER, &va.to_le_bytes()),
            Ok(Operation::Unmap { va })
        );
    }

    #[test]
    fn fixed_partial_mapping_rounds_and_checks_actual_buffer() {
        let va = 0x10_0000_1000;
        let mut data = map_payload(FIXED_OFFSET | CACHEABLE | IO_COHERENT, va, PAGE, PAGE + 1);
        data[12..16].copy_from_slice(&PAGE_4K.to_le_bytes());
        let Operation::Map(request) = decode(MAP_BUFFER_EX, &data).unwrap() else {
            panic!("expected map");
        };
        assert_eq!(request.fd, 17);
        assert_eq!(request.va, Some(va));
        assert!(request.cacheable && request.io_coherent);
        assert_eq!(request.span(0), Err(EINVAL));
        assert_eq!(request.span(2 * PAGE), Err(EINVAL));
        assert_eq!(request.span(3 * PAGE - 1), Err(EINVAL));
        assert_eq!(
            request.span(3 * PAGE),
            Ok(MapSpan {
                offset: PAGE,
                bytes: 2 * PAGE
            })
        );
    }

    #[test]
    fn automatic_map_whole_backing_and_preserve_inline_fields() {
        let mut data = map_payload(0, 0, 0, 0);
        let original = data;
        let request = decode_map(&data).unwrap();
        assert_eq!(request.va, None);
        assert!(!request.cacheable && !request.io_coherent);
        assert_eq!(
            request.span(4 * PAGE),
            Ok(MapSpan {
                offset: 0,
                bytes: 4 * PAGE
            })
        );
        let va = 0x12_3456_7000;
        encode_map_va(&mut data, va).unwrap();
        assert_eq!(wide(&data, 32), va);
        assert_eq!(&data[..32], &original[..32]);
        assert_eq!(encode_map_va(&mut data, va + 1), Err(EINVAL));
        for (addr, off, size) in [(va, 0, 0), (0, PAGE, 0), (0, 0, PAGE)] {
            assert_eq!(decode_map(&map_payload(0, addr, off, size)), Err(EINVAL));
        }
    }

    #[test]
    fn fixed_map_rejects_out_of_aperture_or_unaligned_addresses() {
        let last = VA_END - PAGE;
        let request = decode_map(&map_payload(FIXED_OFFSET, last, 0, 0)).unwrap();
        assert_eq!(
            request.span(PAGE),
            Ok(MapSpan {
                offset: 0,
                bytes: PAGE
            })
        );
        assert_eq!(request.span(2 * PAGE), Err(EINVAL));
        for (va, offset, bytes) in [
            (0, 0, 1),
            (last, 0, PAGE + 1),
            (last + 1, 0, 1),
            (VA_END, 0, 0),
            (PAGE, 1, 1),
            (PAGE, PAGE, 0),
            (PAGE, u64::MAX - PAGE + 1, PAGE),
            (PAGE, 0, u64::MAX),
        ] {
            assert_eq!(
                decode_map(&map_payload(FIXED_OFFSET, va, offset, bytes)),
                Err(EINVAL)
            );
        }
    }

    #[test]
    fn platform_atomics_request_the_coherent_aperture_even_without_io_flag() {
        for extra in [0, IO_COHERENT] {
            let va = 0x2_0000_0000;
            let mut data = map_payload(FIXED_OFFSET | extra | PLATFORM_ATOMIC, va, 0, PAGE);
            data[12..16].copy_from_slice(&PAGE_4K.to_le_bytes());
            assert_eq!(word(&data, 0), 0x301 | extra);
            let request = decode_map(&data).unwrap();
            assert!(request.io_coherent && !request.cacheable);
            assert_eq!(request.va, Some(va));
            assert_eq!(request.span(PAGE).unwrap().bytes, PAGE);
        }
    }

    #[test]
    fn direct_sm_messages_keep_both_kind_fields_distinct() {
        let mut data = map_payload(
            FIXED_OFFSET | IO_COHERENT | CACHEABLE,
            0x2_0000_0000,
            0,
            PAGE,
        );
        data[12..16].copy_from_slice(&PAGE_4K.to_le_bytes());
        assert_eq!(word(&data, 0), 0x115);
        for (raw, kind) in [
            (0i16, DirectKind::Pitch),
            (0xca, DirectKind::SmSkedMessage),
            (0xcb, DirectKind::SmHostMessage),
        ] {
            data[6..8].copy_from_slice(&raw.to_le_bytes());
            let req = decode_map(&data).unwrap();
            assert!(req.cacheable && req.io_coherent);
            assert_eq!(req.kind, kind);
            assert_eq!(req.kind as i16, raw);
            let mut compressed = data;
            compressed[4..6].copy_from_slice(&raw.to_le_bytes());
            assert_eq!(decode_map(&compressed), Err(EOPNOTSUPP));
        }
        for raw in [-1i16, -54, -53, 0xc9, 0xcc, 0x100, 0x1ca, 0x1cb] {
            data[6..8].copy_from_slice(&raw.to_le_bytes());
            assert_eq!(decode_map(&data), Err(EOPNOTSUPP));
        }
    }

    #[test]
    fn reject_special_pte_attributes_and_negative_fds() {
        let input = map_payload(0, 0, 0, 0);
        for bit in [1 << 5, 1 << 6, 1 << 7, 1 << 10, 1 << 31] {
            let bits = DIRECT_KIND_CTRL | bit;
            let mut data = input;
            data[..4].copy_from_slice(&bits.to_le_bytes());
            assert_eq!(decode_map(&data), Err(EOPNOTSUPP));
        }
        let mut data = input;
        data[..4].fill(0);
        assert_eq!(decode_map(&data), Err(EINVAL));
        data = input;
        data[4..6].fill(0);
        assert_eq!(decode_map(&data), Err(EOPNOTSUPP));
        data = input;
        data[6..8].copy_from_slice(&5i16.to_le_bytes());
        assert_eq!(decode_map(&data), Err(EOPNOTSUPP));
        data = input;
        data[12..16].copy_from_slice(&65536u32.to_le_bytes());
        assert_eq!(decode_map(&data), Err(EOPNOTSUPP));
        data = input;
        data[8..12].fill(0xff);
        assert_eq!(decode_map(&data), Err(EBADF));
    }

    struct Memory([u8; 200]);

    impl UserMemory for Memory {
        fn read(&mut self, address: u64, dst: &mut [u8]) -> Result<(), i32> {
            let start = usize::try_from(address).map_err(|_| EFAULT)?;
            let end = start.checked_add(dst.len()).ok_or(EFAULT)?;
            dst.copy_from_slice(self.0.get(start..end).ok_or(EFAULT)?);
            Ok(())
        }

        fn write(&mut self, _: u64, _: &[u8]) -> Result<(), i32> {
            panic!("batch arrays are input only");
        }
    }

    #[test]
    fn batch_uses_independent_counts_and_checked_nested_records() {
        let mut input = batch_payload(8, 40, 1, 2);
        let Operation::Batch(batch) = decode(MAP_BUFFER_BATCH, &input).unwrap() else {
            panic!("expected batch");
        };
        assert_eq!((batch.num_unmaps(), batch.num_maps()), (1, 2));
        let va = 0x40_0000u64;
        let mut memory = Memory([0; 200]);
        memory.0[8..16].copy_from_slice(&va.to_le_bytes());
        let mapping = map_payload(FIXED_OFFSET, va, 0, PAGE);
        memory.0[40..80].copy_from_slice(&mapping);
        assert_eq!(batch.unmap(0, &mut memory), Ok(va));
        assert_eq!(batch.unmap(1, &mut memory), Err(EINVAL));
        assert_eq!(batch.map(0, &mut memory), decode_map(&mapping));
        assert_eq!(batch.map(1, &mut memory), Err(EINVAL));
        assert_eq!(batch.map(2, &mut memory), Err(EINVAL));
        input[24] = 1;
        assert_eq!(decode_batch(&input), Err(EINVAL));

        assert_eq!(decode_batch(&batch_payload(0, 0, 257, 0)), Err(EINVAL));
        assert_eq!(decode_batch(&batch_payload(0, 0, 0, 257)), Err(EINVAL));
        assert!(decode_batch(&batch_payload(0, 0, 0, 0)).is_ok());
        assert!(decode_batch(&batch_payload(8, 40, 256, 256)).is_ok());
        let bad = decode_batch(&batch_payload(0, u64::MAX - 1, 1, 1)).unwrap();
        assert_eq!(bad.unmap(0, &mut memory), Err(EFAULT));
        assert_eq!(bad.map(0, &mut memory), Err(EFAULT));
        let unreadable = decode_batch(&batch_payload(0, 184, 0, 1)).unwrap();
        assert_eq!(unreadable.map(0, &mut memory), Err(EFAULT));
    }
}
