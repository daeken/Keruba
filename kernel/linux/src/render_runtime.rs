//! Serialized Nouveau dispatch. No outstanding user borrows across a retry.
extern crate alloc;
use self::alloc::rc::Rc;
use crate::{Kernel, memory};
use keruba_linux::nouveau::{Queue, Ranges, gem, submit};
use keruba_linux::{
    nouveau::{
        self, Call, Render,
        syncobj::{Outcome, UserMemory},
    },
    vfs::Result,
};

impl UserMemory for Kernel<'_> {
    fn read(&mut self, address: u64, bytes: &mut [u8]) -> Result<()> {
        self.copyin(address as usize, bytes)
    }

    fn write(&mut self, address: u64, bytes: &[u8]) -> Result<()> {
        self.copyout(address as usize, bytes)
    }
}

impl Kernel<'_> {
    pub(crate) fn render_mapping(
        &self,
        fd: i32,
        offset: u64,
        len: usize,
    ) -> Result<Option<(usize, u64)>> {
        let Some(ofd) = self.files.render_client(self.fds(), fd)? else {
            return Ok(None);
        };
        self.files
            .render
            .as_ref()
            .ok_or(19)?
            .mapping(ofd, offset, len)
            .map(Some)
    }

    // All render opens use the same dispatcher. Retire hardware before
    // releasing BOs whose last mapping disappeared during close or exec.
    pub(crate) fn service_render(&mut self) {
        let mut reap = self.files.prime.take_reap();
        if let Some(driver) = &mut self.files.nvgpu {
            driver
                .notifications
                .sample(crate::memory::nanos(), |id| self.graphics.syncpoint(id));
            reap |= driver.take_reap();
            while let Some(owner) = driver.take_retirement() {
                self.graphics.retire(owner);
                reap = true;
            }
            if reap {
                driver.reap_lanes(|owner, lane, ranges| {
                    self.graphics.reset_lane(&self.memory, owner, lane, ranges)
                });
            }
            driver
                .reap_counters(|owner, ranges| self.graphics.install(&self.memory, owner, ranges));
        }
        if self.memory.free_cpus() == (1 << self.cpus) - 1 {
            self.service_user_queues();
        }
        if let Some(node) = &mut self.files.render {
            while let Some(ofd) = node.take_retirement() {
                self.graphics.retire(ofd);
            }
            reap |= node.take_reap();
        }
        if reap {
            self.memory.reap_gpu_pages();
        }
    }

    pub(crate) fn render_ioctl(&mut self, ofd: usize, request: u32, arg: usize) -> Result<usize> {
        // The dispatcher holds the CPU0 lock. Temporarily separate the endpoint
        // from the kernel so nested array copies can use the current VM.
        self.service_render();
        let mut node = self.files.render.take().ok_or(19)?;
        let result = self.dispatch_render(&mut node, ofd, request, arg);
        let trace =
            result != Err(crate::RETRY) && (result.is_err() || node.trace_request(ofd, request));
        if trace
            && let Some((live, peak)) = node.sync_counts(ofd)
            && peak > 64
        {
            self.uart.write_args(format_args!(
                "Keruba render syncobjs ofd={ofd} live={live} peak={peak}\n"
            ));
        }
        self.files.render = Some(node);
        self.service_render();
        if trace {
            self.uart.write_args(format_args!(
                "Keruba render ofd={ofd} ioctl={request:#010x} result={result:?}\n"
            ));
        }
        result
    }

    fn dispatch_render(
        &mut self,
        node: &mut Render,
        ofd: usize,
        request: u32,
        arg: usize,
    ) -> Result<usize> {
        let (input, output) = nouveau::sizes(request)?;
        let mut buf = [0u8; nouveau::MAX];
        self.copyin(arg, &mut buf[..input])?;
        if output != 0 {
            self.check_write(arg, output)?;
        }
        let call = Call {
            ofd,
            request,
            available: self.memory.user_pool_bytes().1,
            now_ns: memory::nanos(),
            retry: self.task().pending.deadline,
        };
        if request == nouveau::SYNCOBJ_HANDLE_TO_FD {
            node.sync_file(ofd, &buf[..input], false)?;
            let limit = self.process().nofile;
            let fds = &mut self.tables[self.tasks[self.current].fd_table];
            let fd = self.files.completed_sync_file(fds, limit)?;
            buf[8..12].copy_from_slice(&fd.to_le_bytes());
            if let Err(e) = self.copyout(arg, &buf[..output]) {
                let fds = &mut self.tables[self.tasks[self.current].fd_table];
                self.files
                    .close(fds, fd, &mut self.fs, |_| unreachable!())?;
                return Err(e);
            }
            return Ok(0);
        }
        if request == nouveau::SYNCOBJ_FD_TO_HANDLE {
            use keruba_linux::fd::{EventTarget, Target};
            let fd = i32::from_le_bytes(buf[8..12].try_into().unwrap());
            if self.fd_target(fd)? != Target::Event(EventTarget::SyncFile) {
                return Err(22);
            }
            node.sync_file(ofd, &buf[..input], true)?;
            return Ok(0);
        }
        if gem::sizes(request).is_ok() {
            if request == gem::NEW
                && (buf[37] != 0 || u64::from_le_bytes(buf[8..16].try_into().unwrap()) >= 8 << 20)
            {
                let domain = u32::from_le_bytes(buf[4..8].try_into().unwrap());
                let size = u64::from_le_bytes(buf[8..16].try_into().unwrap());
                self.uart.write_args(format_args!(
                    "Keruba GEM bytes={size} domain={domain:#x} kind={:#x}\n",
                    buf[37]
                ));
            }
            node.gem(call, &mut buf[..input], self, |k, b| k.copyout(arg, b))?;
            return Ok(0);
        }
        let outcome = if submit::sizes(request).is_ok() {
            node.submit(call, &buf[..input], self)?
        } else {
            node.ioctl(call, &mut buf[..input], self)?
        };
        match outcome {
            Outcome::Complete => {
                if output != 0 {
                    self.copyout(arg, &buf[..output])?;
                }
                Ok(0)
            }
            Outcome::Pending { deadline_ns } => {
                self.task_mut().pending.deadline = Some(deadline_ns);
                Err(crate::RETRY)
            }
        }
    }
}

