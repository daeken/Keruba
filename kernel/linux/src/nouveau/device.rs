//! Nouveau LP64 device and channel discovery on one open file description.
//!
//! The dispatcher owns user-memory copies and serializes each call. The channel
//! backend owns hardware binding, power, and teardown.
//!
//! ABI references:
//! https://github.com/torvalds/linux/blob/4282ca8931bb8199f569bb2bb46752b22b6b31f4/include/uapi/drm/nouveau_drm.h
//! https://github.com/torvalds/linux/blob/4282ca8931bb8199f569bb2bb46752b22b6b31f4/drivers/gpu/drm/nouveau/nouveau_abi16.c
//! https://gitlab.freedesktop.org/mesa/mesa/-/blob/mesa-25.0.7/src/nouveau/drm/nvif/ioctl.h
//! https://gitlab.freedesktop.org/mesa/mesa/-/blob/mesa-25.0.7/src/nouveau/winsys/nouveau_context.c

extern crate alloc;

use self::alloc::vec::Vec;

const ENOENT: i32 = 2;
const ENOMEM: i32 = 12;
const EBUSY: i32 = 16;
const EEXIST: i32 = 17;
const EINVAL: i32 = 22;
const ENOTTY: i32 = 25;
const ENOSYS: i32 = 38;

const NVIF_NR: u32 = 0x47;
const NVIF_HEADER: usize = 24;
const CLASS_HEADER: usize = NVIF_HEADER + 8;
const CLASS_ROW: usize = 8;
const NEW_OBJECT: usize = NVIF_HEADER + 32;
const NEW_DEVICE: usize = NEW_OBJECT + 16;
const INFO_HEADER: usize = NVIF_HEADER + 8;
const INFO_DEVICE: usize = INFO_HEADER + 104;

const PAGE: u64 = 4096;
pub const VA_END: u64 = 1 << 40;
pub const MAX: usize = CLASS_HEADER + u8::MAX as usize * CLASS_ROW;

pub const GETPARAM: u32 = ioctl_code(3, 0x40, 16);
pub const CHANNEL_ALLOC: u32 = ioctl_code(3, 0x42, 88);
pub const CHANNEL_FREE: u32 = ioctl_code(1, 0x43, 4);
pub const VM_INIT: u32 = ioctl_code(3, 0x50, 16);
pub const VM_INIT_WRITE: u32 = ioctl_code(1, 0x50, 16);

const fn ioctl_code(direction: u32, number: u32, size: usize) -> u32 {
    (direction << 30) | ((size as u32) << 16) | ((b'd' as u32) << 8) | number
}

fn is_nvif(request: u32) -> bool {
    request & 0xffff == ioctl_code(0, NVIF_NR, 0)
}

