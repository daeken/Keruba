//! Linux memfd descriptors and inode-wide sealing.
use crate::{Kernel, sysfs::O_PATH};
use keruba_linux::{
    fd::{O_ACCMODE, Target},
    vfs::{Result, memfd},
};

const O_LARGEFILE: u32 = 0o100000;

impl Kernel<'_> {
    pub(crate) fn memfd_create(&mut self, address: usize, flags: u32) -> Result<usize> {
        let mut name = [0; memfd::MAX_NAME + 1];
        let len = self
            .cstr(address, &mut name)
            .map_err(|err| if err == 36 { 22 } else { err })?;
        let limit = self.process().nofile;
        self.files.check_install(self.fds(), limit)?;
        let entry = self.fs.memfd(&name[..len], flags)?;
        let fds = &mut self.tables[self.tasks[self.current].fd_table];
        let result = self.files.install_file(
            fds,
            limit,
            &mut self.fs,
            entry,
            2 | O_LARGEFILE,
            flags & memfd::CLOEXEC != 0,
        );
        if result.is_err() {
            self.fs.release(entry.node())?;
        }
        result.map(|fd| fd as usize)
    }

    pub(crate) fn memfd_fcntl(&mut self, fd: i32, command: i32, arg: u32) -> Result<usize> {
        let flags = self.files.getfl(self.fds(), fd)?;
        if flags & O_PATH != 0 {
            return Err(9);
        }
        let Target::File(node) = self.fd_target(fd)? else {
            return Err(22);
        };
        match command {
            memfd::GET_SEALS => self.fs.memfd_seals(node).map(|seals| seals as usize),
            memfd::ADD_SEALS => {
                if flags & O_ACCMODE == 0 {
                    return Err(1);
                }
                #[cfg(keruba_file_alias)]
                let writer = self.fs.has_shared_pages(node) && self.memory.has_shared_writer(node);
                #[cfg(not(keruba_file_alias))]
                let writer = false;
                self.fs.add_memfd_seals(node, arg, writer).map(|()| 0)
            }
            _ => Err(22),
        }
    }
}
