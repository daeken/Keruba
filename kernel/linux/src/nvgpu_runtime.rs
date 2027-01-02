//! Tegra GPU control ioctls for the measured R32 Xavier ABI.
//! All nested buffers belong to the calling task. No guest pointer is
//! retained by the driver after dispatch.
use crate::{Kernel, memory};
use keruba_linux::nvgpu::nvmap::{self, Operation};
use keruba_linux::nvgpu::{channel, host, mapping, vm::Vm};
use keruba_linux::{
    nvgpu::{
        self, Anonymous, Driver, Service,
        address_space::{self, AddressSpace, XAVIER_REGIONS},
        discovery::{self, Capabilities, Endpoint, Heap},
    },
    vfs::Result,
};

// A single CUDA context can make thousands of ioctls. Sending all of
// them over TCU at 115200 baud used to dominate the measured workload.
// Keep failures and the renderer's sampled completions in ordinary builds.
// Cargo tracks changes to the compile-time option_env! setting.
pub(crate) const TRACE_ABI: bool = match option_env!("KERUBA_GV11B_TRACE_ABI") {
    Some(value) => matches!(value.as_bytes(), b"1"),
    None => false,
};

impl nvgpu::queues::UserIo for Kernel<'_> {
    fn read_record(&mut self, id: usize, off: u64, out: &mut [u8]) -> Result<()> {
        self.memory.read_gpu_record(id, off, out)
    }
    fn put_word(&mut self, id: usize, off: u64, value: u32) -> Result<()> {
        self.memory.write_gpu_record(id, off, &value.to_le_bytes())
    }
    fn execute(&mut self, job: nvgpu::queues::Job<'_>) -> Result<nvgpu::events::Observed> {
        let result = self.graphics.execute_tegra(&self.memory, &job, None);
        if TRACE_ABI || result.is_err() {
            self.uart.write_args(format_args!(
                "Keruba nvgpu user lane={} entries={} result={result:?}\n",
                job.lane,
                job.pushes.len()
            ));
        }
        result
    }
    fn failed(&mut self, ch: usize, errno: i32) {
        self.uart.write_args(format_args!(
            "Keruba nvgpu user channel={ch} stopped errno={errno}\n"
        ));
    }
}

