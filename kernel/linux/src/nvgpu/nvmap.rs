//! Jetson Linux R32.6.1 NvMap ioctl envelopes for ordinary system RAM.
//!
//! Handles are dma-buf descriptors, including the result of CREATE before
//! ALLOC backs it with pages. The dispatcher owns all file references,
//! allocations, VMA checks and synchronization. Available heap discovery
//! is in the sibling discovery module.
//!
//! NVIDIA's public header and driver implementation
//! https://github.com/OE4T/linux-tegra-4.9/blob/24bb9fd5cc76d7358a2082cf8b8ad9753c5bd98f/nvidia/include/uapi/linux/nvmap.h
//! https://github.com/OE4T/linux-tegra-4.9/blob/24bb9fd5cc76d7358a2082cf8b8ad9753c5bd98f/nvidia/drivers/video/tegra/nvmap/nvmap_dev.c

use crate::nouveau::syncobj::UserMemory;

mod registration;

const EBADF: i32 = 9;
const EFAULT: i32 = 14;
const ENODEV: i32 = 19;
const EINVAL: i32 = 22;
const ENOTTY: i32 = 25;
const EOVERFLOW: i32 = 75;
const EOPNOTSUPP: i32 = 95;
const EADDRNOTAVAIL: i32 = 99;
const PAGE: u64 = 4096;

pub const MAX: usize = 56;
pub const HEAP_GENERIC: u32 = 1;
pub const HEAP_IOVMM: u32 = 1 << 30;
pub const SYSTEM_HEAPS: u32 = HEAP_GENERIC | HEAP_IOVMM;

const CACHE_MASK: u32 = 3;
const KIND_SPECIFIED: u32 = 1 << 3;
pub const ZEROED_PAGES: u32 = 1 << 5;
pub const PHYS_CONTIG: u32 = 1 << 6;
pub const CACHE_SYNC: u32 = 1 << 7;
pub const READ_ONLY: u32 = 1 << 9;
const TAG_MASK: u32 = 0xffff << 16;
const ORDINARY_FLAGS: u32 =
    CACHE_MASK | KIND_SPECIFIED | ZEROED_PAGES | PHYS_CONTIG | CACHE_SYNC | READ_ONLY | TAG_MASK;

const CACHE_LIST_U64: u32 = 1 << 31;

const fn code(direction: u32, number: u32, bytes: usize) -> u32 {
    direction << 30 | (bytes as u32) << 16 | (b'N' as u32) << 8 | number
}

pub const CREATE: u32 = code(3, 0, 8);
pub const CREATE_64: u32 = code(3, 1, 8);
pub const ALLOC: u32 = code(1, 3, 16);
pub const FREE: u32 = code(0, 4, 0);
pub const CACHE: u32 = code(1, 12, 24);
pub const CACHE_64: u32 = code(1, 12, 32);
pub const GET_FD: u32 = code(3, 15, 8);
pub const FROM_FD: u32 = code(3, 16, 8);
pub const CACHE_LIST: u32 = code(1, 17, 32);
pub const FROM_VA: u32 = code(3, 22, 24);
pub const PARAMETERS: u32 = code(2, 27, 56);

