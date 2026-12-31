use super::*;
use keruba_linux::layout::PAGE;

const E2BIG: i32 = 7;
const HOW_SIZE: usize = 24;
const PATH_FLAGS: u32 = O_PATH | O_DIRECTORY | O_NOFOLLOW | fd::O_CLOEXEC;
const OPEN_FLAGS: u32 = PATH_FLAGS
    | OPEN_ONLY
    | fd::O_ACCMODE
    | fd::O_APPEND
    | fd::O_NONBLOCK
    | O_DSYNC
    | O_DIRECT
    | O_LARGEFILE
    | O_NOATIME
    | O_SYNC_BIT
    | O_TMPFILE_BIT;

struct How {
    flags: u32,
    mode: u32,
    resolve: Resolve,
}

impl How {
    fn parse(bytes: &[u8; HOW_SIZE], pts: Option<vfs::Node>) -> Result<Self, i32> {
        let word = |at| u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());
        let flags = u32::try_from(word(0)).map_err(|_| EINVAL)?;
        #[cfg(keruba_x86)]
        let flags = from_x86_open(flags as usize) as u32;
        let mode = word(8);

        valid_flags(flags, OPEN_FLAGS)?;
        if flags & O_PATH != 0 {
            valid_flags(flags, PATH_FLAGS)?;
        }
        if mode & !0o7777 != 0 || (mode != 0 && flags & (O_CREAT | O_TMPFILE_BIT) == 0) {
            return Err(EINVAL);
        }
        Ok(Self {
            flags,
            mode: mode as u32,
            resolve: Resolve::new(word(16), pts)?,
        })
    }
}

impl Kernel<'_> {
    pub(super) fn fs_openat2(
        &mut self,
        dirfd: i32,
        path: usize,
        how: usize,
        size: usize,
    ) -> Result<usize, i32> {
        if size < HOW_SIZE {
            return Err(EINVAL);
        }
        if size > PAGE {
            return Err(E2BIG);
        }

        let mut words = [0; HOW_SIZE];
        self.copyin(how, &mut words)?;
        let mut extension = [0; 64];
        let mut offset = HOW_SIZE;
        while offset < size {
            let count = (size - offset).min(extension.len());
            let address = how.checked_add(offset).ok_or(EFAULT)?;
            self.copyin(address, &mut extension[..count])?;
            if extension[..count].iter().any(|&byte| byte != 0) {
                return Err(E2BIG);
            }
            offset += count;
        }

        let how = How::parse(&words, self.mounts.pts())?;
        self.fs_openat_resolved(dirfd, path, how.flags, how.mode, how.resolve)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn how(flags: u64, mode: u64, resolve: u64) -> Result<How, i32> {
        let mut bytes = [0; HOW_SIZE];
        for (out, value) in bytes
            .as_chunks_mut::<8>()
            .0
            .iter_mut()
            .zip([flags, mode, resolve])
        {
            out.copy_from_slice(&value.to_le_bytes());
        }
        How::parse(&bytes, None)
    }

    #[test]
    fn validates_open_how_before_path_lookup() {
        #[cfg(not(keruba_x86))]
        let native_path_flags = PATH_FLAGS;
        #[cfg(keruba_x86)]
        let native_path_flags = to_x86_open(PATH_FLAGS as usize) as u32;
        let tar = how(native_path_flags.into(), 0, 0).unwrap();
        assert_eq!(tar.flags, PATH_FLAGS);
        assert!(tar.resolve.unrestricted());
        assert_eq!(how(u64::from(O_CREAT), 0o640, 0).unwrap().mode, 0o640);
        assert_eq!(how(u64::from(O_NOATIME), 0, 0).unwrap().flags, O_NOATIME);
        for (flags, mode, resolve) in [
            (1_u64 << 32, 0, 0),
            (u64::from(O_PATH | O_CREAT), 0, 0),
            (0, 0o640, 0),
            (u64::from(O_CREAT), 0o10000, 0),
            (0, 0, 0x18),
            (0, 0, 0x40),
        ] {
            assert_eq!(how(flags, mode, resolve).err(), Some(EINVAL));
        }
        assert_eq!(how(0, 0, 0x20).err(), Some(11));
    }
}