impl Kernel<'_> {
    pub(crate) fn service_user_queues(&mut self) {
        if self
            .files
            .nvgpu
            .as_ref()
            .is_some_and(Driver::has_user_queues)
            && let Some(mut driver) = self.files.nvgpu.take()
        {
            driver.service_users(self);
            self.files.nvgpu = Some(driver);
        }
    }

    /// Bounded ABI diagnostics for early bring-up. No caller addresses,
    /// application contents or file names are emitted.
    pub(crate) fn trace_gpu_call(&mut self, call: crate::Call, result: Result<usize>) {
        use core::sync::atomic::{AtomicU32, Ordering};
        static LEFT: AtomicU32 = AtomicU32::new(48);
        if LEFT
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_sub(1))
            .is_err()
        {
            return;
        }
        if call.num == 98 && call.args[1] & 0x7f == 0 {
            let group = self.task().group;
            let threads = self
                .tasks
                .iter()
                .filter(|t| t.active() && t.group == group)
                .count();
            let expected = match call.args[2] as u32 {
                0 => "zero",
                1 => "one",
                2 => "two",
                _ => "other",
            };
            self.uart.write_args(format_args!(
                "Keruba nvgpu wait threads={threads} expected={expected} timed={}\n",
                call.args[3] != 0
            ));
        }
        let detail = match call.num {
            222 => call.args[1],       // mapping length
            98 => call.args[1] & 0xff, // futex operation
            _ => 0,
        };
        self.uart.write_args(format_args!(
            "Keruba nvgpu client syscall={} detail={} result={result:?}\n",
            call.num, detail
        ));
    }

    pub(crate) fn nvgpu_ioctl(
        &mut self,
        fd: i32,
        service: Service,
        request: u32,
        arg: usize,
    ) -> Result<usize> {
        self.service_render();
        // As with render_ioctl, serialization lets us separate the GPU state
        // while the driver's nested copies borrow the current address space.
        let result = if service == Service::Control(Endpoint::Nvmap)
            && nvmap::sizes(request).is_ok()
        {
            self.dispatch_nvmap(request, arg)
        } else {
            let controller =
                if service == Service::Control(Endpoint::Gpu) && request == channel::OPEN_CHANNEL {
                    Some(self.files.nvgpu_control_ofd(self.fds(), fd)?)
                } else {
                    None
                };
            let mut driver = self.files.nvgpu.take().ok_or(19)?;
            let result = self.nvgpu_dispatch(&mut driver, controller, service, request, arg);
            self.files.nvgpu = Some(driver);
            result
        };
        if matches!(service, Service::Space(_))
            && matches!(
                request,
                mapping::UNMAP_BUFFER | mapping::MAP_BUFFER_BATCH | address_space::FREE_SPACE
            )
        {
            self.memory.reap_gpu_pages();
        }
        if result != Err(crate::RETRY) && (TRACE_ABI || result.is_err()) {
            self.uart.write_args(format_args!(
                "Keruba nvgpu {service:?} ioctl={request:#010x} result={result:?}\n"
            ));
        }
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
        if TRACE_ABI && request == nvmap::ALLOC {
            self.uart.write_args(format_args!(
                "Keruba nvmap heap={:#x} flags={:#x} alignment={}\n",
                u32::from_le_bytes(raw[4..8].try_into().unwrap()),
                u32::from_le_bytes(raw[8..12].try_into().unwrap()),
                u32::from_le_bytes(raw[12..16].try_into().unwrap())
            ));
        }
        if TRACE_ABI && request == nvmap::FROM_VA {
            self.uart.write_args(format_args!(
                "Keruba nvmap register bytes={} flags={:#x} wide={}\n",
                u32::from_le_bytes(raw[8..12].try_into().unwrap()),
                u32::from_le_bytes(raw[12..16].try_into().unwrap()),
                u64::from_le_bytes(raw[16..24].try_into().unwrap()),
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
            Operation::FromVa {
                address,
                rounded,
                flags,
            } => {
                let space = self.spaces[self.tasks[self.current].mm].space();
                Some(self.files.nvmap_from_va(
                    &mut self.tables[table],
                    limit,
                    &mut self.fs,
                    rounded,
                    flags,
                    |fs| self.memory.pin_gpu_mapping(space, fs, address, rounded),
                )?)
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
                self.memory.reap_gpu_pages();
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
        if TRACE_ABI && request == mapping::MAP_BUFFER_EX {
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

    fn open_gpu_queue(
        &mut self,
        driver: &mut Driver,
        controller: Option<usize>,
        request: u32,
        data: &mut [u8],
    ) -> Result<(i32, usize)> {
        use channel::Operation;
        let op = channel::decode(channel::Endpoint::Control, request, data)?;
        let kind = match op {
            Operation::OpenChannel { .. } => Anonymous::Channel,
            Operation::OpenTsg => Anonymous::Tsg,
            _ => return Err(95),
        };
        let limit = self.process().nofile;
        let fds = &mut self.tables[self.tasks[self.current].fd_table];
        let (fd, ofd) = self.files.nvgpu_anonymous(fds, limit, kind)?;
        let result = channel::encode_fd(request, data, fd as u32).and_then(|()| match op {
            Operation::OpenChannel { runlist } => {
                let page = driver.control_page(controller.ok_or(9)?, |size| {
                    self.memory.allocate_gpu_pages(size)
                })?;
                driver.open_on(ofd, runlist, page)
            }
            _ => Ok(()),
        });
        if let Err(e) = result {
            self.files
                .close(fds, fd, &mut self.fs, |_| unreachable!())?;
            return Err(e);
        }
        Ok((fd, ofd))
    }

    fn dispatch_group(
        &mut self,
        driver: &mut Driver,
        group: usize,
        request: u32,
        data: &mut [u8],
    ) -> Result<Option<(i32, usize)>> {
        use channel::Operation;
        match channel::decode(channel::Endpoint::Tsg, request, data)? {
            Operation::TsgBind {
                fd,
                subcontext_id: 0,
                active_tpcs: None,
            } => {
                let ch = self.files.nvgpu_channel(self.fds(), fd as i32)?;
                driver.bind_group(&mut self.files, ch, group)?;
                Ok(None)
            }
            Operation::TsgUnbind { fd } => {
                let ch = self.files.nvgpu_channel(self.fds(), fd as i32)?;
                driver.unbind_group(&mut self.files, ch, group)?;
                Ok(None)
            }
            Operation::TsgSetTimeslice { microseconds } => {
                driver.set_timeslice(group, microseconds)?;
                Ok(None)
            }
            Operation::TsgGetTimeslice => {
                data.fill(0);
                data[..4].copy_from_slice(&driver.timeslice(group).to_le_bytes());
                Ok(None)
            }
            Operation::TsgEvent { event_id } => {
                let limit = self.process().nofile;
                let fds = &mut self.tables[self.tasks[self.current].fd_table];
                let new_fd = self
                    .files
                    .nvgpu_tsg_event(driver, fds, limit, group, event_id)?;
                if let Err(err) = channel::encode_fd(request, data, new_fd.0 as u32) {
                    self.files
                        .nvgpu_rollback_open(driver, fds, new_fd, &mut self.fs)?;
                    return Err(err);
                }
                Ok(Some(new_fd))
            }
            _ => Err(95),
        }
    }

    fn dispatch_channel(
        &mut self,
        driver: &mut Driver,
        ch: usize,
        request: u32,
        data: &mut [u8],
    ) -> Result<Option<i32>> {
        use channel::{Fence, FenceKind, Operation};
        use keruba_linux::fd::{EventTarget, Target};
        if TRACE_ABI && matches!(request, channel::SETUP_BIND | channel::ALLOC_GPFIFO_EX) {
            self.uart.write_args(format_args!(
                "Keruba nvgpu setup entries={} jobs={} flags={:#x}\n",
                u32::from_le_bytes(data[..4].try_into().unwrap()),
                u32::from_le_bytes(data[4..8].try_into().unwrap()),
                u32::from_le_bytes(data[8..12].try_into().unwrap()),
            ));
        }
        match channel::decode(channel::Endpoint::Channel, request, data)? {
            Operation::SetupBind(q) | Operation::AllocGpfifo(q) => {
                driver.setup(ch, q)?;
                driver.prepare_queue(ch, |owner, ranges, pin| {
                    self.graphics.queue_power(&self.memory, owner, ranges, pin)
                })?;
                if request == channel::SETUP_BIND {
                    channel::encode_setup_bind(data)?;
                }
            }
            Operation::SetPreemption { graphics, compute } => {
                driver.set_preemption(ch, graphics, compute)?;
            }
            Operation::Watchdog {
                enabled,
                timeout_ms,
                disable_dump,
            } => {
                driver.set_watchdog(ch, enabled, timeout_ms, disable_dump)?;
            }
            Operation::SetupBindUser(spec) => {
                let buffer = |fd: u32| {
                    let fd = i32::try_from(fd).map_err(|_| 9)?;
                    if self.files.getfl(self.fds(), fd)? & 3 != 2 {
                        return Err(13);
                    }
                    self.files
                        .dma_buf(self.fds(), fd)?
                        .map(|(_, b)| b.clone())
                        .ok_or(22)
                };
                let userd = buffer(spec.userd.fd)?;
                let gpfifo = buffer(spec.gpfifo.fd)?;
                let token = driver.setup_user(ch, spec, userd, gpfifo, self)?;
                driver.prepare_queue(ch, |owner, ranges, pin| {
                    self.graphics.queue_power(&self.memory, owner, ranges, pin)
                })?;
                channel::encode_user_setup_bind(data, token)?;
            }
            Operation::GetUserSyncpoint => {
                let point = driver.user_counter(
                    ch,
                    |id| self.graphics.syncpoint(id),
                    |owner, ranges| self.graphics.install(&self.memory, owner, ranges),
                )?;
                let va = nvgpu::queues::Syncpoint::address(point.id);
                if TRACE_ABI {
                    self.uart.write_args(format_args!(
                        "Keruba nvgpu user syncpoint id={} maximum={}\n",
                        point.id, point.max
                    ));
                }
                channel::encode_user_syncpoint(data, Some(va), point.id, point.max)?;
            }
            Operation::AllocObjectContext {
                class,
                gfxp: false,
                cilp,
            } => {
                driver.allocate_context(
                    &mut self.files,
                    ch,
                    class,
                    cilp,
                    |owner, lane, ranges| {
                        self.graphics
                            .activate_lane(&self.memory, owner, lane, ranges)
                    },
                )?;
            }
            Operation::SetErrorNotifier(record) => {
                let fd = record.fd as i32;
                if self.files.getfl(self.fds(), fd)? & 3 != 2 {
                    return Err(13);
                }
                let (_, buf) = self.files.dma_buf(self.fds(), fd)?.ok_or(22)?;
                driver.set_notifier(ch, buf.clone(), record, |id, off, data| {
                    self.memory.write_gpu_record(id, off, data)
                })?;
            }
            Operation::Submit(submission) => {
                match submission.wait {
                    Some(Fence::SyncFile { fd }) => {
                        // Keruba currently exports only completed sync_file objects.
                        if self.fd_target(fd as i32)? != Target::Event(EventTarget::SyncFile) {
                            return Err(22);
                        }
                    }
                    Some(Fence::Syncpoint { id, value }) => {
                        // The dispatcher serializes GPU jobs. Park before
                        // issuing anything so the producer can run.
                        let point = host::Point {
                            id,
                            threshold: value,
                        };
                        if !driver.submit_ready(point, |id| self.graphics.syncpoint(id))? {
                            return Err(crate::RETRY);
                        }
                    }
                    None => {}
                }
                let counter = if submission.signal == Some(FenceKind::Syncpoint) {
                    Some(driver.submit_counter(
                        ch,
                        |id| self.graphics.syncpoint(id),
                        |owner, ranges| self.graphics.install(&self.memory, owner, ranges),
                    )?)
                } else {
                    None
                };
                let job = driver.stage(ch, submission, self)?;
                let limit = self.process().nofile;
                let table = self.tasks[self.current].fd_table;
                // Reserve the return fd before ringing the doorbell. The
                // dispatcher is serialized and exposes it only on success.
                let signal = if submission.signal == Some(FenceKind::SyncFile) {
                    Some(
                        self.files
                            .completed_sync_file(&mut self.tables[table], limit)?,
                    )
                } else {
                    None
                };
                let result = self
                    .graphics
                    .execute_tegra(
                        &self.memory,
                        &job,
                        counter.map(|p| (p.id, !submission.suppress_wfi)),
                    )
                    .and_then(|observed| {
                        // From this point a doorbell may already have
                        // completed. Never return RETRY or fabricate a value.
                        if let Some(before) = counter {
                            let live = self.graphics.syncpoint(before.id)?;
                            let done = driver.finish_submit(ch, before, live)?;
                            channel::encode_submit_fence(
                                data,
                                Fence::Syncpoint {
                                    id: done.id,
                                    value: done.max,
                                },
                            )?;
                        }
                        driver.post_events(ch, observed);
                        match signal {
                            Some(fd) => channel::encode_submit_fence(
                                data,
                                Fence::SyncFile { fd: fd as u32 },
                            ),
                            None => Ok(()),
                        }
                    });
                if let Err(e) = result {
                    if let Some(fd) = signal {
                        self.files.close(
                            &mut self.tables[table],
                            fd,
                            &mut self.fs,
                            |_| unreachable!(),
                        )?;
                    }
                    return Err(e);
                }
                return Ok(signal);
            }
            _ => return Err(95),
        }
        Ok(None)
    }

    fn host_control(
        &mut self,
        driver: &mut Driver,
        request: u32,
        data: &mut [u8],
    ) -> Result<Option<(i32, usize)>> {
        use host::{Operation, Reply, Timeout, WaitResult};
        let mut installed = None;
        let reply = match host::decode(request, data)? {
            Operation::Read { id } => Reply::Value(self.graphics.syncpoint(id)?),
            Operation::ReadMax { id } => Reply::Value(driver.read_max(id)?),
            Operation::Increment { .. } => return Err(95),
            Operation::CreatePoll => {
                let limit = self.process().nofile;
                let fds = &mut self.tables[self.tasks[self.current].fd_table];
                let pair = self
                    .files
                    .nvgpu_anonymous(fds, limit, Anonymous::HostPoll)?;
                installed = Some(pair);
                Reply::PollFd(pair.0)
            }
            Operation::TriggerPoll { fd, point } => {
                let ofd = self.files.nvgpu_poll_ofd(self.fds(), fd).map_err(|_| 22)?;
                let value = self.graphics.syncpoint(point.id)?;
                driver.notifications.arm(ofd, point, value)?;
                Reply::Done
            }
            Operation::Wait {
                point,
                timeout,
                result,
            } => {
                let value = self.graphics.syncpoint(point.id)?;
                let now = memory::nanos();
                if !point.expired(value, driver.issued_max(point.id)) {
                    let duration = match timeout {
                        Timeout::Infinite => return Err(crate::RETRY),
                        Timeout::Milliseconds(ms) => u64::from(ms) * 1_000_000,
                        // This board's R32 kernel uses CONFIG_HZ=250.
                        Timeout::Jiffies(ticks) => u64::from(ticks) * 4_000_000,
                    };
                    let deadline = *self
                        .task_mut()
                        .pending
                        .deadline
                        .get_or_insert(now.saturating_add(duration));
                    return Err(if now >= deadline { 11 } else { crate::RETRY });
                }
                match result {
                    WaitResult::NoCopyout => Reply::Done,
                    WaitResult::Value => Reply::Value(value),
                    WaitResult::Timestamped => Reply::Timestamped {
                        value,
                        timestamp: host::Timestamp {
                            clock: host::Clock::Monotonic,
                            nanoseconds: now,
                        },
                    },
                }
            }
        };
        host::encode(request, data, reply)?;
        Ok(installed)
    }

    fn trace_gpu_request(&mut self, service: Service, request: u32, data: &[u8]) {
        if matches!(service, Service::Space(_)) && request == address_space::ALLOC_SPACE {
            self.uart.write_args(format_args!(
                "Keruba nvgpu reservation pages={} page={} flags={:#x} offset={:#x}\n",
                u32::from_le_bytes(data[..4].try_into().unwrap()),
                u32::from_le_bytes(data[4..8].try_into().unwrap()),
                u32::from_le_bytes(data[8..12].try_into().unwrap()),
                u64::from_le_bytes(data[16..24].try_into().unwrap()),
            ));
        }
        // Fixed-size channel configuration words only. Do not log pointers
        // or userspace command contents while bringing up the R32 ABI.
        match (service, request) {
            (Service::Tsg(_), channel::TSG_EVENT_ID_CTRL | channel::TSG_SET_TIMESLICE) => {
                self.uart.write_args(format_args!(
                    "Keruba nvgpu group {request:#010x}={}/{}\n",
                    u32::from_le_bytes(data[..4].try_into().unwrap()),
                    u32::from_le_bytes(data[4..8].try_into().unwrap())
                ));
            }
            (Service::Channel(_), channel::SUBMIT_GPFIFO) => {
                self.uart.write_args(format_args!(
                    "Keruba nvgpu submit count={} flags={:#x}\n",
                    u32::from_le_bytes(data[8..12].try_into().unwrap()),
                    u32::from_le_bytes(data[12..16].try_into().unwrap())
                ));
            }
            (Service::Control(Endpoint::Gpu), channel::OPEN_CHANNEL) => {
                self.uart.write_args(format_args!(
                    "Keruba nvgpu runlist={}\n",
                    i32::from_le_bytes(data[..4].try_into().unwrap())
                ));
            }
            (Service::Tsg(_), channel::TSG_BIND_CHANNEL_EX) => {
                self.uart.write_args(format_args!(
                    "Keruba nvgpu VEID={} TPC policy={}\n",
                    u32::from_le_bytes(data[4..8].try_into().unwrap()),
                    data[12]
                ));
            }
            (
                Service::Channel(_),
                channel::CHANNEL_WDT | channel::ALLOC_OBJ_CTX | channel::SET_PREEMPTION_MODE,
            ) => {
                self.uart.write_args(format_args!(
                    "Keruba nvgpu configuration {request:#010x}={:#x}/{:#x}\n",
                    u32::from_le_bytes(data[..4].try_into().unwrap()),
                    u32::from_le_bytes(data[4..8].try_into().unwrap())
                ));
            }
            _ => {}
        }
    }

    fn nvgpu_dispatch(
        &mut self,
        driver: &mut Driver,
        controller: Option<usize>,
        service: Service,
        request: u32,
        arg: usize,
    ) -> Result<usize> {
        let (input, output) = service.sizes(request)?;
        const _: () = assert!(discovery::MAX <= channel::MAX && host::MAX <= channel::MAX);
        let mut raw = [0; channel::MAX];
        if input != 0 {
            self.copyin(arg, &mut raw[..input])?;
        }
        if output != 0 {
            self.check_write(arg, output)?;
        }
        let data = &mut raw[..input.max(output)];
        if TRACE_ABI {
            self.trace_gpu_request(service, request, data);
        }
        let new_fd = match service {
            Service::Cache => {
                data.copy_from_slice(&nvgpu::cache_geometry());
                None
            }
            Service::HostPoll | Service::TsgEvent => return Err(25),
            Service::Control(Endpoint::Gpu) if request == nvgpu::FLUSH_L2 => {
                self.graphics.cache_control(nvgpu::Flush::decode(data)?)?;
                None
            }
            Service::Control(Endpoint::Gpu)
                if matches!(request, channel::OPEN_TSG | channel::OPEN_CHANNEL) =>
            {
                Some(self.open_gpu_queue(driver, controller, request, data)?)
            }
            Service::Control(Endpoint::Gpu) if request == channel::SET_DETERMINISTIC_OPTS => {
                let channel::Operation::Deterministic(opts) =
                    channel::decode(channel::Endpoint::Control, request, data)?
                else {
                    return Err(22);
                };
                // Limit the update to this renderer's total queue capacity.
                let mut done = 0u32;
                let mut result = Ok(());
                if opts.count() > nvgpu::queues::LANES * nvgpu::queues::OWNERS as u32 {
                    result = Err(22);
                } else {
                    for i in 0..opts.count() {
                        result = opts
                            .channel(i, self)
                            .and_then(|fd| {
                                self.files
                                    .nvgpu_channel(self.fds(), fd as i32)
                                    .map_err(|_| 22)
                            })
                            .and_then(|ch| {
                                driver.queue_policy(ch, opts.railgate, |owner, ranges, pin| {
                                    self.graphics.queue_power(&self.memory, owner, ranges, pin)
                                })
                            });
                        if result.is_err() {
                            break;
                        }
                        done += 1;
                    }
                }
                data[..4].copy_from_slice(&done.to_le_bytes());
                // A partial array update reports the first unprocessed channel.
                if let Err(err) = result {
                    self.copyout(arg, data)?;
                    return Err(err);
                }
                None
            }
            Service::Tsg(group) => self.dispatch_group(driver, group, request, data)?,
            Service::Channel(ch) => {
                if let Some(fd) = self.dispatch_channel(driver, ch, request, data)? {
                    if let Err(e) = self.copyout(arg, &data[..output]) {
                        let fds = &mut self.tables[self.tasks[self.current].fd_table];
                        self.files
                            .close(fds, fd, &mut self.fs, |_| unreachable!())?;
                        return Err(e);
                    }
                    return Ok(0);
                }
                None
            }
            Service::Control(Endpoint::Gpu) if request == address_space::GPU_ALLOC_AS => {
                let options = address_space::decode_gpu_alloc(data)?;
                let mut space = AddressSpace::for_alloc(options, &XAVIER_REGIONS)?;
                // Validate the reserved read-only shim in the same physical
                // table builder as every later activation and remap.
                self.graphics.validate_tegra_vm(&self.memory)?;
                space.set_sync_ro_map(Some(address_space::XAVIER_SYNC_RO))?;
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
            Service::Control(Endpoint::Host) if host::sizes(request).is_ok() => {
                self.host_control(driver, request, data)?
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
                // R32 clock queries share the clock-controls bit. Changing
                // the board clock policy remains unsupported. The syncpoint
                // aperture stays read-only. Each channel can request a
                // private writable alias. Notify writes use a per-controller
                // coherent page and mediated hardware submission.
                const _: () = assert!(
                    nvgpu::queues::COUNTERS == keruba_linux::xavier::storage_map::gpu::SYNCPOINTS
                );
                let count = nvgpu::queues::COUNTERS;
                caps.host.syncpoints = count;
                caps.host.syncpoints_limit = count;
                caps.host.hardware_syncpoints = count;
                caps.flags = 1
                    | (1 << 1)
                    | (1 << 2)
                    | (1 << 3)
                    | (1 << 7)
                    | (1 << 8)
                    | (1 << 9)
                    | (1 << 18)
                    | (1 << 20)
                    | (1 << 23)
                    | (1 << 24)
                    | (1 << 26)
                    | (1 << 28)
                    | (1 << 30);
                if endpoint == Endpoint::Gpu && request == discovery::CLK_GET_INFO {
                    caps.clock_state_hz = self.graphics.clock_state()?;
                }
                caps.levels.gpu = 40;
                caps.levels.tsg = 11;
                caps.levels.channel = 128;
                // The physical queue drains at a wait-for-idle boundary.
                caps.graphics_preemption_modes = 1;
                caps.compute_preemption_modes = 1 | 2 | 4; // WFI, CTA and CILP
                caps.default_graphics_preemption = 1;
                caps.default_compute_preemption = 1;
                caps.levels.address_space = 12;
                caps.map_buffer_batch_limit = mapping::BATCH_LIMIT;
                discovery::ioctl(endpoint, request, data, self, &caps)?;
                None
            }
            Service::Space(ofd) if request == mapping::BIND_CHANNEL => {
                let mapping::Operation::BindChannel { fd } = mapping::decode(request, data)? else {
                    return Err(22);
                };
                let ch = self.files.nvgpu_channel(self.fds(), fd as i32)?;
                driver.bind_space(&mut self.files, ch, ofd)?;
                None
            }
            Service::Space(ofd) => {
                let vm = driver.space(ofd)?;
                let owner = nvgpu::hardware_owner(ofd);
                if mapping::sizes(request).is_ok() {
                    self.nvgpu_mapping(vm, owner, request, data)?;
                } else if matches!(
                    request,
                    address_space::ALLOC_SPACE | address_space::FREE_SPACE
                ) {
                    vm.change_area(request, data, |ranges| {
                        self.graphics.install(&self.memory, owner, ranges)
                    })?;
                } else {
                    vm.query(request, data, self)?;
                }
                None
            }
        };
        if output != 0
            && let Err(error) = self.copyout(arg, &data[..output])
        {
            if let Some(pair) = new_fd {
                let fds = &mut self.tables[self.tasks[self.current].fd_table];
                self.files
                    .nvgpu_rollback_open(driver, fds, pair, &mut self.fs)?;
            }
            return Err(error);
        }
        Ok(0)
    }
}
