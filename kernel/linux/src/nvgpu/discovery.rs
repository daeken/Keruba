//! Read-only Jetson Linux R32.6.1 nvgpu, Host1x and NvMap queries on AArch64.
//!
//! The dispatcher binds each request to its device endpoint and copies the
//! fixed envelope according to `sizes`. This module copies any pointed-to
//! payloads and leaves file lifetimes, MMIO and live state with the caller.
//!
//! NVIDIA's public UAPI:
//! https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/include/uapi/linux/nvgpu.h
//! https://github.com/OE4T/linux-tegra-4.9/tree/24bb9fd5cc76d7358a2082cf8b8ad9753c5bd98f/nvidia/include/uapi/linux

use crate::nouveau::syncobj::UserMemory;

const EFAULT: i32 = 14;
const EINVAL: i32 = 22;
const ENOTTY: i32 = 25;
const EOPNOTSUPP: i32 = 95;

pub const MAX: usize = 40;
pub const GPU_CHARACTERISTICS_LEN: usize = 256;
pub const HOST_CHARACTERISTICS_LEN: usize = 32;

const CLOCK_DOMAIN_GPC: u32 = 1;
const SPECIFIC_CLOCK_DOMAINS: u32 = 1;
const MAX_VF_POINTS: usize = 64;

// Reported SM order and engine tuples, from the Xavier R32.6.1 discovery run.
const SM_MAP: [u8; 16] = [0, 3, 0, 3, 0, 1, 0, 1, 0, 2, 0, 2, 0, 0, 0, 0];
const ENGINES: [[u32; 3]; 4] = [[0, 0, 0], [1, 0, 0], [1, 1, 0], [2, 2, 1]];
const ENGINE_ROW: usize = 16;
const ZCULL_INFO: [u32; 10] = [64, 32, 1024, 5120, 32, 32, 192, 64, 64, 16];
const GV11B_VF_HZ: [u64; 14] = [
    114_000_000,
    216_000_000,
    318_000_000,
    420_000_000,
    522_000_000,
    624_000_000,
    675_000_000,
    828_000_000,
    905_000_000,
    1_032_000_000,
    1_198_000_000,
    1_236_000_000,
    1_338_000_000,
    1_377_000_000,
];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Endpoint {
    Gpu,
    Host,
    Nvmap,
}

const fn code(direction: u32, kind: u8, number: u32, bytes: usize) -> u32 {
    direction << 30 | (bytes as u32) << 16 | (kind as u32) << 8 | number
}

pub const ZCULL_GET_CTX_SIZE: u32 = code(2, b'G', 0x01, 4);
pub const ZCULL_GET_INFO: u32 = code(2, b'G', 0x02, 40);
pub const GET_CHARACTERISTICS: u32 = code(3, b'G', 0x05, 16);
pub const GET_TPC_MASKS: u32 = code(3, b'G', 0x0a, 16);
pub const NUM_VSMS: u32 = code(3, b'G', 0x12, 8);
pub const VSMS_MAPPING: u32 = code(3, b'G', 0x13, 8);
pub const GET_ENGINE_INFO: u32 = code(3, b'G', 0x1a, 16);
pub const CLK_GET_RANGE: u32 = code(3, b'G', 0x1c, 16);
pub const CLK_GET_VF_POINTS: u32 = code(3, b'G', 0x1d, 24);
pub const CLK_GET_INFO: u32 = code(3, b'G', 0x1e, 16);
pub const GET_FBP_L2_MASKS: u32 = code(3, b'G', 0x26, 16);
pub const HOST_GET_VERSION: u32 = code(2, b'H', 0x07, 4);
pub const HOST_GET_CHARACTERISTICS: u32 = code(3, b'H', 0x0e, 16);
pub const NVMAP_GET_AVAILABLE_HEAPS: u32 = code(2, b'N', 0x19, 8);
pub const NVMAP_QUERY_HEAP_PARAMS: u32 = code(2, b'N', 0x69, 40);

