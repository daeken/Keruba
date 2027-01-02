//! Transfer GPU allocations and already completed fences between open files.
//! The dispatcher waits for every submission and GPU TLB invalidation. There
//! is no deferred work to attach to the reservation when a call returns.
use crate::{Kernel, memory};
use keruba_linux::{
    fd::{EventTarget, Target, prime},
    vfs::Result,
};

impl Kernel<'_> {
    fn send_fd(&mut self, arg: usize, bytes: &mut [u8], fd: i32) -> Result<usize> {
        let start = bytes.len() - 4;
        bytes[start..].copy_from_slice(&fd.to_le_bytes());
        if let Err(e) = self.copyout(arg, bytes) {
            let fds = &mut self.tables[self.tasks[self.current].fd_table];
            self.files
                .close(fds, fd, &mut self.fs, |_| unreachable!())?;
            return Err(e);
        }
        Ok(0)
    }

    pub(crate) fn prime_ioctl(
        &mut self,
        _file: i32,
        render: Option<usize>,
        request: u32,
        arg: usize,
    ) -> Result<usize> {
        self.service_render();
        let mut raw = [0; 12];
        self.copyin(arg, &mut raw)?;
        self.check_write(arg, raw.len())?;
        let flags = u32::from_le_bytes(raw[4..8].try_into().unwrap());
        if request == prime::HANDLE_TO_FD {
            let handle = u32::from_le_bytes(raw[..4].try_into().unwrap());
            let buffer = match render {
                Some(ofd) => self.files.render.as_ref().ok_or(19)?.export(ofd, handle)?,
                #[cfg(feature = "xavier-kms")]
                None => {
                    let ofd = self.files.drm_ofd(self.fds(), _file)?;
                    let node = self
                        .files
                        .drm
                        .as_ref()
                        .ok_or(19)?
                        .handle_node_for(ofd, handle)?;
                    self.files.prime.get(node).ok_or(2)?.clone()
                }
                #[cfg(not(feature = "xavier-kms"))]
                None => return Err(19),
            };
            let limit = self.process().nofile;
            let fds = &mut self.tables[self.tasks[self.current].fd_table];
            let fd = self
                .files
                .export_dma_buf(fds, limit, &mut self.fs, flags, buffer)?;
            return self.send_fd(arg, &mut raw, fd);
        }
        if request != prime::FD_TO_HANDLE || flags != 0 {
            return Err(22);
        }
        let fd = i32::from_le_bytes(raw[8..].try_into().unwrap());
        let (node, buffer) = self.files.dma_buf(self.fds(), fd)?.ok_or(22)?;
        let buffer = buffer.clone();
        let handle = match render {
            Some(ofd) => self.files.render.as_mut().ok_or(19)?.import(ofd, buffer)?,
            #[cfg(feature = "xavier-kms")]
            None => {
                let ofd = self.files.drm_ofd(self.fds(), _file)?;
                self.files.prime.reserve()?;
                let card = self.files.drm.as_mut().ok_or(19)?;
                let handle =
                    card.import_for(ofd, &mut self.fs, node, buffer.layout.size, buffer.linear())?;
                self.files.prime.pin_card(node, buffer);
                handle
            }
            #[cfg(not(feature = "xavier-kms"))]
            None => return Err(19),
        };
        raw[..4].copy_from_slice(&handle.to_le_bytes());
        self.copyout(arg, &raw)?;
        Ok(0)
    }

    pub(crate) fn dma_buf_ioctl(&mut self, request: u32, arg: usize) -> Result<usize> {
        if !matches!(
            request,
            prime::SYNC | prime::IMPORT_SYNC_FILE | prime::EXPORT_SYNC_FILE
        ) {
            return Err(25);
        }
        let mut raw = [0; 8];
        self.copyin(arg, &mut raw)?;
        let flags = u32::from_le_bytes(raw[..4].try_into().unwrap());
        if flags & 3 == 0 {
            return Err(22);
        }
        if request == prime::SYNC {
            if u64::from_le_bytes(raw) & !7 != 0 {
                return Err(22);
            }
        } else {
            if flags & !3 != 0 {
                return Err(22);
            }
            if request == prime::EXPORT_SYNC_FILE {
                self.check_write(arg, raw.len())?;
                memory::render_barrier();
                let limit = self.process().nofile;
                let fds = &mut self.tables[self.tasks[self.current].fd_table];
                let fd = self.files.completed_sync_file(fds, limit)?;
                return self.send_fd(arg, &mut raw, fd);
            }
            let fd = i32::from_le_bytes(raw[4..].try_into().unwrap());
            if self.fd_target(fd)? != Target::Event(EventTarget::SyncFile) {
                return Err(22);
            }
        }
        memory::render_barrier();
        Ok(0)
    }
}