impl gem::Backend for Kernel<'_> {
    type Object = Rc<usize>;

    fn allocate(&mut self, req: gem::Allocation) -> Result<gem::Backing<Self::Object>> {
        if !memory::render_kind(req.kind) {
            return Err(22);
        }
        // GART alignment applies to GPU VA. VM_BIND maps 4 KiB pages
        // individually and the CPU can map every shared-memory allocation.
        let object = self.memory.allocate_gpu_pages(req.size)?;
        Ok(gem::Backing {
            object,
            cpu_visible: true,
        })
    }

    fn release(&mut self, object: Self::Object) {
        drop(object);
    }

    fn cpu_prepare(&mut self, object: &Self::Object, _: bool, _: u64) -> Result<bool> {
        self.memory.gpu_pages(**object)?;
        // Synchronous submissions drain before leaving the dispatcher.
        memory::render_barrier();
        Ok(true)
    }

    fn cpu_finish(&mut self, object: &Self::Object) -> Result<()> {
        self.memory.gpu_pages(**object)?;
        memory::render_barrier();
        Ok(())
    }
}

impl Queue for Kernel<'_> {
    fn install(&mut self, ofd: usize, ranges: &Ranges) -> Result<()> {
        self.graphics.install(&self.memory, ofd, ranges)
    }

    fn execute(
        &mut self,
        ofd: usize,
        channel: u32,
        ranges: &Ranges,
        pushes: &[submit::Push],
    ) -> Result<()> {
        self.graphics
            .execute(&self.memory, ofd, channel, ranges, pushes)
    }
}