/// Exact inline input and output byte lengths. NvMap heap queries have a
/// read-only ioctl direction but consume the incoming heap selector.
pub fn sizes(endpoint: Endpoint, request: u32) -> Result<(usize, usize), i32> {
    use Endpoint::*;
    match (endpoint, request) {
        (Gpu, ZCULL_GET_CTX_SIZE) | (Host, HOST_GET_VERSION) => Ok((0, 4)),
        (Gpu, ZCULL_GET_INFO) => Ok((0, 40)),
        (Nvmap, NVMAP_GET_AVAILABLE_HEAPS) => Ok((0, 8)),
        (Nvmap, NVMAP_QUERY_HEAP_PARAMS) => Ok((40, 40)),
        (Gpu, NUM_VSMS | VSMS_MAPPING) => Ok((8, 8)),
        (
            Gpu,
            GET_CHARACTERISTICS | GET_TPC_MASKS | GET_FBP_L2_MASKS | GET_ENGINE_INFO
            | CLK_GET_RANGE | CLK_GET_INFO,
        )
        | (Host, HOST_GET_CHARACTERISTICS) => Ok((16, 16)),
        (Gpu, CLK_GET_VF_POINTS) => Ok((24, 24)),
        _ => Err(ENOTTY),
    }
}

/// Last request number implemented by each service. A missing service uses -1.
/// Ceilings describe request numbers, not support for every lower request.
#[derive(Clone, Copy, Debug)]
pub struct Levels {
    pub gpu: i16,
    pub tsg: i16,
    pub debug: i16,
    pub channel: i16,
    pub address_space: i16,
    pub event: i16,
}

#[derive(Clone, Copy, Debug)]
pub struct HostCapabilities {
    pub version: u32,
    pub flags: u64,
    pub mutexes: u32,
    pub syncpoints: u32,
    pub syncpoints_base: u32,
    pub syncpoints_limit: u32,
    pub hardware_syncpoints: u32,
}

/// One allocator-owned heap. The mask must have exactly one bit set.
#[derive(Clone, Copy, Debug)]
pub struct Heap {
    pub mask: u32,
    pub flags: u32,
    pub contiguous: bool,
    pub total: u64,
    pub free: u64,
    pub largest_free_block: u64,
}

/// Capabilities supplied by the actual GPU, Host1x and allocator backends.
/// Feature and preemption flags are opt-in. The measured GV11B defaults
/// describe hardware topology and the supported clock table, not optional
/// nvgpu services, live clock readings, syncpoints or allocated heaps.
#[derive(Clone, Copy, Debug)]
pub struct Capabilities<'a> {
    pub flags: u64,
    pub levels: Levels,
    pub va_bits: u8,
    pub big_page_size: u32,
    pub available_big_page_sizes: u32,
    pub pde_coverage_bits: u32,
    pub dedicated_memory_bytes: u64,
    pub local_memory_bytes: u64,
    pub map_buffer_batch_limit: u32,
    pub graphics_preemption_modes: u32,
    pub compute_preemption_modes: u32,
    pub default_graphics_preemption: u32,
    pub default_compute_preemption: u32,
    pub max_css_buffer_size: u32,
    /// Sorted, unique GPCCLK frequencies in Hz. An empty table disables clocks.
    pub clock_points_hz: &'a [u64],
    /// Target, actual and effective GPCCLK in Hz, respectively. Missing
    /// measurements are not substituted with a point from the VF table.
    pub clock_state_hz: [Option<u64>; 3],
    pub host: HostCapabilities,
    pub heaps: &'a [Heap],
}

impl Capabilities<'static> {
    pub const GV11B: Self = Self {
        flags: 0,
        levels: Levels {
            gpu: 0x26,
            tsg: -1,
            debug: -1,
            channel: -1,
            address_space: -1,
            event: -1,
        },
        va_bits: 40,
        big_page_size: 0,
        available_big_page_sizes: 0,
        pde_coverage_bits: 47,
        dedicated_memory_bytes: 0,
        local_memory_bytes: 0,
        map_buffer_batch_limit: 0,
        graphics_preemption_modes: 0,
        compute_preemption_modes: 0,
        default_graphics_preemption: 0,
        default_compute_preemption: 0,
        max_css_buffer_size: 0,
        clock_points_hz: &GV11B_VF_HZ,
        clock_state_hz: [None; 3],
        host: HostCapabilities {
            version: 2,
            flags: 0,
            mutexes: 0,
            syncpoints: 0,
            syncpoints_base: 0,
            syncpoints_limit: 0,
            hardware_syncpoints: 0,
        },
        heaps: &[],
    };
}