/// Exact inline input and output lengths. PARAMETERS is encoded _IOR but
/// reads its input handle. FREE takes a scalar descriptor in the ioctl arg.
pub fn sizes(request: u32) -> Result<(usize, usize), i32> {
    match request {
        CREATE | CREATE_64 | GET_FD | FROM_FD => Ok((8, 8)),
        ALLOC => Ok((16, 0)),
        FREE => Ok((0, 0)),
        FROM_VA => Ok((24, 24)),
        CACHE => Ok((24, 0)),
        CACHE_64 | CACHE_LIST => Ok((32, 0)),
        PARAMETERS => Ok((56, 56)),
        _ => Err(ENOTTY),
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum CacheMode {
    Uncached = 0,
    WriteCombine = 1,
    InnerCacheable = 2,
    Cacheable = 3,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CacheOp {
    Writeback,
    Invalidate,
    WritebackInvalidate,
}

impl CacheOp {
    fn decode(value: u32) -> Result<Self, i32> {
        match value {
            0 => Ok(Self::Writeback),
            1 => Ok(Self::Invalidate),
            2 => Ok(Self::WritebackInvalidate),
            _ => Err(EINVAL),
        }
    }
}

/// A request for real backing, already limited to ordinary system heaps.
/// Preserve the cache/access modifiers or reject them in the backend if
/// the runtime cannot honor the requested semantics.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Allocation {
    pub handle: u32,
    pub heap_mask: u32,
    pub flags: u32,
    pub align: u32,
}

impl Allocation {
    pub fn cache_mode(self) -> CacheMode {
        match self.flags & CACHE_MASK {
            0 => CacheMode::Uncached,
            1 => CacheMode::WriteCombine,
            2 => CacheMode::InnerCacheable,
            _ => CacheMode::Cacheable,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Cache {
    pub handle: u32,
    /// CPU address inside a live userspace mapping of the same dma-buf.
    pub address: u64,
    pub bytes: u64,
    pub op: CacheOp,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CacheSpan {
    pub handle: u32,
    /// Byte offset into the handle. Zero length denotes the whole handle.
    pub offset: u64,
    pub bytes: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CacheList {
    count: u32,
    pub op: CacheOp,
    handles: u64,
    offsets: u64,
    sizes: u64,
    wide: bool,
}

impl CacheList {
    pub fn count(&self) -> u32 {
        self.count
    }

    /// Read one list entry without allocating. The backend checks the handle
    /// and bounds and can collect all spans before issuing cache operations.
    pub fn entry(&self, index: u32, user: &mut impl UserMemory) -> Result<CacheSpan, i32> {
        if index >= self.count {
            return Err(EINVAL);
        }
        let index = u64::from(index);
        let mut handle_bytes = [0; 4];
        user.read(self.handles + index * 4, &mut handle_bytes)?;
        let handle = fd(u32::from_le_bytes(handle_bytes)).map_err(|_| EINVAL)?;
        let width = if self.wide { 8 } else { 4 };
        let mut value = [0; 8];
        user.read(self.offsets + index * width as u64, &mut value[..width])?;
        let mut offset = u64::from_le_bytes(value);
        user.read(self.sizes + index * width as u64, &mut value[..width])?;
        let bytes = u64::from_le_bytes(value);
        if bytes == 0 {
            offset = 0;
        } else {
            offset.checked_add(bytes).ok_or(EINVAL)?;
        }
        Ok(CacheSpan {
            handle,
            offset,
            bytes,
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Operation {
    /// CREATE installs the descriptor and remembers both lengths. A separate
    /// ALLOC typically supplies the backing using the rounded length.
    Create {
        size: u64,
        rounded: u64,
    },
    /// Pin an existing mapping. R32 uses the 64-bit input union member
    /// only when the separate 32-bit length is zero.
    FromVa {
        address: u64,
        rounded: u64,
        flags: u32,
    },
    Allocate(Allocation),
    GetFd {
        handle: u32,
    },
    FromFd {
        fd: u32,
    },
    /// R32 treats a zero scalar argument as a no-op.
    Free {
        handle: Option<u32>,
    },
    Parameters {
        handle: u32,
    },
    Cache(Cache),
    CacheList(CacheList),
}

/// Value snapshot for the actual backing, supplied by the runtime.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Parameters {
    /// Zero until allocated. An allocated backing has one ordinary heap bit.
    pub heap: u32,
    pub align: u64,
    pub coherency: CacheMode,
    pub size: u64,
    pub contiguous: bool,
}

pub fn decode(request: u32, data: &[u8], argument: u64) -> Result<Operation, i32> {
    let (input, _) = sizes(request)?;
    if data.len() != input {
        return Err(EINVAL);
    }
    match request {
        CREATE | CREATE_64 => {
            let size = if request == CREATE {
                u64::from(word(data, 0))
            } else {
                wide(data, 0)
            };
            if size == 0 {
                return Err(EINVAL);
            }
            let rounded = size.checked_next_multiple_of(PAGE).ok_or(EOVERFLOW)?;
            Ok(Operation::Create { size, rounded })
        }
        FROM_VA => {
            let address = wide(data, 0);
            let flags = word(data, 12);
            let supported = flags & !(TAG_MASK | CACHE_MASK | CACHE_SYNC) == 0;
            let rounded = registration::rounded(address, word(data, 8), wide(data, 16), supported)?;
            Ok(Operation::FromVa {
                address,
                rounded,
                flags,
            })
        }
        ALLOC => allocation(data).map(Operation::Allocate),
        GET_FD => Ok(Operation::GetFd {
            handle: fd(word(data, 4))?,
        }),
        FROM_FD => Ok(Operation::FromFd {
            fd: fd(word(data, 0))?,
        }),
        FREE if argument == 0 => Ok(Operation::Free { handle: None }),
        FREE => {
            let handle = u32::try_from(argument).map_err(|_| EBADF)?;
            Ok(Operation::Free {
                handle: Some(fd(handle)?),
            })
        }
        PARAMETERS => Ok(Operation::Parameters {
            handle: fd(word(data, 8)).map_err(|_| ENODEV)?,
        }),
        CACHE | CACHE_64 => cache(data, request == CACHE_64).map(Operation::Cache),
        CACHE_LIST => cache_list(data).map(Operation::CacheList),
        _ => Err(ENOTTY),
    }
}

fn allocation(data: &[u8]) -> Result<Allocation, i32> {
    let handle = fd(word(data, 0)).map_err(|_| EINVAL)?;
    let heap_mask = word(data, 4) & SYSTEM_HEAPS;
    let flags = word(data, 8);
    let align = word(data, 12);
    if align != 0 && !align.is_power_of_two() {
        return Err(EINVAL);
    }
    if heap_mask == 0 || flags & !ORDINARY_FLAGS != 0 {
        return Err(EOPNOTSUPP);
    }
    // The ALLOC wire format has no kind. Native R32 ignores this legacy bit.
    Ok(Allocation {
        handle,
        heap_mask,
        flags: flags & !KIND_SPECIFIED,
        align: align.max(PAGE as u32),
    })
}

fn cache(data: &[u8], wide_length: bool) -> Result<Cache, i32> {
    let address = wide(data, 0);
    let (bytes, op) = if wide_length {
        (wide(data, 16), word(data, 24))
    } else {
        (u64::from(word(data, 12)), word(data, 16))
    };
    if address == 0 {
        return Err(EINVAL);
    }
    address.checked_add(bytes).ok_or(EADDRNOTAVAIL)?;
    Ok(Cache {
        handle: fd(word(data, 8)).map_err(|_| EINVAL)?,
        address,
        bytes,
        op: CacheOp::decode(op)?,
    })
}

fn cache_list(data: &[u8]) -> Result<CacheList, i32> {
    let handles = wide(data, 0);
    let offsets = wide(data, 8);
    let sizes = wide(data, 16);
    let count = word(data, 24);
    let flags = word(data, 28);
    let wide = flags & CACHE_LIST_U64 != 0;
    let width = if wide { 8 } else { 4 };
    if count == 0 || count > u32::MAX / 4 {
        return Err(EINVAL);
    }
    for (ptr, bytes) in [(handles, 4), (offsets, width), (sizes, width)] {
        if ptr == 0 {
            return Err(EINVAL);
        }
        ptr.checked_add(u64::from(count) * bytes).ok_or(EFAULT)?;
    }
    let op = CacheOp::decode(flags & !CACHE_LIST_U64)?;
    Ok(CacheList {
        count,
        op,
        handles,
        offsets,
        sizes,
        wide,
    })
}

/// Encode an fd returned by the runtime. Keep the other half of the CREATE_64
/// union intact, as native R32 only writes the low 32-bit handle member.
pub fn fd_reply(request: u32, data: &mut [u8], descriptor: u32) -> Result<(), i32> {
    let offset = match request {
        CREATE | FROM_FD => 4,
        CREATE_64 | GET_FD => 0,
        FROM_VA => 16,
        _ => return Err(ENOTTY),
    };
    let data = data.get_mut(..sizes(request)?.1).ok_or(EFAULT)?;
    put(data, offset, &fd(descriptor)?.to_le_bytes());
    Ok(())
}

/// Return metadata for a validated live handle. R32 preserves the caller's
/// handle, import_id and access_flags and reports -1 for the IVM-only peer.
pub fn parameters_reply(data: &mut [u8], parameters: Parameters) -> Result<(), i32> {
    let data = data.get_mut(..MAX).ok_or(EFAULT)?;
    if !matches!(parameters.heap, 0 | HEAP_GENERIC | HEAP_IOVMM) {
        return Err(EINVAL);
    }
    data[0] = u8::from(parameters.contiguous);
    put(data, 12, &(-1i32).to_le_bytes());
    put(data, 24, &u64::from(parameters.heap).to_le_bytes());
    put(data, 32, &parameters.align.to_le_bytes());
    put(data, 40, &(parameters.coherency as u64).to_le_bytes());
    put(data, 48, &parameters.size.to_le_bytes());
    Ok(())
}

fn fd(value: u32) -> Result<u32, i32> {
    if value <= i32::MAX as u32 {
        Ok(value)
    } else {
        Err(EBADF)
    }
}

fn word(data: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(data[offset..offset + 4].try_into().unwrap())
}

fn wide(data: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes(data[offset..offset + 8].try_into().unwrap())
}

fn put(data: &mut [u8], at: usize, bytes: &[u8]) {
    data[at..at + bytes.len()].copy_from_slice(bytes);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_envelopes_match_lp64_header() {
        for (request, raw, shape) in [
            (CREATE, 0xc008_4e00, (8, 8)),
            (CREATE_64, 0xc008_4e01, (8, 8)),
            (ALLOC, 0x4010_4e03, (16, 0)),
            (FREE, 0x0000_4e04, (0, 0)),
            (CACHE, 0x4018_4e0c, (24, 0)),
            (CACHE_64, 0x4020_4e0c, (32, 0)),
            (GET_FD, 0xc008_4e0f, (8, 8)),
            (FROM_FD, 0xc008_4e10, (8, 8)),
            (CACHE_LIST, 0x4020_4e11, (32, 0)),
            (FROM_VA, 0xc018_4e16, (24, 24)),
            (PARAMETERS, 0x8038_4e1b, (56, 56)),
        ] {
            assert_eq!(request, raw);
            assert_eq!(sizes(raw), Ok(shape));
        }
        assert_eq!(sizes(0xc010_4e08), Err(ENOTTY));
        assert_eq!(sizes(ALLOC ^ (1 << 16)), Err(ENOTTY));
        assert_eq!(decode(ALLOC, &[0; 15], 0), Err(EINVAL));
    }

    #[test]
    fn from_va_prefers_the_short_size_and_only_overwrites_the_descriptor() {
        let mut data = [0; 24];
        put(&mut data, 0, &0x1_0000_1000u64.to_le_bytes());
        put(&mut data, 12, &0x1234_0003u32.to_le_bytes());
        put(&mut data, 16, &0x1_0000_0001u64.to_le_bytes());
        let op = |rounded| {
            Ok(Operation::FromVa {
                address: 0x1_0000_1000,
                rounded,
                flags: 0x1234_0003,
            })
        };
        assert_eq!(decode(FROM_VA, &data, 0), op(0x1_0000_1000));
        put(&mut data, 8, &4097u32.to_le_bytes());
        assert_eq!(decode(FROM_VA, &data, 0), op(8192));
        let before = data;
        assert_eq!(fd_reply(FROM_VA, &mut data[..23], 27), Err(EFAULT));
        assert_eq!(data, before);
        fd_reply(FROM_VA, &mut data, 27).unwrap();
        assert_eq!(data[..16], before[..16]);
        assert_eq!(wide(&data, 16), 0x1_0000_001b);
    }

    #[test]
    fn from_va_rejects_alignment_overflow_and_unimplemented_modes() {
        let mut data = [0; 24];
        assert_eq!(decode(FROM_VA, &data, 0), Err(EINVAL));
        put(&mut data, 0, &4096u64.to_le_bytes());
        assert_eq!(decode(FROM_VA, &data, 0), Err(EOPNOTSUPP));
        put(&mut data, 16, &u64::MAX.to_le_bytes());
        assert_eq!(decode(FROM_VA, &data, 0), Err(EOVERFLOW));
        put(&mut data, 16, &(u64::MAX - 4095).to_le_bytes());
        assert_eq!(decode(FROM_VA, &data, 0), Err(EOVERFLOW));
        put(&mut data, 8, &4096u32.to_le_bytes());
        data[0] = 1;
        assert_eq!(decode(FROM_VA, &data, 0), Err(EINVAL));
        data[0] = 0;
        for flag in [READ_ONLY, PHYS_CONTIG, ZEROED_PAGES, 1 << 15] {
            put(&mut data, 12, &(flag | 3).to_le_bytes());
            assert_eq!(decode(FROM_VA, &data, 0), Err(EOPNOTSUPP));
        }
    }

    #[test]
    fn from_va_checks_the_exclusive_end_after_rounding() {
        let highest_aligned = u64::MAX - (PAGE - 1);
        let address = highest_aligned - PAGE;
        let mut data = [0; 24];
        put(&mut data, 0, &address.to_le_bytes());
        put(&mut data, 8, &(PAGE as u32).to_le_bytes());
        put(&mut data, 12, &CACHE_SYNC.to_le_bytes());
        assert_eq!(
            decode(FROM_VA, &data, 0),
            Ok(Operation::FromVa {
                address,
                rounded: PAGE,
                flags: CACHE_SYNC,
            })
        );
        // The requested body fits here, but adding a second full page wraps.
        put(&mut data, 8, &(PAGE as u32 + 1).to_le_bytes());
        assert_eq!(decode(FROM_VA, &data, 0), Err(EOVERFLOW));
    }

    #[test]
    fn creates_round_sizes_and_return_descriptors_in_the_right_union_members() {
        let mut data = 0x0000_0001_0000_1001u64.to_le_bytes();
        assert_eq!(
            decode(CREATE, &data, 0),
            Ok(Operation::Create {
                size: 4097,
                rounded: 8192
            })
        );
        assert_eq!(
            decode(CREATE_64, &data, 0),
            Ok(Operation::Create {
                size: 0x1_0000_1001,
                rounded: 0x1_0000_2000
            })
        );
        assert_eq!(decode(CREATE, &[0; 8], 0), Err(EINVAL));
        assert_eq!(decode(CREATE_64, &[0xff; 8], 0), Err(EOVERFLOW));

        fd_reply(CREATE, &mut data, 12).unwrap();
        assert_eq!(wide(&data, 0), 0x0000_000c_0000_1001);
        fd_reply(CREATE_64, &mut data, 13).unwrap();
        assert_eq!(wide(&data, 0), 0x0000_000c_0000_000d);
        assert_eq!(
            decode(GET_FD, &data, 0),
            Ok(Operation::GetFd { handle: 12 })
        );
        assert_eq!(decode(FROM_FD, &data, 0), Ok(Operation::FromFd { fd: 13 }));
        fd_reply(GET_FD, &mut data, 14).unwrap();
        fd_reply(FROM_FD, &mut data, 15).unwrap();
        assert_eq!(wide(&data, 0), 0x0000_000f_0000_000e);

        assert_eq!(decode(FREE, &[], 0), Ok(Operation::Free { handle: None }));
        assert_eq!(
            decode(FREE, &[], 15),
            Ok(Operation::Free { handle: Some(15) })
        );
        assert_eq!(decode(FREE, &[], 1 << 31), Err(EBADF));
    }

    #[test]
    fn ordinary_heap_choices_and_real_allocation_flags() {
        let mut data = [0; 16];
        put(&mut data, 0, &3u32.to_le_bytes());
        put(&mut data, 4, &(SYSTEM_HEAPS | (1 << 28)).to_le_bytes());
        let flags = 0x12_0000 | CACHE_SYNC | ZEROED_PAGES | CacheMode::Cacheable as u32;
        put(&mut data, 8, &(flags | KIND_SPECIFIED).to_le_bytes());
        put(&mut data, 12, &64u32.to_le_bytes());
        let expected = Allocation {
            handle: 3,
            heap_mask: SYSTEM_HEAPS,
            flags,
            align: 4096,
        };
        assert_eq!(decode(ALLOC, &data, 0), Ok(Operation::Allocate(expected)));
        assert_eq!(expected.cache_mode(), CacheMode::Cacheable);
        put(&mut data, 12, &65536u32.to_le_bytes());
        assert_eq!(
            decode(ALLOC, &data, 0),
            Ok(Operation::Allocate(Allocation {
                align: 65536,
                ..expected
            }))
        );
        put(&mut data, 12, &100u32.to_le_bytes());
        assert_eq!(decode(ALLOC, &data, 0), Err(EINVAL));
        put(&mut data, 12, &[0; 4]);
        put(&mut data, 8, &(flags | (1 << 2)).to_le_bytes());
        assert_eq!(decode(ALLOC, &data, 0), Err(EOPNOTSUPP));
        put(&mut data, 8, &flags.to_le_bytes());
        put(&mut data, 4, &(1u32 << 28).to_le_bytes());
        assert_eq!(decode(ALLOC, &data, 0), Err(EOPNOTSUPP));
    }

    #[test]
    fn cache_selects_the_correct_size_and_operation_offsets() {
        let mut data = [0; 32];
        put(&mut data, 0, &0x1230u64.to_le_bytes());
        put(&mut data, 8, &5u32.to_le_bytes());
        put(&mut data, 12, &0x1000u32.to_le_bytes());
        put(&mut data, 16, &1u32.to_le_bytes());
        assert_eq!(
            decode(CACHE, &data[..24], 0),
            Ok(Operation::Cache(Cache {
                handle: 5,
                address: 0x1230,
                bytes: 0x1000,
                op: CacheOp::Invalidate
            }))
        );
        put(&mut data, 16, &0x1_0000_2000u64.to_le_bytes());
        put(&mut data, 24, &2u32.to_le_bytes());
        assert_eq!(
            decode(CACHE_64, &data, 0),
            Ok(Operation::Cache(Cache {
                handle: 5,
                address: 0x1230,
                bytes: 0x1_0000_2000,
                op: CacheOp::WritebackInvalidate
            }))
        );
        put(&mut data, 24, &3u32.to_le_bytes());
        assert_eq!(decode(CACHE_64, &data, 0), Err(EINVAL));
        put(&mut data, 24, &[0; 4]);
        put(&mut data, 0, &u64::MAX.to_le_bytes());
        assert_eq!(decode(CACHE_64, &data, 0), Err(EADDRNOTAVAIL));
        put(&mut data, 0, &[0; 8]);
        assert_eq!(decode(CACHE_64, &data, 0), Err(EINVAL));
    }

    struct User([u8; 80]);

    impl UserMemory for User {
        fn read(&mut self, address: u64, dst: &mut [u8]) -> Result<(), i32> {
            let start = usize::try_from(address).map_err(|_| EFAULT)?;
            let end = start.checked_add(dst.len()).ok_or(EFAULT)?;
            dst.copy_from_slice(self.0.get(start..end).ok_or(EFAULT)?);
            Ok(())
        }

        fn write(&mut self, _: u64, _: &[u8]) -> Result<(), i32> {
            Err(EFAULT)
        }
    }

    #[test]
    fn cache_list_uses_u32_handles_for_both_offset_widths() {
        for width in [4, 8] {
            let mut input = [0; 32];
            put(&mut input, 0, &16u64.to_le_bytes());
            put(&mut input, 8, &32u64.to_le_bytes());
            put(&mut input, 16, &48u64.to_le_bytes());
            put(&mut input, 24, &2u32.to_le_bytes());
            let flags = if width == 8 { CACHE_LIST_U64 } else { 0 };
            put(&mut input, 28, &flags.to_le_bytes());
            let Operation::CacheList(list) = decode(CACHE_LIST, &input, 0).unwrap() else {
                panic!("wrong operation");
            };
            assert_eq!(list.count(), 2);
            assert_eq!(list.op, CacheOp::Writeback);
            let offset = if width == 8 { 0x1_0000_0010u64 } else { 0x10 };
            let mut user = User([0; 80]);
            put(&mut user.0, 16, &4u32.to_le_bytes());
            put(&mut user.0, 20, &7u32.to_le_bytes());
            put(&mut user.0, 32, &23u64.to_le_bytes()[..width]);
            put(&mut user.0, 32 + width, &offset.to_le_bytes()[..width]);
            put(&mut user.0, 48 + width, &8u64.to_le_bytes()[..width]);
            assert_eq!(
                list.entry(0, &mut user),
                Ok(CacheSpan {
                    handle: 4,
                    offset: 0,
                    bytes: 0
                })
            );
            assert_eq!(
                list.entry(1, &mut user),
                Ok(CacheSpan {
                    handle: 7,
                    offset,
                    bytes: 8
                })
            );
            assert_eq!(list.entry(2, &mut user), Err(EINVAL));
            put(&mut user.0, 20, &u32::MAX.to_le_bytes());
            assert_eq!(list.entry(1, &mut user), Err(EINVAL));
            put(&mut input, 16, &(u64::MAX - 1).to_le_bytes());
            assert_eq!(decode(CACHE_LIST, &input, 0), Err(EFAULT));
            put(&mut input, 16, &[0; 8]);
            assert_eq!(decode(CACHE_LIST, &input, 0), Err(EINVAL));
        }
    }

    #[test]
    fn parameters_writes_real_values_and_preserves_opaque_input() {
        let mut data = [0x5a; MAX];
        put(&mut data, 8, &21u32.to_le_bytes());
        let input = data;
        assert_eq!(
            decode(PARAMETERS, &data, 0),
            Ok(Operation::Parameters { handle: 21 })
        );
        let params = Parameters {
            heap: HEAP_IOVMM,
            align: 4096,
            coherency: CacheMode::Cacheable,
            size: 0x10000,
            contiguous: false,
        };
        parameters_reply(&mut data, params).unwrap();
        assert_eq!(data[0], 0);
        assert_eq!(&data[1..12], &input[1..12]);
        assert_eq!(word(&data, 12), u32::MAX);
        assert_eq!(&data[16..24], &input[16..24]);
        assert_eq!(wide(&data, 24), HEAP_IOVMM as u64);
        assert_eq!(wide(&data, 32), 4096);
        assert_eq!(wide(&data, 40), 3);
        assert_eq!(wide(&data, 48), 0x10000);
        assert_eq!(parameters_reply(&mut data[..55], params), Err(EFAULT));
        assert_eq!(
            parameters_reply(
                &mut data,
                Parameters {
                    heap: 1 << 28,
                    ..params
                }
            ),
            Err(EINVAL)
        );
    }
}