/// Exact input and output lengths. Linux copies the complete NVIF envelope
/// back on success even when libdrm encoded it as a write-only request.
pub fn sizes(request: u32) -> Result<(usize, usize), i32> {
    let n = ((request >> 16) & 0x3fff) as usize;
    match request {
        GETPARAM | CHANNEL_ALLOC | VM_INIT => Ok((n, n)),
        CHANNEL_FREE | VM_INIT_WRITE => Ok((n, 0)),
        _ if is_nvif(request) => {
            if !(NVIF_HEADER..=MAX).contains(&n) {
                return Err(EINVAL);
            }
            Ok((n, n))
        }
        _ => Err(ENOTTY),
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Engine {
    Graphics,
    Copy,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Class {
    pub id: i32,
    pub min_version: i16,
    pub max_version: i16,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Identity {
    pub platform: u8,
    pub chipset: u16,
    pub revision: u8,
    pub family: u8,
    pub chip: [u8; 16],
    pub name: [u8; 64],
    pub pci_vendor: u16,
    pub pci_device: u16,
    pub bus_type: u8,
}

/// Actual device properties supplied by the owner of the render endpoint.
/// The class lists describe what allocate() can provide on each engine.
pub struct Config<'a> {
    pub identity: Identity,
    pub vram_size: u64,
    pub vram_usable: u64,
    pub gart_available: u64,
    pub vram_used: Option<u64>,
    pub graph_units: u64,
    pub timer_ns: Option<u64>,
    pub exec_push_max: Option<u32>,
    pub vram_bar_size: Option<u64>,
    pub has_bo_usage: bool,
    pub has_pageflip: bool,
    pub has_vma_tilemode: bool,
    pub graphics_classes: &'a [Class],
    pub copy_classes: &'a [Class],
}

impl Config<'_> {
    fn classes(&self, engine: Engine) -> &[Class] {
        match engine {
            Engine::Graphics => self.graphics_classes,
            Engine::Copy => self.copy_classes,
        }
    }

    fn parameter(&self, param: u64) -> Result<u64, i32> {
        match param {
            3 => Some(self.identity.pci_vendor.into()),
            4 => Some(self.identity.pci_device.into()),
            5 => Some(self.identity.bus_type.into()),
            8 => Some(self.vram_usable),
            9 => Some(self.gart_available),
            11 => Some(self.identity.chipset.into()),
            12 => Some(0), // Obsolete VM VRAM base.
            13 => Some(self.graph_units),
            14 => self.timer_ns,
            15 => Some(self.has_bo_usage.into()),
            16 => Some(self.has_pageflip.into()),
            17 => self.exec_push_max.map(u64::from),
            18 => self.vram_bar_size,
            19 => self.vram_used,
            20 => Some(self.has_vma_tilemode.into()),
            _ => None,
        }
        .ok_or(EINVAL)
    }
}

/// The kernel-managed portion of an initialized GPU VA space, end exclusive.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct VmWindow {
    pub kernel_start: u64,
    pub kernel_end: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ChannelRequest {
    pub engine: Engine,
    pub vm: Option<VmWindow>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Channel {
    pub id: u16,
    pub pushbuf_domains: u32,
    pub notifier_handle: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct EngineObject {
    pub id: u64,
    pub token: u64,
    pub handle: u32,
    pub class: i32,
}

/// Backend operations commit atomically on success. allocate() returns an ID
/// distinct from every live channel. free() retires the channel and its child
/// objects. A failed call retains its previous state.
pub trait Channels {
    fn allocate(&mut self, request: ChannelRequest) -> Result<Channel, i32>;
    fn free(&mut self, channel: Channel) -> Result<(), i32>;
    fn create_object(&mut self, channel: Channel, object: EngineObject) -> Result<(), i32>;
    fn delete_object(&mut self, channel: Channel, object: EngineObject) -> Result<(), i32>;
}

enum Vm {
    Fresh,
    Legacy,
    Managed(VmWindow),
}

#[derive(Clone, Copy)]
enum Object {
    Device(u64),
    Engine {
        channel: Channel,
        object: EngineObject,
    },
}

impl Object {
    fn id(self) -> u64 {
        match self {
            Self::Device(id) => id,
            Self::Engine { object, .. } => object.id,
        }
    }
}

/// Keep one instance per open file description, shared by duplicated FDs.
pub struct Device {
    vm: Vm,
    channels: Vec<(Channel, Engine)>,
    objects: Vec<Object>,
}

impl Default for Device {
    fn default() -> Self {
        Self::new()
    }
}

impl Device {
    pub const fn new() -> Self {
        Self {
            vm: Vm::Fresh,
            channels: Vec::new(),
            objects: Vec::new(),
        }
    }

    pub fn vm(&self) -> Option<VmWindow> {
        match self.vm {
            Vm::Managed(vm) => Some(vm),
            _ => None,
        }
    }

    pub fn channel(&self) -> Option<Channel> {
        self.channels.first().map(|&(channel, _)| channel)
    }

    pub fn has_channel(&self, id: u32) -> bool {
        self.channel_for(id.into()).is_some()
    }

    /// Call once a GEM creation or import succeeds, even if it is later closed.
    pub fn mark_gem_allocated(&mut self) {
        if matches!(self.vm, Vm::Fresh) {
            self.vm = Vm::Legacy;
        }
    }

    /// Retire all channels independently and keep any failed retirements for
    /// retry. The open description is reset once all channels have retired.
    pub fn close(&mut self, channels: &mut impl Channels) -> Result<(), i32> {
        let mut index = 0;
        let mut first_error = None;
        while index < self.channels.len() {
            if let Err(err) = self.release_channel(index, channels) {
                first_error.get_or_insert(err);
                index += 1;
            }
        }
        if let Some(err) = first_error {
            return Err(err);
        }
        *self = Self::new();
        Ok(())
    }

    /// Pass exactly the input length returned by sizes(). The dispatcher
    /// should validate the writable reply range before a mutating call.
    pub fn ioctl(
        &mut self,
        request: u32,
        data: &mut [u8],
        config: &Config<'_>,
        channels: &mut impl Channels,
    ) -> Result<(), i32> {
        let (size, _) = sizes(request)?;
        if data.len() != size {
            return Err(EINVAL);
        }
        match request {
            GETPARAM => {
                let value = config.parameter(read64(data, 0))?;
                put64(data, 8, value);
                Ok(())
            }
            VM_INIT | VM_INIT_WRITE => self.init_vm(data),
            CHANNEL_ALLOC => self.allocate_channel(data, config, channels),
            CHANNEL_FREE => self.free_channel(data, channels),
            _ => self.nvif(data, config, channels),
        }
    }

    fn init_vm(&mut self, data: &[u8]) -> Result<(), i32> {
        let kernel_start = read64(data, 0);
        let length = read64(data, 8);
        let kernel_end = kernel_start.checked_add(length).ok_or(EINVAL)?;
        if length == 0
            || kernel_end > VA_END
            || !kernel_start.is_multiple_of(PAGE)
            || !length.is_multiple_of(PAGE)
        {
            return Err(EINVAL);
        }
        match self.vm {
            Vm::Fresh => {
                self.vm = Vm::Managed(VmWindow {
                    kernel_start,
                    kernel_end,
                });
                Ok(())
            }
            Vm::Legacy => Err(ENOSYS),
            Vm::Managed(_) => Err(EBUSY),
        }
    }

    fn allocate_channel(
        &mut self,
        data: &mut [u8],
        config: &Config<'_>,
        channels: &mut impl Channels,
    ) -> Result<(), i32> {
        let engine = match (read32(data, 0), read32(data, 4)) {
            (0, 0) | (u32::MAX, 1) => Engine::Graphics,
            (u32::MAX, 0x30) => Engine::Copy,
            (u32::MAX, _) => return Err(ENOSYS),
            _ => return Err(EINVAL),
        };
        if config.classes(engine).is_empty() {
            return Err(ENOSYS);
        }
        self.channels.try_reserve(1).map_err(|_| ENOMEM)?;
        let channel = channels.allocate(ChannelRequest {
            engine,
            vm: self.vm(),
        })?;
        // A duplicate violates the backend contract. Leave the original
        // owner intact since freeing this ID could retire that channel.
        if self.has_channel(channel.id.into()) {
            return Err(EBUSY);
        }
        self.channels.push((channel, engine));
        if matches!(self.vm, Vm::Fresh) {
            self.vm = Vm::Legacy;
        }

        data.fill(0);
        put32(data, 8, channel.id.into());
        put32(data, 12, channel.pushbuf_domains);
        put32(data, 16, channel.notifier_handle);
        Ok(())
    }

    fn free_channel(&mut self, data: &[u8], channels: &mut impl Channels) -> Result<(), i32> {
        let id = u64::from(read32(data, 0));
        let index = self.channel_index(id).ok_or(ENOENT)?;
        self.release_channel(index, channels)
    }

    fn release_channel(&mut self, index: usize, channels: &mut impl Channels) -> Result<(), i32> {
        let (channel, _) = self.channels[index];
        channels.free(channel)?;
        self.channels.remove(index);
        self.objects.retain(
            |entry| !matches!(entry, Object::Engine { channel: owner, .. } if *owner == channel),
        );
        Ok(())
    }

    fn object_index(&self, id: u64) -> Option<usize> {
        self.objects.iter().position(|object| object.id() == id)
    }

    fn channel_index(&self, id: u64) -> Option<usize> {
        self.channels
            .iter()
            .position(|(channel, _)| id == u64::from(channel.id))
    }

    fn channel_for(&self, id: u64) -> Option<(Channel, Engine)> {
        self.channel_index(id).map(|index| self.channels[index])
    }

    fn nvif(
        &mut self,
        data: &mut [u8],
        config: &Config<'_>,
        channels: &mut impl Channels,
    ) -> Result<(), i32> {
        let route = data[7];
        if data[0] != 0 || !matches!(route, 0 | 0xff) {
            return Err(EINVAL);
        }
        match data[1] {
            1 => self.list_classes(data, config),
            2 => self.new_object(data, config, channels),
            3 => self.delete_object(data, channels),
            4 => self.device_info(data, config),
            _ => Err(EINVAL),
        }
    }

    fn list_classes(&self, data: &mut [u8], config: &Config<'_>) -> Result<(), i32> {
        if data.len() < CLASS_HEADER || data[7] != 0xff || data[NVIF_HEADER] != 0 {
            return Err(EINVAL);
        }
        let count = usize::from(data[NVIF_HEADER + 1]);
        if data.len() != CLASS_HEADER + count * CLASS_ROW {
            return Err(EINVAL);
        }
        let (_, engine) = self.channel_for(read64(data, 8)).ok_or(EINVAL)?;
        let classes = config.classes(engine);
        let total = u8::try_from(classes.len()).map_err(|_| EINVAL)?;
        data[NVIF_HEADER..].fill(0);
        data[NVIF_HEADER + 1] = total;
        for (row, class) in data[CLASS_HEADER..]
            .chunks_exact_mut(CLASS_ROW)
            .zip(classes)
        {
            row[..4].copy_from_slice(&class.id.to_le_bytes());
            row[4..6].copy_from_slice(&class.min_version.to_le_bytes());
            row[6..8].copy_from_slice(&class.max_version.to_le_bytes());
        }
        Ok(())
    }

    fn new_object(
        &mut self,
        data: &[u8],
        config: &Config<'_>,
        channels: &mut impl Channels,
    ) -> Result<(), i32> {
        let root = data[7] == 0;
        let expected = if root { NEW_DEVICE } else { NEW_OBJECT };
        if data.len() != expected || data[NVIF_HEADER] != 0 {
            return Err(EINVAL);
        }
        let object = EngineObject {
            token: read64(data, 32),
            id: read64(data, 40),
            handle: read32(data, 48),
            class: read32(data, 52) as i32,
        };
        // NEW.object is the open file's DEL lookup key. NEW.handle belongs
        // to the channel, so other channels may use the same handle.
        if self.object_index(object.id).is_some() {
            return Err(EEXIST);
        }

        let entry = if root {
            if read64(data, 16) != 0
                || object.class != 0x80
                || object.handle != 0
                || data[NEW_OBJECT] != 0
                || read64(data, NEW_OBJECT + 8) != u64::MAX
            {
                return Err(EINVAL);
            }
            Object::Device(object.id)
        } else {
            let (channel, engine) = self.channel_for(read64(data, 8)).ok_or(EINVAL)?;
            if !config
                .classes(engine)
                .iter()
                .any(|class| class.id == object.class)
            {
                return Err(EINVAL);
            }
            Object::Engine { channel, object }
        };
        self.objects.try_reserve(1).map_err(|_| ENOMEM)?;
        if let Object::Engine { channel, object } = entry {
            channels.create_object(channel, object)?;
        }
        self.objects.push(entry);
        Ok(())
    }

    fn delete_object(&mut self, data: &[u8], channels: &mut impl Channels) -> Result<(), i32> {
        if data.len() != NVIF_HEADER || data[7] != 0 {
            return Err(EINVAL);
        }
        if let Some(index) = self.object_index(read64(data, 16)) {
            if let Object::Engine { channel, object } = self.objects[index] {
                channels.delete_object(channel, object)?;
            }
            self.objects.swap_remove(index);
        }
        Ok(())
    }

    fn device_info(&self, data: &mut [u8], config: &Config<'_>) -> Result<(), i32> {
        if data.len() != INFO_DEVICE
            || data[7] != 0
            || data[NVIF_HEADER] != 0
            || data[NVIF_HEADER + 1] != 0
            || data[INFO_HEADER] != 0
        {
            return Err(EINVAL);
        }
        let index = self.object_index(read64(data, 16)).ok_or(EINVAL)?;
        if !matches!(self.objects[index], Object::Device(_)) {
            return Err(EINVAL);
        }

        let identity = &config.identity;
        let info = &mut data[INFO_HEADER..];
        info.fill(0);
        info[1] = identity.platform;
        info[2..4].copy_from_slice(&identity.chipset.to_le_bytes());
        info[4] = identity.revision;
        info[5] = identity.family;
        put64(info, 8, config.vram_size);
        put64(info, 16, config.vram_usable);
        info[24..40].copy_from_slice(&identity.chip);
        info[40..104].copy_from_slice(&identity.name);
        Ok(())
    }
}

fn read32(data: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(data[offset..offset + 4].try_into().unwrap())
}

fn read64(data: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes(data[offset..offset + 8].try_into().unwrap())
}

fn put32(data: &mut [u8], offset: usize, value: u32) {
    data[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn put64(data: &mut [u8], offset: usize, value: u64) {
    data[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
}

#[cfg(test)]
mod tests {
    extern crate std;
    use self::std::vec::Vec;
    use super::*;

    const GPU_CLASSES: [Class; 5] = [
        class(0x902d),
        class(0xa140),
        class(0xc397),
        class(0xc3c0),
        class(0xc3b5),
    ];
    const COPY_CLASSES: [Class; 1] = [class(0xc3b5)];

    const fn class(id: i32) -> Class {
        Class {
            id,
            min_version: -1,
            max_version: -1,
        }
    }

    fn config() -> Config<'static> {
        let mut chip = [0; 16];
        chip[..5].copy_from_slice(b"GV11B");
        let mut name = [0; 64];
        name[..11].copy_from_slice(b"GV11B Tegra");
        Config {
            identity: Identity {
                platform: 4,
                chipset: 0x15b,
                revision: 1,
                family: 0x0b,
                chip,
                name,
                pci_vendor: 0,
                pci_device: 0,
                bus_type: 3,
            },
            vram_size: 0,
            vram_usable: 0,
            gart_available: 32 << 20,
            vram_used: None,
            graph_units: (4 << 8) | 1,
            timer_ns: Some(30_000),
            exec_push_max: Some(64),
            vram_bar_size: None,
            has_bo_usage: true,
            has_pageflip: false,
            has_vma_tilemode: true,
            graphics_classes: &GPU_CLASSES,
            copy_classes: &COPY_CLASSES,
        }
    }

    const fn channel(id: u16) -> Channel {
        Channel {
            id,
            pushbuf_domains: 4,
            notifier_handle: 7,
        }
    }

    const CHANNEL: Channel = channel(0);

    #[derive(Clone, Copy, Debug, Eq, PartialEq)]
    enum Operation {
        Allocate(ChannelRequest),
        Free(Channel),
        Create(Channel, EngineObject),
        Delete(Channel, EngineObject),
    }

    #[derive(Default)]
    struct Mock {
        operations: Vec<Operation>,
        fault: Option<i32>,
        active: Vec<u16>,
    }

    impl Mock {
        fn record(&mut self, op: Operation) -> Result<(), i32> {
            self.operations.push(op);
            self.fault.take().map_or(Ok(()), Err)
        }
    }

    impl Channels for Mock {
        fn allocate(&mut self, request: ChannelRequest) -> Result<Channel, i32> {
            self.record(Operation::Allocate(request))?;
            let id = (0..=u16::MAX)
                .find(|id| !self.active.contains(id))
                .ok_or(ENOMEM)?;
            self.active.push(id);
            Ok(channel(id))
        }

        fn free(&mut self, channel: Channel) -> Result<(), i32> {
            self.record(Operation::Free(channel))?;
            let index = self.active.iter().position(|&id| id == channel.id).unwrap();
            self.active.swap_remove(index);
            Ok(())
        }

        fn create_object(&mut self, channel: Channel, object: EngineObject) -> Result<(), i32> {
            self.record(Operation::Create(channel, object))
        }

        fn delete_object(&mut self, channel: Channel, object: EngineObject) -> Result<(), i32> {
            self.record(Operation::Delete(channel, object))
        }
    }

    fn vm_request(start: u64, size: u64) -> [u8; 16] {
        let mut data = [0; 16];
        put64(&mut data, 0, start);
        put64(&mut data, 8, size);
        data
    }

    fn device_new(token: u64) -> [u8; NEW_DEVICE] {
        let mut data = [0; NEW_DEVICE];
        data[1] = 2;
        data[6] = 0xff;
        put64(&mut data, 32, token);
        put64(&mut data, 40, token);
        put32(&mut data, 52, 0x80);
        put64(&mut data, 64, u64::MAX);
        data
    }

    fn device_info(token: u64) -> [u8; INFO_DEVICE] {
        let mut data = [0; INFO_DEVICE];
        data[1] = 4;
        data[6] = 0xff;
        put64(&mut data, 16, token);
        data
    }

    fn engine_new(object: EngineObject) -> [u8; NEW_OBJECT] {
        engine_new_for(CHANNEL.id, object)
    }

    fn engine_new_for(id: u16, object: EngineObject) -> [u8; NEW_OBJECT] {
        let mut data = [0; NEW_OBJECT];
        data[1] = 2;
        data[7] = 0xff;
        put64(&mut data, 8, id.into());
        put64(&mut data, 32, object.token);
        put64(&mut data, 40, object.id);
        put32(&mut data, 48, object.handle);
        put32(&mut data, 52, object.class as u32);
        data
    }

    fn object_delete(token: u64) -> [u8; NVIF_HEADER] {
        let mut data = [0; NVIF_HEADER];
        data[1] = 3;
        data[6] = 0xff;
        put64(&mut data, 16, token);
        data
    }

    const DEVICE_NEW: u32 = 0x4048_6447;
    const DEVICE_INFO: u32 = 0xc088_6447;
    const ENGINE_NEW: u32 = 0x4038_6447;
    const OBJECT_DELETE: u32 = 0x4018_6447;
    const SCLASS_16: u32 = 0xc0a0_6447;
    const OBJECT: EngineObject = EngineObject {
        id: 0x1234,
        token: 0x5678,
        handle: 0xbeef_003d,
        class: 0xc397,
    };

    #[test]
    fn aarch64_request_words_and_copy_lengths_match_libdrm() {
        assert_eq!(GETPARAM, 0xc010_6440);
        assert_eq!(CHANNEL_ALLOC, 0xc058_6442);
        assert_eq!(CHANNEL_FREE, 0x4004_6443);
        assert_eq!(VM_INIT, 0xc010_6450);
        assert_eq!(VM_INIT_WRITE, 0x4010_6450);
        assert_eq!(sizes(GETPARAM), Ok((16, 16)));
        assert_eq!(sizes(CHANNEL_ALLOC), Ok((88, 88)));
        assert_eq!(sizes(CHANNEL_FREE), Ok((4, 0)));
        assert_eq!(sizes(VM_INIT), Ok((16, 16)));
        assert_eq!(sizes(VM_INIT_WRITE), Ok((16, 0)));
        assert_eq!(sizes(DEVICE_NEW), Ok((72, 72)));
        assert_eq!(sizes(DEVICE_INFO), Ok((136, 136)));
        assert_eq!(sizes(SCLASS_16), Ok((160, 160)));
        assert_eq!(sizes(ENGINE_NEW), Ok((56, 56)));
        assert_eq!(sizes(OBJECT_DELETE), Ok((24, 24)));
        assert_eq!(sizes(ioctl_code(3, NVIF_NR, 23)), Err(EINVAL));
        assert_eq!(sizes(ioctl_code(3, NVIF_NR, MAX + 1)), Err(EINVAL));
        assert_eq!(sizes(GETPARAM ^ 1 << 16), Err(ENOTTY));
    }

    #[test]
    fn stock_mesa_can_enumerate_then_release_its_temporary_gr_channel() {
        let mut dev = Device::new();
        let mut hw = Mock::default();
        let cfg = config();
        let start = 1 << 39;
        let token = 0x3456;
        let mut init = vm_request(start, start);
        dev.ioctl(VM_INIT_WRITE, &mut init, &cfg, &mut hw).unwrap();
        assert_eq!(
            dev.vm(),
            Some(VmWindow {
                kernel_start: start,
                kernel_end: VA_END,
            })
        );
        dev.ioctl(DEVICE_NEW, &mut device_new(token), &cfg, &mut hw)
            .unwrap();
        let mut info = device_info(token);
        info[INFO_HEADER + 1..].fill(0xff);
        dev.ioctl(DEVICE_INFO, &mut info, &cfg, &mut hw).unwrap();
        assert_eq!(
            &info[INFO_HEADER..INFO_HEADER + 8],
            &[0, 4, 0x5b, 1, 1, 0x0b, 0, 0]
        );
        assert_eq!(read64(&info, INFO_HEADER + 16), 0);
        assert_eq!(&info[INFO_HEADER + 24..INFO_HEADER + 29], b"GV11B");

        let mut channel = [0; 88];
        dev.ioctl(CHANNEL_ALLOC, &mut channel, &cfg, &mut hw)
            .unwrap();
        assert_eq!(
            (
                read32(&channel, 8),
                read32(&channel, 12),
                read32(&channel, 16)
            ),
            (0, 4, 7)
        );
        assert!(channel[20..].iter().all(|byte| *byte == 0));

        let mut classes = [0xaa; 160];
        classes[..CLASS_HEADER].fill(0);
        classes[1] = 1;
        classes[7] = 0xff;
        classes[25] = 16;
        dev.ioctl(SCLASS_16, &mut classes, &cfg, &mut hw).unwrap();
        assert_eq!(classes[25], 5);
        assert_eq!(
            &classes[48..56],
            &[0x97, 0xc3, 0, 0, 0xff, 0xff, 0xff, 0xff]
        );
        assert!(classes[72..].iter().all(|byte| *byte == 0));

        dev.ioctl(ENGINE_NEW, &mut engine_new(OBJECT), &cfg, &mut hw)
            .unwrap();
        dev.ioctl(OBJECT_DELETE, &mut object_delete(OBJECT.id), &cfg, &mut hw)
            .unwrap();
        dev.ioctl(CHANNEL_FREE, &mut [0; 4], &cfg, &mut hw).unwrap();
        assert_eq!(
            hw.operations,
            [
                Operation::Allocate(ChannelRequest {
                    engine: Engine::Graphics,
                    vm: dev.vm()
                }),
                Operation::Create(CHANNEL, OBJECT),
                Operation::Delete(CHANNEL, OBJECT),
                Operation::Free(CHANNEL),
            ]
        );
        assert_eq!(dev.channel(), None);
        assert_eq!(
            dev.ioctl(DEVICE_INFO, &mut device_info(token), &cfg, &mut hw),
            Ok(())
        );
    }

    #[test]
    fn parameters_are_from_the_config_and_unknown_queries_fail() {
        let mut dev = Device::new();
        let mut hw = Mock::default();
        let cfg = config();
        let mut data = [0; 16];
        for (request, expected) in [
            (4, 0),
            (5, 3),
            (9, 32 << 20),
            (11, 0x15b),
            (13, 0x401),
            (14, 30_000),
            (17, 64),
            (20, 1),
        ] {
            put64(&mut data, 0, request);
            assert_eq!(dev.ioctl(GETPARAM, &mut data, &cfg, &mut hw), Ok(()));
            assert_eq!(read64(&data, 8), expected);
        }
        for request in [18, 19, u64::MAX] {
            put64(&mut data, 0, request);
            assert_eq!(dev.ioctl(GETPARAM, &mut data, &cfg, &mut hw), Err(EINVAL));
        }
        assert!(hw.operations.is_empty());
    }

    #[test]
    fn vm_must_precede_gem_or_channel_and_rejects_out_of_range_reservations() {
        let mut dev = Device::new();
        let mut hw = Mock::default();
        let cfg = config();
        for (start, size) in [
            (0, 0),
            (1, PAGE),
            (PAGE, PAGE - 1),
            (VA_END, PAGE),
            (u64::MAX, PAGE),
        ] {
            assert_eq!(
                dev.ioctl(VM_INIT, &mut vm_request(start, size), &cfg, &mut hw),
                Err(EINVAL)
            );
        }
        assert_eq!(dev.vm(), None);
        dev.mark_gem_allocated();
        assert_eq!(
            dev.ioctl(VM_INIT, &mut vm_request(PAGE, PAGE), &cfg, &mut hw),
            Err(ENOSYS)
        );
        dev.close(&mut hw).unwrap();
        dev.ioctl(CHANNEL_ALLOC, &mut [0; 88], &cfg, &mut hw)
            .unwrap();
        dev.ioctl(CHANNEL_FREE, &mut [0; 4], &cfg, &mut hw).unwrap();
        assert_eq!(
            dev.ioctl(VM_INIT, &mut vm_request(PAGE, PAGE), &cfg, &mut hw),
            Err(ENOSYS)
        );
        dev.close(&mut hw).unwrap();
        dev.ioctl(VM_INIT, &mut vm_request(VA_END - PAGE, PAGE), &cfg, &mut hw)
            .unwrap();
        dev.mark_gem_allocated();
        assert_eq!(
            dev.ioctl(VM_INIT, &mut vm_request(PAGE, PAGE), &cfg, &mut hw),
            Err(EBUSY)
        );
        assert_eq!(dev.vm().unwrap().kernel_end, VA_END);
    }

    #[test]
    fn malformed_or_stale_nvif_requests_leave_backend_untouched() {
        let mut dev = Device::new();
        let mut hw = Mock::default();
        let cfg = config();
        assert_eq!(
            dev.ioctl(GETPARAM, &mut [0; 15], &cfg, &mut hw),
            Err(EINVAL)
        );
        assert_eq!(
            dev.ioctl(DEVICE_NEW, &mut [0; 71], &cfg, &mut hw),
            Err(EINVAL)
        );
        assert_eq!(
            dev.ioctl(DEVICE_INFO, &mut device_info(OBJECT.id), &cfg, &mut hw),
            Err(EINVAL)
        );
        assert_eq!(
            dev.ioctl(ENGINE_NEW, &mut engine_new(OBJECT), &cfg, &mut hw),
            Err(EINVAL)
        );
        assert_eq!(
            dev.ioctl(CHANNEL_FREE, &mut [0; 4], &cfg, &mut hw),
            Err(ENOENT)
        );
        dev.ioctl(DEVICE_NEW, &mut device_new(OBJECT.id), &cfg, &mut hw)
            .unwrap();
        assert_eq!(
            dev.ioctl(DEVICE_NEW, &mut device_new(OBJECT.id), &cfg, &mut hw),
            Err(EEXIST)
        );
        let mut bad = device_info(OBJECT.id);
        bad[25] = 1;
        assert_eq!(dev.ioctl(DEVICE_INFO, &mut bad, &cfg, &mut hw), Err(EINVAL));
        dev.ioctl(OBJECT_DELETE, &mut object_delete(OBJECT.id), &cfg, &mut hw)
            .unwrap();
        assert_eq!(
            dev.ioctl(DEVICE_INFO, &mut device_info(OBJECT.id), &cfg, &mut hw),
            Err(EINVAL)
        );
        assert!(hw.operations.is_empty());
    }

    #[test]
    fn class_query_reports_total_when_capacity_is_short_and_uses_channel_engine() {
        let mut dev = Device::new();
        let mut hw = Mock::default();
        let cfg = config();
        let mut channel = [0; 88];
        put32(&mut channel, 0, u32::MAX);
        put32(&mut channel, 4, 0x30);
        dev.ioctl(CHANNEL_ALLOC, &mut channel, &cfg, &mut hw)
            .unwrap();
        dev.ioctl(CHANNEL_ALLOC, &mut channel, &cfg, &mut hw)
            .unwrap();
        assert_eq!(read32(&channel, 8), 1);
        let mut classes = [0; CLASS_HEADER];
        classes[1] = 1;
        classes[7] = 0xff;
        let request = ioctl_code(3, NVIF_NR, CLASS_HEADER);
        dev.ioctl(request, &mut classes, &cfg, &mut hw).unwrap();
        assert_eq!(classes[25], 1);
        assert_eq!(dev.ioctl(request, &mut classes, &cfg, &mut hw), Err(EINVAL));
        classes[25] = 0;
        put64(&mut classes, 8, 1);
        dev.ioctl(request, &mut classes, &cfg, &mut hw).unwrap();
        assert_eq!(classes[25], 5);
        assert_eq!(
            dev.ioctl(ENGINE_NEW, &mut engine_new(OBJECT), &cfg, &mut hw),
            Err(EINVAL)
        );
        assert_eq!(
            hw.operations,
            [
                Operation::Allocate(ChannelRequest {
                    engine: Engine::Copy,
                    vm: None,
                }),
                Operation::Allocate(ChannelRequest {
                    engine: Engine::Graphics,
                    vm: None,
                }),
            ]
        );
    }

    #[test]
    fn stock_copy_handles_and_nvif_object_ids_have_distinct_scopes() {
        let mut dev = Device::new();
        let mut hw = Mock::default();
        let cfg = config();
        let first = EngineObject {
            id: 0x3000,
            token: 0x3000,
            handle: 0,
            class: 0xc3b5,
        };
        let second = EngineObject {
            id: 0x4000,
            token: 0x4000,
            ..first
        };
        dev.ioctl(
            VM_INIT_WRITE,
            &mut vm_request(1 << 39, 1 << 39),
            &cfg,
            &mut hw,
        )
        .unwrap();
        let mut alloc = [0; 88];
        for id in 0..2 {
            dev.ioctl(CHANNEL_ALLOC, &mut alloc, &cfg, &mut hw).unwrap();
            assert_eq!(read32(&alloc, 8), id);
            assert!(dev.has_channel(id));
            assert_eq!(
                hw.operations.last(),
                Some(&Operation::Allocate(ChannelRequest {
                    engine: Engine::Graphics,
                    vm: dev.vm(),
                }))
            );
        }
        assert_eq!(dev.channel(), Some(channel(0)));
        dev.ioctl(ENGINE_NEW, &mut engine_new_for(0, first), &cfg, &mut hw)
            .unwrap();
        dev.ioctl(ENGINE_NEW, &mut engine_new_for(1, second), &cfg, &mut hw)
            .unwrap();
        assert_eq!(
            dev.ioctl(ENGINE_NEW, &mut engine_new_for(1, first), &cfg, &mut hw),
            Err(EEXIST)
        );
        assert_eq!(hw.operations[2], Operation::Create(channel(0), first));
        assert_eq!(hw.operations[3], Operation::Create(channel(1), second));

        // Mesa's root-route delete carries the object ID only. The stored
        // parent determines which backend channel receives the deletion.
        dev.ioctl(OBJECT_DELETE, &mut object_delete(second.id), &cfg, &mut hw)
            .unwrap();
        assert_eq!(hw.operations[4], Operation::Delete(channel(1), second));
        dev.ioctl(ENGINE_NEW, &mut engine_new_for(1, second), &cfg, &mut hw)
            .unwrap();
        dev.ioctl(CHANNEL_FREE, &mut 0u32.to_le_bytes(), &cfg, &mut hw)
            .unwrap();
        assert!(!dev.has_channel(0) && dev.has_channel(1));
        assert!(!dev.has_channel(u32::from(u16::MAX) + 2));
        assert_eq!(dev.channel(), Some(channel(1)));
        assert_eq!(hw.operations[6], Operation::Free(channel(0)));
        dev.ioctl(OBJECT_DELETE, &mut object_delete(first.id), &cfg, &mut hw)
            .unwrap();
        assert_eq!(hw.operations.len(), 7);
        dev.ioctl(OBJECT_DELETE, &mut object_delete(second.id), &cfg, &mut hw)
            .unwrap();
        assert_eq!(hw.operations[7], Operation::Delete(channel(1), second));

        // The closed parent's ID can be used by another channel, and the
        // backend can also allocate the old CHID again.
        dev.ioctl(ENGINE_NEW, &mut engine_new_for(1, first), &cfg, &mut hw)
            .unwrap();
        dev.ioctl(CHANNEL_ALLOC, &mut alloc, &cfg, &mut hw).unwrap();
        assert_eq!(read32(&alloc, 8), 0);
        assert!(dev.has_channel(0));
        assert_eq!(dev.channel(), Some(channel(1)));
    }

    #[test]
    fn close_retires_each_channel_and_retries_only_failed_owners() {
        let mut dev = Device::new();
        let mut hw = Mock::default();
        let cfg = config();
        let mut vm = vm_request(1 << 39, 1 << 39);
        dev.ioctl(VM_INIT_WRITE, &mut vm, &cfg, &mut hw).unwrap();
        let token = 0xbeef;
        dev.ioctl(DEVICE_NEW, &mut device_new(token), &cfg, &mut hw)
            .unwrap();
        for id in 0..3 {
            dev.ioctl(CHANNEL_ALLOC, &mut [0; 88], &cfg, &mut hw)
                .unwrap();
            dev.ioctl(
                ENGINE_NEW,
                &mut engine_new_for(
                    id,
                    EngineObject {
                        id: u64::from(id) + 1,
                        ..OBJECT
                    },
                ),
                &cfg,
                &mut hw,
            )
            .unwrap();
        }
        hw.operations.clear();
        hw.fault = Some(5);
        assert_eq!(dev.close(&mut hw), Err(5));
        assert_eq!(
            hw.operations,
            [0, 1, 2].map(|id| Operation::Free(channel(id)))
        );
        assert_eq!(hw.active, [0]);
        assert!(dev.has_channel(0) && !dev.has_channel(1) && !dev.has_channel(2));
        assert!(dev.vm().is_some());
        dev.ioctl(DEVICE_INFO, &mut device_info(token), &cfg, &mut hw)
            .unwrap();
        dev.ioctl(OBJECT_DELETE, &mut object_delete(2), &cfg, &mut hw)
            .unwrap();
        assert_eq!(hw.operations.len(), 3);
        dev.close(&mut hw).unwrap();
        assert_eq!(hw.operations[3], Operation::Free(channel(0)));
        assert!(hw.active.is_empty());
        assert_eq!(dev.channel(), None);
        assert_eq!(dev.vm(), None);
        assert_eq!(
            dev.ioctl(DEVICE_INFO, &mut device_info(token), &cfg, &mut hw),
            Err(EINVAL)
        );
    }

    #[test]
    fn backend_failures_do_not_commit_or_discard_state() {
        let mut dev = Device::new();
        let mut hw = Mock::default();
        let cfg = config();
        hw.fault = Some(5);
        assert_eq!(
            dev.ioctl(CHANNEL_ALLOC, &mut [0; 88], &cfg, &mut hw),
            Err(5)
        );
        assert!(dev.channel().is_none());
        dev.ioctl(VM_INIT, &mut vm_request(PAGE, PAGE), &cfg, &mut hw)
            .unwrap();
        dev.ioctl(CHANNEL_ALLOC, &mut [0; 88], &cfg, &mut hw)
            .unwrap();

        hw.fault = Some(5);
        assert_eq!(
            dev.ioctl(ENGINE_NEW, &mut engine_new(OBJECT), &cfg, &mut hw),
            Err(5)
        );
        dev.ioctl(ENGINE_NEW, &mut engine_new(OBJECT), &cfg, &mut hw)
            .unwrap();
        hw.fault = Some(5);
        assert_eq!(
            dev.ioctl(OBJECT_DELETE, &mut object_delete(OBJECT.id), &cfg, &mut hw),
            Err(5)
        );
        assert_eq!(
            dev.ioctl(ENGINE_NEW, &mut engine_new(OBJECT), &cfg, &mut hw),
            Err(EEXIST)
        );
        hw.fault = Some(5);
        assert_eq!(dev.close(&mut hw), Err(5));
        assert_eq!(dev.channel(), Some(CHANNEL));
        dev.close(&mut hw).unwrap();
        assert!(dev.channel().is_none() && dev.vm().is_none());
        let operations = hw.operations.len();
        dev.ioctl(OBJECT_DELETE, &mut object_delete(OBJECT.id), &cfg, &mut hw)
            .unwrap();
        assert_eq!(hw.operations.len(), operations);
    }
}