fn half(data: &[u8], at: usize) -> u16 {
    u16::from_le_bytes(data[at..at + 2].try_into().unwrap())
}

fn word(data: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(data[at..at + 4].try_into().unwrap())
}

fn wide(data: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(data[at..at + 8].try_into().unwrap())
}

fn put(data: &mut [u8], at: usize, field: &[u8]) {
    data[at..at + field.len()].copy_from_slice(field);
}

fn write_user(user: &mut impl UserMemory, addr: u64, bytes: &[u8]) -> Result<(), i32> {
    if bytes.is_empty() {
        return Ok(());
    }
    check_address(addr, bytes.len())?;
    user.write(addr, bytes)
}

fn check_address(addr: u64, len: usize) -> Result<(), i32> {
    if addr == 0 || addr.checked_add(len as u64).is_none() {
        return Err(EFAULT);
    }
    Ok(())
}

/// Handle a single validated request using an inline Rust copy of the envelope.
/// Excess bytes in a shared scratch buffer are left intact.
pub fn ioctl(
    endpoint: Endpoint,
    request: u32,
    data: &mut [u8],
    user: &mut impl UserMemory,
    caps: &Capabilities<'_>,
) -> Result<(), i32> {
    let (_, output) = sizes(endpoint, request)?;
    let data = data.get_mut(..output).ok_or(EFAULT)?;
    match request {
        GET_CHARACTERISTICS => copy_sized64(data, user, &characteristics(caps)),
        HOST_GET_CHARACTERISTICS => copy_sized64(data, user, &host_characteristics(caps.host)),
        GET_TPC_MASKS => copy_sized32(data, user, &0xfu32.to_le_bytes(), 1),
        GET_FBP_L2_MASKS => copy_sized32(data, user, &3u32.to_le_bytes(), 1),
        VSMS_MAPPING => write_user(user, wide(data, 0), &SM_MAP),
        NUM_VSMS => {
            data.fill(0);
            put(data, 0, &(SM_MAP.len() as u32 / 2).to_le_bytes());
            Ok(())
        }
        GET_ENGINE_INFO => {
            let mut list = [0; ENGINE_ROW * ENGINES.len()];
            for (row, engine) in list.chunks_exact_mut(ENGINE_ROW).zip(ENGINES) {
                for (field, value) in engine.into_iter().enumerate() {
                    put(row, field * 4, &value.to_le_bytes());
                }
            }
            copy_sized32(data, user, &list, ENGINE_ROW)
        }
        ZCULL_GET_CTX_SIZE => {
            put(data, 0, &164_352u32.to_le_bytes());
            Ok(())
        }
        ZCULL_GET_INFO => {
            for (field, value) in ZCULL_INFO.into_iter().enumerate() {
                put(data, field * 4, &value.to_le_bytes());
            }
            Ok(())
        }
        CLK_GET_RANGE => clock_range(data, user, caps.clock_points_hz),
        CLK_GET_VF_POINTS => clock_points(data, user, caps.clock_points_hz),
        CLK_GET_INFO => clock_info(data, user, caps.clock_state_hz),
        HOST_GET_VERSION => {
            put(data, 0, &caps.host.version.to_le_bytes());
            Ok(())
        }
        NVMAP_GET_AVAILABLE_HEAPS => {
            let mask = caps
                .heaps
                .iter()
                .fold(0u64, |mask, heap| mask | u64::from(heap.mask));
            put(data, 0, &mask.to_le_bytes());
            Ok(())
        }
        NVMAP_QUERY_HEAP_PARAMS => heap_params(data, caps.heaps),
        _ => Err(ENOTTY),
    }
}

// The Linux characteristics and mask requests copy as many bytes as fit,
// which permits zero-length sizing requests and prefix reads from older code.
fn copy_sized64(data: &mut [u8], user: &mut impl UserMemory, payload: &[u8]) -> Result<(), i32> {
    let len = wide(data, 0).min(payload.len() as u64) as usize;
    write_user(user, wide(data, 8), &payload[..len])?;
    put(data, 0, &(payload.len() as u64).to_le_bytes());
    Ok(())
}

