//! Checked little-endian LP64 Nouveau VM_BIND and EXEC request decoding.
//!
//! The caller owns channel and BO lookup, GPU VM updates, sparse-region
//! transactions, and the synchronization and lifetime of submitted work.
//!
//! https://github.com/torvalds/linux/blob/4282ca8931bb8199f569bb2bb46752b22b6b31f4/include/uapi/drm/nouveau_drm.h
//! https://github.com/torvalds/linux/blob/4282ca8931bb8199f569bb2bb46752b22b6b31f4/drivers/gpu/drm/nouveau/nouveau_exec.c
//! https://github.com/torvalds/linux/blob/4282ca8931bb8199f569bb2bb46752b22b6b31f4/drivers/gpu/drm/nouveau/nouveau_uvmm.c
//! https://gitlab.freedesktop.org/mesa/mesa/-/blob/mesa-25.0.7/src/nouveau/vulkan/nvkmd/nouveau/nvkmd_nouveau_ctx.c

extern crate alloc;

use self::alloc::vec::Vec;
use super::{
    device::{VA_END, VmWindow},
    syncobj::{MAX_POINTS, Point, UserMemory},
};

const ENOMEM: i32 = 12;
const EFAULT: i32 = 14;
const EINVAL: i32 = 22;
const ENOTTY: i32 = 25;

const RUN_ASYNC: u32 = 1;
const SPARSE: u32 = 1 << 8;
const KIND_MASK: u32 = 0xff;
const NO_PREFETCH: u32 = 1;
const PAGE: u64 = 4096;

/// Bounds of the staging arrays in Mesa 25.0.7.
pub const MAX_BIND_OPS: usize = 4096;
pub const MAX_PUSHES: usize = 1024;
/// Volta's GPFIFO packet length is a 21-bit count of 32-bit words.
pub const MAX_PUSH_BYTES: u32 = (1 << 23) - 4;

pub const MAX: usize = 40;
pub const VM_BIND: u32 = 0xc028_6451;
pub const EXEC: u32 = 0xc028_6452;

