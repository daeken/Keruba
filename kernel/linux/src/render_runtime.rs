//! Serialized Nouveau dispatch. No outstanding user borrows across a retry.
use crate::{Kernel, memory};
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
    pub(crate) fn render_ioctl(&mut self, ofd: usize, request: u32, arg: usize) -> Result<usize> {
        // The dispatcher holds the CPU0 lock. Temporarily separate the endpoint
        // from the kernel so nested array copies can use the current VM.
        let mut node = self.files.render.take().ok_or(19)?;
        let result = self.dispatch_render(&mut node, ofd, request, arg);
        self.files.render = Some(node);
        if result != Err(crate::RETRY) {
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
        match node.ioctl(call, &mut buf[..input], self)? {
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