fn copy_sized32(
    data: &mut [u8],
    user: &mut impl UserMemory,
    payload: &[u8],
    granularity: usize,
) -> Result<(), i32> {
    let len = (word(data, 0) as usize).min(payload.len());
    let len = len - len % granularity;
    write_user(user, wide(data, 8), &payload[..len])?;
    put(data, 0, &(payload.len() as u32).to_le_bytes());
    put(data, 4, &[0; 4]);
    Ok(())
}

// Byte offsets from AArch64 Linux offsetof on nvgpu_gpu_characteristics.
fn characteristics(caps: &Capabilities<'_>) -> [u8; GPU_CHARACTERISTICS_LEN] {
    let mut data = [0; GPU_CHARACTERISTICS_LEN];
    for (at, value) in [
        (0, 0x150),
        (4, 0x0b),
        (8, 0xa2),
        (12, 1),
        (32, 4),
        (36, 0x20),
        (40, caps.big_page_size),
        (44, 65_536),
        (48, caps.pde_coverage_bits),
        (52, caps.available_big_page_sizes),
        (64, 0x902d),
        (68, 0xc397),
        (72, 0xc3c0),
        (76, 0xc36f),
        (80, 0xa140),
        (84, 0xc3b5),
        (88, 1),
        (92, 0x702),
        (96, 0x702),
        (100, 128),
        (116, 1),
        (120, 1),
        (124, 2),
        (128, 2),
        (136, 1),
        // R32.6.1 GV11B compression geometry. This driver currently
        // accepts pitch surfaces only and has no active compbit store.
        (168, 32),
        (172, 2),
        (176, 2),
        (180, 2048),
        (184, 56),
        (188, caps.map_buffer_batch_limit),
        (200, caps.graphics_preemption_modes),
        (204, caps.compute_preemption_modes),
        (208, caps.default_graphics_preemption),
        (212, caps.default_compute_preemption),
        (252, caps.max_css_buffer_size),
    ] {
        put(&mut data, at, &value.to_le_bytes());
    }
    for (at, value) in [
        (16, 524_288),
        (24, caps.dedicated_memory_bytes),
        (56, caps.flags),
        (192, caps.clock_points_hz.last().copied().unwrap_or(0)),
        (216, caps.local_memory_bytes),
    ] {
        put(&mut data, at, &value.to_le_bytes());
    }
    for (at, level) in [
        (104, caps.levels.gpu),
        (106, caps.levels.tsg),
        (108, caps.levels.debug),
        (110, caps.levels.channel),
        (112, caps.levels.address_space),
        (248, caps.levels.event),
    ] {
        put(&mut data, at, &level.to_le_bytes());
    }
    data[114] = caps.va_bits;
    put(&mut data, 148, b"gv11b");
    data
}

fn host_characteristics(host: HostCapabilities) -> [u8; HOST_CHARACTERISTICS_LEN] {
    let mut data = [0; HOST_CHARACTERISTICS_LEN];
    put(&mut data, 0, &host.flags.to_le_bytes());
    for (at, value) in [
        (8, host.mutexes),
        (12, host.syncpoints),
        (16, host.syncpoints_base),
        (20, host.syncpoints_limit),
        (24, host.hardware_syncpoints),
    ] {
        put(&mut data, at, &value.to_le_bytes());
    }
    data
}

fn clock_range(data: &mut [u8], user: &mut impl UserMemory, points: &[u64]) -> Result<(), i32> {
    let first = points.first().ok_or(EOPNOTSUPP)?;
    let last = points.last().ok_or(EOPNOTSUPP)?;
    let flags = word(data, 0);
    let count = half(data, 6);
    let addr = wide(data, 8);
    let mut row = [0; 24];
    match flags {
        0 if count == 0 => {}
        0 => {
            put(&mut row, 4, &CLOCK_DOMAIN_GPC.to_le_bytes());
            put(&mut row, 8, &first.to_le_bytes());
            put(&mut row, 16, &last.to_le_bytes());
            write_user(user, addr, &row)?;
        }
        SPECIFIC_CLOCK_DOMAINS if count == 0 => {}
        SPECIFIC_CLOCK_DOMAINS if count == 1 => {
            check_address(addr, row.len())?;
            user.read(addr, &mut row)?;
            if word(&row, 4) != CLOCK_DOMAIN_GPC {
                return Err(EINVAL);
            }
            put(&mut row, 0, &[0; 4]);
            put(&mut row, 8, &first.to_le_bytes());
            put(&mut row, 16, &last.to_le_bytes());
            write_user(user, addr, &row)?;
        }
        _ => return Err(EINVAL),
    }
    put(data, 4, &[0; 2]);
    put(data, 6, &u16::from(flags == 0 || count == 1).to_le_bytes());
    Ok(())
}

