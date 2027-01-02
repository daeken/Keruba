//! Tegra GPU control ioctls for the measured R32 Xavier ABI.
//! All nested buffers belong to the calling task. No guest pointer is
//! retained by the driver after dispatch.
use crate::{Kernel, memory};
use keruba_linux::nvgpu::nvmap::{self, Operation};
use keruba_linux::nvgpu::{mapping, vm::Vm};
use keruba_linux::{
    nvgpu::{
        self, Anonymous, Driver, Service,
        address_space::{self, AddressSpace, XAVIER_REGIONS},
        discovery::{self, Capabilities, Endpoint, Heap},
    },
    vfs::Result,
};

impl Kernel<'_> {
    pub(crate) fn nvgpu_ioctl(
        &mut self,
        service: Service,
        request: u32,
        arg: usize,
    ) -> Result<usize> {
        self.service_render();
        // As with render_ioctl, serialization lets us separate the GPU state
        // while the driver's nested copies borrow the current address space.
        let result =
            if service == Service::Control(Endpoint::Nvmap) && nvmap::sizes(request).is_ok() {
                self.dispatch_nvmap(request, arg)
            } else {
                let mut driver = self.files.nvgpu.take().ok_or(19)?;
                let result = self.nvgpu_dispatch(&mut driver, service, request, arg);
                self.files.nvgpu = Some(driver);
                result
            };
        if matches!(service, Service::Space(_))
            && matches!(request, mapping::UNMAP_BUFFER | mapping::MAP_BUFFER_BATCH)
        {
            self.memory.reap_gpu_pages();
        }
        self.uart.write_args(format_args!(
            "Keruba nvgpu {service:?} ioctl={request:#010x} result={result:?}\n"
        ));
        result
    }

    fn dispatch_nvmap(&mut self, request: u32, arg: usize) -> Result<usize> {
        let (input, output) = nvmap::sizes(request)?;
        let mut raw = [0; nvmap::MAX];
        if input != 0 {
            self.copyin(arg, &mut raw[..input])?;
        }
        if output != 0 {
            self.check_write(arg, output)?;
        }
        if request == nvmap::ALLOC {
            self.uart.write_args(format_args!(
                "Keruba nvmap heap={:#x} flags={:#x} alignment={}\n",
                u32::from_le_bytes(raw[4..8].try_into().unwrap()),
                u32::from_le_bytes(raw[8..12].try_into().unwrap()),
                u32::from_le_bytes(raw[12..16].try_into().unwrap())
            ));
        }
        let op = nvmap::decode(request, &raw[..input], arg as u64)?;
        let limit = self.process().nofile;
        let table = self.tasks[self.current].fd_table;
        let new_fd = match op {
            Operation::Create { rounded, .. } => {
                Some(
                    self.files
                        .new_nvmap(&mut self.tables[table], limit, &mut self.fs, rounded)?,
                )
            }
            Operation::Allocate(req) => {
                self.files
                    .nvmap_allocate(&self.tables[table], req, |bytes| {
                        self.memory.allocate_gpu_pages(bytes)
                    })?;
                None
            }
            Operation::GetFd { handle } | Operation::FromFd { fd: handle } => Some(
                self.files
                    .duplicate_nvmap(&mut self.tables[table], limit, handle as i32)?,
            ),
            Operation::Parameters { handle } => {
                let values = self.files.nvmap_parameters(self.fds(), handle as i32)?;
                nvmap::parameters_reply(&mut raw, values)?;
                None
            }
            Operation::Free { handle } => {
                if let Some(fd) = handle {
                    self.files.nvmap_parameters(self.fds(), fd as i32)?;
                    self.files.close(
                        &mut self.tables[table],
                        fd as i32,
                        &mut self.fs,
                        |_| unreachable!(),
                    )?;
                    self.service_render();
                }
                None
            }
            Operation::Cache(cache) => {
                let (_, buf) = self
                    .files
                    .dma_buf(self.fds(), cache.handle as i32)?
                    .ok_or(22)?;
                self.memory.check_gpu_alias(
                    self.space(),
                    *buf.pages,
                    cache.address,
                    cache.bytes,
                )?;
                // The only supported backing uses the coherent DMA aperture.
                // Order CPU aliases and completed device writes as for PRIME.
                memory::render_barrier();
                None
            }
            Operation::CacheList(list) => {
                for i in 0..list.count() {
                    let span = list.entry(i, self)?;
                    let (_, buf) = self
                        .files
                        .dma_buf(self.fds(), span.handle as i32)?
                        .ok_or(22)?;
                    if span.bytes != 0
                        && span
                            .offset
                            .checked_add(span.bytes)
                            .is_none_or(|end| end > buf.layout.size)
                    {
                        return Err(22);
                    }
                }
                memory::render_barrier();
                None
            }
        };
        if let Some(fd) = new_fd {
            let result = nvmap::fd_reply(request, &mut raw, fd as u32)
                .and_then(|()| self.copyout(arg, &raw[..output]));
            if let Err(error) = result {
                self.files.close(
                    &mut self.tables[table],
                    fd,
                    &mut self.fs,
                    |_| unreachable!(),
                )?;
                return Err(error);
            }
        } else if output != 0 {
            self.copyout(arg, &raw[..output])?;
        }
        Ok(0)
    }

    fn nvgpu_map(&mut self, vm: &mut Vm, owner: usize, req: mapping::MapRequest) -> Result<u64> {
        let fd = req.fd as i32;
        if self.files.getfl(self.fds(), fd)? & 3 != 2 {
            return Err(13);
        }
        let (_, buf) = self.files.dma_buf(self.fds(), fd)?.ok_or(22)?;
        let buf = buf.clone();
        vm.map(req, &buf, |ranges| {
            self.graphics.install(&self.memory, owner, ranges)
        })
    }

    fn nvgpu_mapping(
        &mut self,
        vm: &mut Vm,
        owner: usize,
        request: u32,
        data: &mut [u8],
    ) -> Result<()> {
        use mapping::Operation;
        if request == mapping::MAP_BUFFER_EX {
            self.uart.write_args(format_args!(
                "Keruba nvgpu map flags={:#x} kind={:#x} page={}\n",
                u32::from_le_bytes(data[..4].try_into().unwrap()),
                u32::from_le_bytes(data[4..8].try_into().unwrap()),
                u32::from_le_bytes(data[12..16].try_into().unwrap())
            ));
        }
        match mapping::decode(request, data)? {
            Operation::BindChannel { .. } => Err(95),
            Operation::Map(req) => {
                let va = self.nvgpu_map(vm, owner, req)?;
                mapping::encode_map_va(data, va)
            }
            Operation::Unmap { va } => vm.unmap(va, |ranges| {
                self.graphics.install(&self.memory, owner, ranges)
            }),
            Operation::Batch(batch) => {
                // R32 applies unmaps first. Each successfully installed
                // prefix remains visible if a later operation fails.
                for i in 0..batch.num_unmaps() {
                    let va = batch.unmap(i, self)?;
                    vm.unmap(va, |ranges| {
                        self.graphics.install(&self.memory, owner, ranges)
                    })?;
                }
                for i in 0..batch.num_maps() {
                    let req = batch.map(i, self)?;
                    self.nvgpu_map(vm, owner, req)?;
                }
                Ok(())
            }
        }
    }

    fn nvgpu_dispatch(
        &mut self,
        driver: &mut Driver,
        service: Service,
        request: u32,
        arg: usize,
    ) -> Result<usize> {
        let (input, output) = service.sizes(request)?;
        let mut raw = [0; discovery::MAX];
        if input != 0 {
            self.copyin(arg, &mut raw[..input])?;
        }
        if output != 0 {
            self.check_write(arg, output)?;
        }
        let data = &mut raw[..input.max(output)];
        let new_fd = match service {
            Service::Cache => {
                data.copy_from_slice(&nvgpu::cache_geometry());
                None
            }
            Service::HostPoll => return Err(25),
            Service::Control(Endpoint::Gpu) if request == address_space::GPU_ALLOC_AS => {
                let options = address_space::decode_gpu_alloc(data)?;
                let space = AddressSpace::for_alloc(options, &XAVIER_REGIONS)?;
                let limit = self.process().nofile;
                let fds = &mut self.tables[self.tasks[self.current].fd_table];
                let (fd, ofd) = self
                    .files
                    .nvgpu_anonymous(fds, limit, Anonymous::AddressSpace)?;
                if let Err(error) = driver.add_space(ofd, space) {
                    self.files
                        .close(fds, fd, &mut self.fs, |_| unreachable!())?;
                    return Err(error);
                }
                address_space::encode_gpu_alloc_fd(data, fd)?;
                Some((fd, ofd))
            }
            Service::Control(Endpoint::Host) if request == nvgpu::HOST_POLL_CREATE => {
                // A newly created host poll descriptor has no subscriptions.
                // We advertise zero host syncpoints until a hardware backend
                // can arm a subscription and report real completion.
                let limit = self.process().nofile;
                let fds = &mut self.tables[self.tasks[self.current].fd_table];
                let (fd, ofd) = self
                    .files
                    .nvgpu_anonymous(fds, limit, Anonymous::HostPoll)?;
                data[..4].copy_from_slice(&fd.to_le_bytes());
                Some((fd, ofd))
            }
            Service::Control(endpoint) => {
                let (total, free) = self.memory.user_pool_bytes();
                let heaps = [Heap {
                    mask: nvgpu::SYSTEM_HEAP,
                    flags: 0,
                    contiguous: false,
                    total,
                    free,
                    largest_free_block: free.min(4096),
                }];
                let mut caps = Capabilities {
                    heaps: &heaps,
                    ..Capabilities::GV11B
                };
                // R32 SUPPORT_PARTIAL_MAPPINGS, SUPPORT_IO_COHERENCE and
                // SUPPORT_MAP_DIRECT_KIND_CTRL. NvMap supplies pitch storage.
                caps.flags = (1 << 1) | (1 << 20) | (1 << 23);
                caps.levels.address_space = 11;
                caps.map_buffer_batch_limit = mapping::BATCH_LIMIT;
                discovery::ioctl(endpoint, request, data, self, &caps)?;
                None
            }
            Service::Space(ofd) => {
                let vm = driver.space(ofd)?;
                if mapping::sizes(request).is_ok() {
                    self.nvgpu_mapping(vm, nvgpu::hardware_owner(ofd), request, data)?;
                } else {
                    vm.control(request, data, self)?;
                }
                None
            }
        };
        if output != 0
            && let Err(error) = self.copyout(arg, &data[..output])
        {
            if let Some((fd, ofd)) = new_fd {
                driver.release(ofd);
                let fds = &mut self.tables[self.tasks[self.current].fd_table];
                self.files
                    .close(fds, fd, &mut self.fs, |_| unreachable!())?;
            }
            return Err(error);
        }
        Ok(0)
    }
}