pub fn sizes(request: u32) -> Result<(usize, usize), i32> {
    match request {
        VM_BIND | EXEC => Ok((MAX, MAX)),
        _ => Err(ENOTTY),
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BindOp {
    Map {
        addr: u64,
        bytes: u64,
        handle: u32,
        offset: u64,
        kind: u8,
    },
    ReserveSparse {
        addr: u64,
        bytes: u64,
    },
    Unmap {
        addr: u64,
        bytes: u64,
    },
    ReleaseSparse {
        addr: u64,
        bytes: u64,
    },
}

#[derive(Debug, Eq, PartialEq)]
pub struct Bind {
    pub run_async: bool,
    pub ops: Vec<BindOp>,
    pub waits: Vec<Point>,
    pub signals: Vec<Point>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Push {
    pub va: u64,
    pub bytes: u32,
    pub no_prefetch: bool,
}

#[derive(Debug, Eq, PartialEq)]
pub struct Exec {
    pub channel: u32,
    pub pushes: Vec<Push>,
    pub waits: Vec<Point>,
    pub signals: Vec<Point>,
}

/// Preserve the order of the records. Overlap between user bind operations
/// can be intentional and belongs to the VM transaction's validation.
pub fn parse_bind(data: &[u8], vm: VmWindow, user: &mut impl UserMemory) -> Result<Bind, i32> {
    validate_request(data, vm)?;
    let flags = word(data, 4);
    let waits = count(word(data, 8), MAX_POINTS)?;
    let signals = count(word(data, 12), MAX_POINTS)?;
    if flags & !RUN_ASYNC != 0 || flags == 0 && (waits != 0 || signals != 0) {
        return Err(EINVAL);
    }

    let operations = count(word(data, 0), MAX_BIND_OPS)?;
    let ops = records::<40, _>(user, wide(data, 32), operations, |row| bind_op(row, vm))?;
    Ok(Bind {
        run_async: flags == RUN_ASYNC,
        ops,
        waits: records::<16, _>(user, wide(data, 16), waits, sync_point)?,
        signals: records::<16, _>(user, wide(data, 24), signals, sync_point)?,
    })
}

/// max_pushes is the limit derived from this channel's actual queue capacity.
/// Zero pushes is valid for a status request or a synchronization-only job.
pub fn parse_exec(
    data: &[u8],
    vm: VmWindow,
    max_pushes: usize,
    user: &mut impl UserMemory,
) -> Result<Exec, i32> {
    validate_request(data, vm)?;
    let pushes = count(word(data, 4), max_pushes.min(MAX_PUSHES))?;
    let waits = count(word(data, 8), MAX_POINTS)?;
    let signals = count(word(data, 12), MAX_POINTS)?;
    Ok(Exec {
        channel: word(data, 0),
        pushes: records::<16, _>(user, wide(data, 32), pushes, |row| push(row, vm))?,
        waits: records::<16, _>(user, wide(data, 16), waits, sync_point)?,
        signals: records::<16, _>(user, wide(data, 24), signals, sync_point)?,
    })
}

fn validate_request(data: &[u8], vm: VmWindow) -> Result<(), i32> {
    if data.len() != MAX
        || vm.kernel_start >= vm.kernel_end
        || vm.kernel_end > VA_END
        || !vm.kernel_start.is_multiple_of(PAGE)
        || !vm.kernel_end.is_multiple_of(PAGE)
    {
        return Err(EINVAL);
    }
    Ok(())
}

fn range(vm: VmWindow, start: u64, bytes: u64, alignment: u64) -> Result<(), i32> {
    let end = start.checked_add(bytes).ok_or(EINVAL)?;
    if bytes == 0
        || !start.is_multiple_of(alignment)
        || !bytes.is_multiple_of(alignment)
        || end > VA_END
        || start < vm.kernel_end && vm.kernel_start < end
    {
        return Err(EINVAL);
    }
    Ok(())
}

fn bind_op(data: &[u8; 40], vm: VmWindow) -> Result<BindOp, i32> {
    let flags = word(data, 4);
    if flags & !(KIND_MASK | SPARSE) != 0 || word(data, 12) != 0 {
        return Err(EINVAL);
    }

    let addr = wide(data, 16);
    let bytes = wide(data, 32);
    range(vm, addr, bytes, PAGE)?;

    // Sparse reservations and unmaps operate on VA alone; their GEM fields
    // are unused. Only a backed map applies the PTE kind.
    match (word(data, 0), flags & SPARSE != 0) {
        (0, false) => {
            let handle = word(data, 8);
            let offset = wide(data, 24);
            if handle == 0 || !offset.is_multiple_of(PAGE) || offset.checked_add(bytes).is_none() {
                return Err(EINVAL);
            }
            Ok(BindOp::Map {
                addr,
                bytes,
                handle,
                offset,
                kind: (flags & KIND_MASK) as u8,
            })
        }
        (0, true) => Ok(BindOp::ReserveSparse { addr, bytes }),
        (1, false) => Ok(BindOp::Unmap { addr, bytes }),
        (1, true) => Ok(BindOp::ReleaseSparse { addr, bytes }),
        _ => Err(EINVAL),
    }
}

fn push(data: &[u8; 16], vm: VmWindow) -> Result<Push, i32> {
    let va = wide(data, 0);
    let bytes = word(data, 8);
    let flags = word(data, 12);
    if bytes > MAX_PUSH_BYTES || flags & !NO_PREFETCH != 0 {
        return Err(EINVAL);
    }
    range(vm, va, bytes.into(), 4)?;
    Ok(Push {
        va,
        bytes,
        no_prefetch: flags == NO_PREFETCH,
    })
}

fn sync_point(data: &[u8; 16]) -> Result<Point, i32> {
    let handle = word(data, 4);
    if handle == 0 {
        return Err(EINVAL);
    }
    match word(data, 0) {
        0 => Ok(Point::Binary(handle)),
        1 => Ok(Point::Timeline {
            handle,
            value: wide(data, 8),
        }),
        _ => Err(EINVAL),
    }
}

fn count(value: u32, limit: usize) -> Result<usize, i32> {
    let count = value as usize;
    if count > limit {
        return Err(EINVAL);
    }
    Ok(count)
}

/// Snapshot the complete guest array before decoding it. A zero count leaves
/// the associated pointer unused, as in the kernel UAPI.
fn records<const WIDTH: usize, T>(
    user: &mut impl UserMemory,
    address: u64,
    count: usize,
    decode: impl Fn(&[u8; WIDTH]) -> Result<T, i32>,
) -> Result<Vec<T>, i32> {
    let mut out = Vec::new();
    if count == 0 {
        return Ok(out);
    }

    let bytes = count.checked_mul(WIDTH).ok_or(EINVAL)?;
    if address == 0 || address.checked_add(bytes as u64 - 1).is_none() {
        return Err(EFAULT);
    }
    let mut raw = Vec::new();
    raw.try_reserve_exact(bytes).map_err(|_| ENOMEM)?;
    raw.resize(bytes, 0);
    user.read(address, &mut raw)?;

    out.try_reserve_exact(count).map_err(|_| ENOMEM)?;
    for row in raw.chunks_exact(WIDTH) {
        out.push(decode(row.try_into().unwrap())?);
    }
    Ok(out)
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

    const WAITS: u64 = 32;
    const SIGNALS: u64 = 64;
    const OPS: u64 = 96;
    const VM: VmWindow = VmWindow {
        kernel_start: 1 << 39,
        kernel_end: (1 << 39) + (1 << 36),
    };
    const ADDR: u64 = 1 << 37;

    struct Memory {
        data: [u8; 320],
        reads: Vec<(u64, usize)>,
    }

    impl Memory {
        fn new() -> Self {
            Self {
                data: [0; 320],
                reads: Vec::new(),
            }
        }

        fn set(&mut self, base: u64, bytes: &[u8]) {
            let base = base as usize;
            self.data[base..base + bytes.len()].copy_from_slice(bytes);
        }
    }

    impl UserMemory for Memory {
        fn read(&mut self, address: u64, dst: &mut [u8]) -> Result<(), i32> {
            self.reads.push((address, dst.len()));
            let start = usize::try_from(address).map_err(|_| EFAULT)?;
            let end = start.checked_add(dst.len()).ok_or(EFAULT)?;
            dst.copy_from_slice(self.data.get(start..end).ok_or(EFAULT)?);
            Ok(())
        }

        fn write(&mut self, _: u64, _: &[u8]) -> Result<(), i32> {
            panic!("the submit parser should only read userspace")
        }
    }

    fn put_word(data: &mut [u8], offset: usize, value: u32) {
        data[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }

    fn put_wide(data: &mut [u8], offset: usize, value: u64) {
        data[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
    }

    fn request(first: u32, second: u32, wait_count: u32, signal_count: u32) -> [u8; MAX] {
        let mut data = [0; MAX];
        put_word(&mut data, 0, first);
        put_word(&mut data, 4, second);
        put_word(&mut data, 8, wait_count);
        put_word(&mut data, 12, signal_count);
        put_wide(&mut data, 16, WAITS);
        put_wide(&mut data, 24, SIGNALS);
        put_wide(&mut data, 32, OPS);
        data
    }

    fn bind_record(
        op: u32,
        flags: u32,
        handle: u32,
        addr: u64,
        offset: u64,
        bytes: u64,
    ) -> [u8; 40] {
        let mut data = [0; 40];
        put_word(&mut data, 0, op);
        put_word(&mut data, 4, flags);
        put_word(&mut data, 8, handle);
        put_wide(&mut data, 16, addr);
        put_wide(&mut data, 24, offset);
        put_wide(&mut data, 32, bytes);
        data
    }

    fn sync(flags: u32, handle: u32, value: u64) -> [u8; 16] {
        let mut data = [0; 16];
        put_word(&mut data, 0, flags);
        put_word(&mut data, 4, handle);
        put_wide(&mut data, 8, value);
        data
    }

    fn push_record(va: u64, bytes: u32, flags: u32) -> [u8; 16] {
        let mut data = [0; 16];
        put_wide(&mut data, 0, va);
        put_word(&mut data, 8, bytes);
        put_word(&mut data, 12, flags);
        data
    }

    #[test]
    fn matches_both_lp64_requests_and_validates_headers_before_user_reads() {
        let mut mem = Memory::new();
        assert_eq!(sizes(0xc028_6451), Ok((40, 40)));
        assert_eq!(sizes(0xc028_6452), Ok((40, 40)));
        assert_eq!(sizes(VM_BIND ^ (1 << 16)), Err(ENOTTY));
        assert_eq!(parse_bind(&[0; 39], VM, &mut mem), Err(EINVAL));
        assert_eq!(parse_exec(&[0; 41], VM, 1, &mut mem), Err(EINVAL));
        assert_eq!(parse_bind(&request(1, 2, 0, 0), VM, &mut mem), Err(EINVAL));
        assert_eq!(parse_bind(&request(1, 0, 1, 0), VM, &mut mem), Err(EINVAL));
        assert_eq!(parse_bind(&request(1, 0, 0, 1), VM, &mut mem), Err(EINVAL));
        assert_eq!(
            parse_bind(&request(u32::MAX, 0, 0, 0), VM, &mut mem),
            Err(EINVAL)
        );
        assert_eq!(
            parse_bind(&request(1, RUN_ASYNC, 0, 257), VM, &mut mem),
            Err(EINVAL)
        );
        assert_eq!(
            parse_exec(&request(0, 2, 0, 0), VM, 1, &mut mem),
            Err(EINVAL)
        );
        assert_eq!(
            parse_exec(
                &request(0, 1, 0, 0),
                VmWindow {
                    kernel_start: VM.kernel_end,
                    kernel_end: VM.kernel_start
                },
                1,
                &mut mem,
            ),
            Err(EINVAL)
        );
        assert!(mem.reads.is_empty());
    }

    #[test]
    fn preserves_an_ordered_sparse_batch_and_decodes_kind_and_syncs() {
        let mut mem = Memory::new();
        mem.set(
            OPS,
            &bind_record(0, SPARSE, u32::MAX, ADDR, u64::MAX, PAGE * 2),
        );
        mem.set(OPS + 40, &bind_record(0, 0x71, 8, ADDR, PAGE, PAGE));
        mem.set(OPS + 80, &bind_record(1, 0x71, 8, ADDR, 1, PAGE));
        mem.set(OPS + 120, &bind_record(1, SPARSE, 0, ADDR, 0, PAGE * 2));
        mem.set(WAITS, &sync(1, 5, u64::MAX));
        mem.set(SIGNALS, &sync(0, 9, 0));

        let result = parse_bind(&request(4, RUN_ASYNC, 1, 1), VM, &mut mem).unwrap();
        assert!(result.run_async);
        assert_eq!(
            result.ops,
            [
                BindOp::ReserveSparse {
                    addr: ADDR,
                    bytes: PAGE * 2
                },
                BindOp::Map {
                    addr: ADDR,
                    bytes: PAGE,
                    handle: 8,
                    offset: PAGE,
                    kind: 0x71
                },
                BindOp::Unmap {
                    addr: ADDR,
                    bytes: PAGE
                },
                BindOp::ReleaseSparse {
                    addr: ADDR,
                    bytes: PAGE * 2
                },
            ]
        );
        assert_eq!(
            result.waits,
            [Point::Timeline {
                handle: 5,
                value: u64::MAX
            }]
        );
        assert_eq!(result.signals, [Point::Binary(9)]);
        assert_eq!(mem.reads, [(OPS, 160), (WAITS, 16), (SIGNALS, 16)]);
    }

    #[test]
    fn rejects_misaligned_wrapping_or_kernel_owned_bind_ranges() {
        let mut mem = Memory::new();
        let req = request(1, 0, 0, 0);
        for (addr, bytes) in [
            (ADDR + 1, PAGE),
            (ADDR, PAGE - 1),
            (ADDR, 0),
            (VM.kernel_start - PAGE, PAGE * 2),
            (VM.kernel_start, PAGE),
            (VM.kernel_end - PAGE, PAGE * 2),
            (VA_END - PAGE, PAGE * 2),
            (VA_END, PAGE),
            (u64::MAX - PAGE + 1, PAGE),
        ] {
            mem.set(OPS, &bind_record(0, 0, 1, addr, 0, bytes));
            assert_eq!(
                parse_bind(&req, VM, &mut mem),
                Err(EINVAL),
                "{addr:#x} {bytes:#x}"
            );
        }
        for addr in [VM.kernel_start - PAGE, VM.kernel_end, VA_END - PAGE] {
            mem.set(OPS, &bind_record(0, 0, 1, addr, 0, PAGE));
            assert!(parse_bind(&req, VM, &mut mem).is_ok(), "{addr:#x}");
        }
    }

    #[test]
    fn rejects_bad_bind_metadata_and_sync_types_without_producing_a_partial_request() {
        let mut mem = Memory::new();
        let req = request(1, 0, 0, 0);
        for bad in [
            bind_record(2, 0, 1, ADDR, 0, PAGE),
            bind_record(0, 1 << 9, 1, ADDR, 0, PAGE),
            bind_record(0, 0, 0, ADDR, 0, PAGE),
            bind_record(0, 0, 1, ADDR, 1, PAGE),
            bind_record(0, 0, 1, ADDR, u64::MAX - PAGE + 1, PAGE),
        ] {
            mem.set(OPS, &bad);
            assert_eq!(parse_bind(&req, VM, &mut mem), Err(EINVAL));
        }
        let mut padded = bind_record(0, 0, 1, ADDR, 0, PAGE);
        put_word(&mut padded, 12, 1);
        mem.set(OPS, &padded);
        assert_eq!(parse_bind(&req, VM, &mut mem), Err(EINVAL));

        let req = request(0, RUN_ASYNC, 1, 1);
        mem.set(WAITS, &sync(0, 1, 17)); // Timeline value is unused for binary.
        for bad in [sync(2, 5, 0), sync(0x100, 5, 1), sync(1, 0, 3)] {
            mem.set(SIGNALS, &bad);
            assert_eq!(parse_bind(&req, VM, &mut mem), Err(EINVAL));
        }
        mem.set(SIGNALS, &sync(1, 8, 0));
        let result = parse_bind(&req, VM, &mut mem).unwrap();
        assert!(result.ops.is_empty());
        assert_eq!(result.waits, [Point::Binary(1)]);
        assert_eq!(
            result.signals,
            [Point::Timeline {
                handle: 8,
                value: 0
            }]
        );
    }

    #[test]
    fn accepts_high_pushes_and_rejects_invalid_gpfifo_fields() {
        let mut mem = Memory::new();
        let req = request(0, 1, 0, 0);
        let va = VA_END - u64::from(MAX_PUSH_BYTES);
        mem.set(OPS, &push_record(va, MAX_PUSH_BYTES, NO_PREFETCH));
        assert_eq!(
            parse_exec(&req, VM, 1, &mut mem).unwrap().pushes,
            [Push {
                va,
                bytes: MAX_PUSH_BYTES,
                no_prefetch: true
            }]
        );
        for invalid in [
            push_record(ADDR, 0, 0),
            push_record(ADDR, 1 << 23, 0),
            push_record(ADDR, 5, 0),
            push_record(ADDR + 1, 4, 0),
            push_record(ADDR, 4, 2),
            push_record(VM.kernel_start - 4, 8, 0),
            push_record(VA_END - 4, 8, 0),
        ] {
            mem.set(OPS, &invalid);
            assert_eq!(parse_exec(&req, VM, 1, &mut mem), Err(EINVAL));
        }
    }

    #[test]
    fn empty_exec_ignores_unused_addresses_and_nested_copy_errors_propagate() {
        let mut mem = Memory::new();
        let mut empty = [0xff; MAX];
        empty[..16].fill(0);
        assert_eq!(
            parse_exec(&empty, VM, 0, &mut mem),
            Ok(Exec {
                channel: 0,
                pushes: Vec::new(),
                waits: Vec::new(),
                signals: Vec::new()
            })
        );
        assert!(mem.reads.is_empty());
        for ptr in [0, u64::MAX - 8] {
            let mut req = request(0, 1, 0, 0);
            put_wide(&mut req, 32, ptr);
            assert_eq!(parse_exec(&req, VM, 1, &mut mem), Err(EFAULT));
        }
        assert!(mem.reads.is_empty());

        let mut req = request(0, 1, 0, 0);
        put_wide(&mut req, 32, 312);
        assert_eq!(parse_exec(&req, VM, 1, &mut mem), Err(EFAULT));
        assert_eq!(mem.reads, [(312, 16)]);
    }
}