fn clock_points(data: &mut [u8], user: &mut impl UserMemory, points: &[u64]) -> Result<(), i32> {
    if points.is_empty() {
        return Err(EOPNOTSUPP);
    }
    if points.len() > MAX_VF_POINTS || word(data, 0) != 0 || word(data, 4) != CLOCK_DOMAIN_GPC {
        return Err(EINVAL);
    }
    let capacity = half(data, 8) as usize;
    if capacity == 0 {
        put(data, 8, &(points.len() as u16).to_le_bytes());
        put(data, 10, &[0; 6]);
        return Ok(());
    }
    if capacity < points.len() {
        return Err(EINVAL);
    }
    let mut payload = [0; MAX_VF_POINTS * 8];
    for (row, hz) in payload.chunks_exact_mut(8).zip(points) {
        row.copy_from_slice(&hz.to_le_bytes());
    }
    write_user(user, wide(data, 16), &payload[..points.len() * 8])?;
    put(data, 10, &(points.len() as u16).to_le_bytes());
    put(data, 12, &[0; 4]);
    Ok(())
}

fn clock_info(
    data: &mut [u8],
    user: &mut impl UserMemory,
    rates: [Option<u64>; 3],
) -> Result<(), i32> {
    if rates.iter().all(Option::is_none) {
        return Err(EOPNOTSUPP);
    }
    const ROW: usize = 16;
    let flags = word(data, 0);
    let supplied = half(data, 6);
    let addr = wide(data, 8);
    let count = match flags {
        0 if supplied == 0 => {
            put(data, 6, &1u16.to_le_bytes());
            return Ok(());
        }
        0 => 1,
        SPECIFIC_CLOCK_DOMAINS if supplied <= 3 => supplied,
        _ => return Err(EINVAL),
    };
    let mut payload = [0; ROW * 3];
    let payload = &mut payload[..usize::from(count) * ROW];
    if flags == SPECIFIC_CLOCK_DOMAINS && !payload.is_empty() {
        check_address(addr, payload.len())?;
        user.read(addr, payload)?;
    }
    for row in payload.chunks_exact_mut(ROW) {
        let (kind, domain) = if flags == 0 {
            (half(data, 4), CLOCK_DOMAIN_GPC)
        } else {
            (half(row, 2), word(row, 4))
        };
        if domain != CLOCK_DOMAIN_GPC || !(1..=3).contains(&kind) {
            return Err(EINVAL);
        }
        let rate = rates[usize::from(kind - 1)].ok_or(EOPNOTSUPP)?;
        put(row, 0, &[0; 2]);
        put(row, 2, &kind.to_le_bytes());
        put(row, 4, &domain.to_le_bytes());
        put(row, 8, &rate.to_le_bytes());
    }
    write_user(user, addr, payload)?;
    put(data, 6, &count.to_le_bytes());
    Ok(())
}

