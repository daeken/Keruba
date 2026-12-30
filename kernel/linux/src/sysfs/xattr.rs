//! AArch64 has four groups of three xattr calls. Each group has a
//! following path, a non-following path and a file descriptor form.
use super::*;

const E2BIG: i32 = 7;
const ENOSPC: i32 = 28;
const VALUE_MAX: usize = 65536;
// The inode tail bounds both the value and the full name list. Each
// entry's 16-byte header exceeds the user. prefix and NUL terminator.
const INLINE: usize = 96;

impl Kernel<'_> {
    pub(crate) fn fs_xattr(&mut self, num: usize, a: [usize; 6]) -> Result<usize, i32> {
        let node = match num {
            5 | 8 | 11 | 14 => self.fs_at_node(AT_FDCWD, a[0], 0)?,
            6 | 9 | 12 | 15 => self.fs_at_node(AT_FDCWD, a[0], AT_SYMLINK_NOFOLLOW)?,
            7 | 10 | 13 | 16 => {
                let fd = a[0] as i32;
                self.fs_data_fd(fd)?;
                self.fs_fd_node(fd, EOPNOTSUPP)?
            }
            _ => return Err(ENOSYS),
        };
        let mut data = [0u8; INLINE];
        if matches!(num, 11..=13) {
            let n = self.fs.listxattr(node, &mut data[..a[2].min(INLINE)])?;
            if a[2] != 0 && n != 0 {
                self.copyout(a[1], &data[..n])?;
            }
            return Ok(n);
        }
        let mut name = [0; 256];
        let n = match self.cstr(a[1], &mut name) {
            Ok(0) | Err(ENAMETOOLONG) => return Err(ERANGE),
            result => result?,
        };
        let name = &name[..n];
        match num {
            5..=7 => {
                if a[4] as u32 & !3 != 0 {
                    return Err(EINVAL);
                }
                if a[3] > VALUE_MAX {
                    return Err(E2BIG);
                }
                let value = data.get_mut(..a[3]).ok_or(ENOSPC)?;
                if !value.is_empty() {
                    self.copyin(a[2], value)?;
                }
                self.fs.setxattr(node, name, value, a[4] as u32)?;
                Ok(0)
            }
            8..=10 => {
                let n = self
                    .fs
                    .getxattr(node, name, &mut data[..a[3].min(INLINE)])?;
                if a[3] != 0 && n != 0 {
                    self.copyout(a[2], &data[..n])?;
                }
                Ok(n)
            }
            14..=16 => self.fs.removexattr(node, name).map(|()| 0),
            _ => Err(ENOSYS),
        }
    }
}