fn heap_params(data: &mut [u8], heaps: &[Heap]) -> Result<(), i32> {
    let mask = word(data, 0);
    if !mask.is_power_of_two() {
        return Err(EINVAL);
    }
    let heap = heaps.iter().find(|heap| heap.mask == mask).ok_or(EINVAL)?;
    data.fill(0);
    put(data, 0, &heap.mask.to_le_bytes());
    put(data, 4, &heap.flags.to_le_bytes());
    data[8] = u8::from(heap.contiguous);
    put(data, 16, &heap.total.to_le_bytes());
    put(data, 24, &heap.free.to_le_bytes());
    put(data, 32, &heap.largest_free_block.to_le_bytes());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: u64 = 0x1000;
    const FILL: u8 = 0xa5;

    struct Memory([u8; 1024]);

    impl Memory {
        fn new() -> Self {
            Self([FILL; 1024])
        }

        fn range(&mut self, address: u64, count: usize) -> Result<&mut [u8], i32> {
            let start =
                usize::try_from(address.checked_sub(BASE).ok_or(EFAULT)?).map_err(|_| EFAULT)?;
            self.0
                .get_mut(start..start.checked_add(count).ok_or(EFAULT)?)
                .ok_or(EFAULT)
        }
    }

    impl UserMemory for Memory {
        fn read(&mut self, address: u64, dst: &mut [u8]) -> Result<(), i32> {
            dst.copy_from_slice(self.range(address, dst.len())?);
            Ok(())
        }

        fn write(&mut self, address: u64, src: &[u8]) -> Result<(), i32> {
            self.range(address, src.len())?.copy_from_slice(src);
            Ok(())
        }
    }

    fn gpu(request: u32, data: &mut [u8], mem: &mut Memory) -> Result<(), i32> {
        ioctl(Endpoint::Gpu, request, data, mem, &Capabilities::GV11B)
    }

    #[test]
    fn exact_requests_and_endpoint_dispatch() {
        use Endpoint::*;
        // Compiled against the R32.6.1 UAPI headers with AArch64 Linux GCC.
        for (endpoint, request, expected, input, output) in [
            (Gpu, GET_CHARACTERISTICS, 0xc0104705, 16, 16),
            (Gpu, GET_TPC_MASKS, 0xc010470a, 16, 16),
            (Gpu, GET_FBP_L2_MASKS, 0xc0104726, 16, 16),
            (Gpu, NUM_VSMS, 0xc0084712, 8, 8),
            (Gpu, VSMS_MAPPING, 0xc0084713, 8, 8),
            (Gpu, ZCULL_GET_CTX_SIZE, 0x80044701, 0, 4),
            (Gpu, ZCULL_GET_INFO, 0x80284702, 0, 40),
            (Gpu, GET_ENGINE_INFO, 0xc010471a, 16, 16),
            (Gpu, CLK_GET_RANGE, 0xc010471c, 16, 16),
            (Gpu, CLK_GET_VF_POINTS, 0xc018471d, 24, 24),
            (Gpu, CLK_GET_INFO, 0xc010471e, 16, 16),
            (Host, HOST_GET_VERSION, 0x80044807, 0, 4),
            (Host, HOST_GET_CHARACTERISTICS, 0xc010480e, 16, 16),
            (Nvmap, NVMAP_GET_AVAILABLE_HEAPS, 0x80084e19, 0, 8),
            (Nvmap, NVMAP_QUERY_HEAP_PARAMS, 0x80284e69, 40, 40),
        ] {
            assert_eq!(request, expected);
            assert_eq!(sizes(endpoint, request), Ok((input, output)));
            assert_eq!(sizes(endpoint, request ^ (1 << 16)), Err(ENOTTY));
            assert_eq!(sizes(endpoint, request ^ (1 << 30)), Err(ENOTTY));
        }
        assert_eq!(sizes(Nvmap, GET_CHARACTERISTICS), Err(ENOTTY));
        assert_eq!(sizes(Gpu, 0xc0104708), Err(ENOTTY)); // ALLOC_AS
        assert_eq!(sizes(Host, 0x80084810), Err(ENOTTY)); // POLL_FD_CREATE
        assert_eq!(
            gpu(ZCULL_GET_INFO, &mut [0; 39], &mut Memory::new()),
            Err(EFAULT)
        );
    }

    #[test]
    fn characteristics_reports_full_size_and_copies_only_the_requested_prefix() {
        let mut mem = Memory::new();
        let mut args = [0; MAX];
        put(&mut args, 8, &u64::MAX.to_le_bytes());
        gpu(GET_CHARACTERISTICS, &mut args, &mut mem).unwrap(); // Zero size ignores pointer.
        assert_eq!(wide(&args, 0), GPU_CHARACTERISTICS_LEN as u64);
        assert_eq!(mem.0, [FILL; 1024]);

        put(&mut args, 0, &20u64.to_le_bytes());
        put(&mut args, 8, &BASE.to_le_bytes());
        gpu(GET_CHARACTERISTICS, &mut args, &mut mem).unwrap();
        assert_eq!(
            (word(&mem.0, 0), word(&mem.0, 4), word(&mem.0, 8)),
            (0x150, 0xb, 0xa2)
        );
        assert_eq!(word(&mem.0, 16), 524_288);
        assert_eq!(mem.0[20], FILL);

        let mut caps = Capabilities::GV11B;
        caps.flags = 1 << 20;
        caps.va_bits = 39;
        caps.big_page_size = 65_536;
        caps.levels.channel = 107;
        ioctl(
            Endpoint::Gpu,
            GET_CHARACTERISTICS,
            &mut args,
            &mut mem,
            &caps,
        )
        .unwrap();
        assert_eq!(word(&mem.0, 40), 65_536);
        assert_eq!(word(&mem.0, 48), 47);
        assert_eq!(word(&mem.0, 168), 32);
        assert_eq!(word(&mem.0, 180), 2048);
        assert_eq!(word(&mem.0, 184), 56);
        assert_eq!(wide(&mem.0, 56), 1 << 20);
        assert_eq!(word(&mem.0, 72), 0xc3c0);
        assert_eq!(half(&mem.0, 108), u16::MAX);
        assert_eq!(half(&mem.0, 110), 107);
        assert_eq!(mem.0[114], 39);
        assert_eq!(&mem.0[148..156], b"gv11b\0\0\0");
        assert_eq!(wide(&mem.0, 192), 1_377_000_000);
        assert_eq!(mem.0[GPU_CHARACTERISTICS_LEN], FILL);

        put(&mut args, 8, &u64::MAX.to_le_bytes());
        assert_eq!(gpu(GET_CHARACTERISTICS, &mut args, &mut mem), Err(EFAULT));
    }

    #[test]
    fn topology_matches_xavier_and_engine_truncation_uses_whole_rows() {
        let mut mem = Memory::new();
        let mut data = [0; MAX];
        put(&mut data, 0, &17u32.to_le_bytes());
        put(&mut data, 8, &BASE.to_le_bytes());
        gpu(GET_ENGINE_INFO, &mut data, &mut mem).unwrap();
        assert_eq!(word(&data, 0), 64);
        assert_eq!(&mem.0[..16], &[0; 16]);
        assert_eq!(mem.0[16], FILL);
        gpu(GET_ENGINE_INFO, &mut data, &mut mem).unwrap();
        assert_eq!(
            (word(&mem.0, 48), word(&mem.0, 52), word(&mem.0, 56)),
            (2, 2, 1)
        );

        put(&mut data, 0, &1u32.to_le_bytes());
        mem.0.fill(FILL);
        gpu(GET_TPC_MASKS, &mut data, &mut mem).unwrap();
        assert_eq!(word(&data, 0), 4);
        assert_eq!(&mem.0[..4], &[0xf, FILL, FILL, FILL]);
        gpu(GET_FBP_L2_MASKS, &mut data, &mut mem).unwrap();
        assert_eq!(word(&mem.0, 0), 3);

        gpu(NUM_VSMS, &mut data, &mut mem).unwrap();
        assert_eq!(word(&data, 0), 8);
        put(&mut data, 0, &BASE.to_le_bytes());
        gpu(VSMS_MAPPING, &mut data, &mut mem).unwrap();
        assert_eq!(
            &mem.0[..16],
            &[0, 3, 0, 3, 0, 1, 0, 1, 0, 2, 0, 2, 0, 0, 0, 0]
        );
        put(&mut data, 0, &0u64.to_le_bytes());
        assert_eq!(gpu(VSMS_MAPPING, &mut data, &mut mem), Err(EFAULT));

        gpu(ZCULL_GET_CTX_SIZE, &mut data, &mut mem).unwrap();
        assert_eq!(word(&data, 0), 164_352);
        gpu(ZCULL_GET_INFO, &mut data, &mut mem).unwrap();
        assert_eq!(
            (word(&data, 0), word(&data, 4), word(&data, 12)),
            (64, 32, 5120)
        );
    }

    #[test]
    fn clock_queries_negotiate_counts_and_require_live_rates_for_get_info() {
        let mut data = [0; MAX];
        let mut mem = Memory::new();
        gpu(CLK_GET_RANGE, &mut data, &mut mem).unwrap();
        assert_eq!(half(&data, 6), 1);
        put(&mut data, 8, &BASE.to_le_bytes());
        gpu(CLK_GET_RANGE, &mut data, &mut mem).unwrap();
        assert_eq!(
            (word(&mem.0, 4), wide(&mem.0, 8), wide(&mem.0, 16)),
            (1, 114_000_000, 1_377_000_000)
        );
        put(&mut data, 0, &1u32.to_le_bytes());
        gpu(CLK_GET_RANGE, &mut data, &mut mem).unwrap();
        put(&mut mem.0, 4, &0u32.to_le_bytes()); // MCLK is not enumerated.
        assert_eq!(gpu(CLK_GET_RANGE, &mut data, &mut mem), Err(EINVAL));

        data.fill(0);
        put(&mut data, 4, &1u32.to_le_bytes());
        gpu(CLK_GET_VF_POINTS, &mut data, &mut mem).unwrap();
        assert_eq!((half(&data, 8), half(&data, 10)), (14, 0));
        put(&mut data, 16, &BASE.to_le_bytes());
        put(&mut data, 8, &13u16.to_le_bytes());
        assert_eq!(gpu(CLK_GET_VF_POINTS, &mut data, &mut mem), Err(EINVAL));
        put(&mut data, 8, &14u16.to_le_bytes());
        gpu(CLK_GET_VF_POINTS, &mut data, &mut mem).unwrap();
        assert_eq!((half(&data, 10), wide(&mem.0, 104)), (14, 1_377_000_000));

        data.fill(0);
        assert_eq!(gpu(CLK_GET_INFO, &mut data, &mut mem), Err(EOPNOTSUPP));
        let mut caps = Capabilities::GV11B;
        caps.clock_state_hz[1] = Some(522_000_000);
        ioctl(Endpoint::Gpu, CLK_GET_INFO, &mut data, &mut mem, &caps).unwrap();
        assert_eq!(half(&data, 6), 1);
        put(&mut data, 4, &2u16.to_le_bytes());
        put(&mut data, 8, &BASE.to_le_bytes());
        ioctl(Endpoint::Gpu, CLK_GET_INFO, &mut data, &mut mem, &caps).unwrap();
        assert_eq!(
            (half(&mem.0, 2), word(&mem.0, 4), wide(&mem.0, 8)),
            (2, 1, 522_000_000)
        );
    }

    #[test]
    fn host_and_heap_queries_use_runtime_snapshots() {
        let heaps = [Heap {
            mask: 1 << 28,
            flags: 5,
            contiguous: true,
            total: 0x4000,
            free: 0x3000,
            largest_free_block: 0x2000,
        }];
        let mut caps = Capabilities::GV11B;
        caps.heaps = &heaps;
        caps.host.flags = 2;
        caps.host.syncpoints = 704;
        let mut data = [FILL; MAX];
        let mut mem = Memory::new();
        ioctl(Endpoint::Host, HOST_GET_VERSION, &mut data, &mut mem, &caps).unwrap();
        assert_eq!(word(&data, 0), 2);
        put(&mut data, 0, &32u64.to_le_bytes());
        put(&mut data, 8, &BASE.to_le_bytes());
        ioctl(
            Endpoint::Host,
            HOST_GET_CHARACTERISTICS,
            &mut data,
            &mut mem,
            &caps,
        )
        .unwrap();
        assert_eq!(
            (wide(&mem.0, 0), word(&mem.0, 12), mem.0[32]),
            (2, 704, FILL)
        );
        ioctl(
            Endpoint::Nvmap,
            NVMAP_GET_AVAILABLE_HEAPS,
            &mut data,
            &mut mem,
            &caps,
        )
        .unwrap();
        assert_eq!(wide(&data, 0), 1 << 28);
        ioctl(
            Endpoint::Nvmap,
            NVMAP_QUERY_HEAP_PARAMS,
            &mut data,
            &mut mem,
            &caps,
        )
        .unwrap();
        assert_eq!((word(&data, 4), data[8], &data[9..16]), (5, 1, &[0; 7][..]));
        assert_eq!(
            (wide(&data, 16), wide(&data, 24), wide(&data, 32)),
            (0x4000, 0x3000, 0x2000)
        );
        put(&mut data, 0, &((1u32 << 28) | 1).to_le_bytes());
        assert_eq!(
            ioctl(
                Endpoint::Nvmap,
                NVMAP_QUERY_HEAP_PARAMS,
                &mut data,
                &mut mem,
                &caps
            ),
            Err(EINVAL)
        );
    }
}
