//! Native Linux x86-64 syscall numbers and operand conversions. The common
//! dispatcher uses arm64 numbers. Blocking operations keep the native request
//! in the scheduler so a signal or a retry sees the original registers.

use crate::{Kernel, Result, memory, sysfs};

const AT_FDCWD: usize = (-100i32) as usize;
const AT_SYMLINK_NOFOLLOW: usize = 0x100;
const AT_REMOVEDIR: usize = 0x200;
const O_CREAT_TRUNC_WRONLY: usize = 0o1101;
const TIOCGPTPEER: u32 = 0x5441;

const ARCH_SET_GS: i32 = 0x1001;
const ARCH_SET_FS: i32 = 0x1002;
const ARCH_GET_FS: i32 = 0x1003;
const ARCH_GET_GS: i32 = 0x1004;

/// Shared call numbers for requests whose operands have the same layout.
pub(crate) fn common_number(n: usize) -> Option<usize> {
    Some(match n {
        0 => 63,              // read
        1 => 64,              // write
        3 => 57,              // close
        5 => 80,              // fstat (native output layout selected in sysfs)
        8 => 62,              // lseek
        10 => 226,            // mprotect
        11 => 215,            // munmap
        12 => 214,            // brk
        13 => 134,            // rt_sigaction
        14 => 135,            // rt_sigprocmask
        15 => 139,            // rt_sigreturn
        17 => 67,             // pread64
        18 => 68,             // pwrite64
        19 => 65,             // readv
        20 => 66,             // writev
        24 => 124,            // sched_yield
        #[cfg(keruba_shared)]
        26 => 227, // msync
        32 => 23,             // dup
        35 => 101,            // nanosleep
        36 => 102,            // getitimer
        38 => 103,            // setitimer
        39 => 172,            // getpid
        40 => 71,             // sendfile
        41 => 198,            // socket
        42 => 203,            // connect
        43 => 202,            // accept
        44 => 206,            // sendto
        45 => 207,            // recvfrom
        46 => 211,            // sendmsg
        47 => 212,            // recvmsg
        48 => 210,            // shutdown
        49 => 200,            // bind
        50 => 201,            // listen
        51 => 204,            // getsockname
        52 => 205,            // getpeername
        53 => 199,            // socketpair
        54 => 208,            // setsockopt
        55 => 209,            // getsockopt
        59 => 221,            // execve
        60 => 93,             // exit
        61 => 260,            // wait4
        62 => 129,            // kill
        63 => 160,            // uname
        73 => 32,             // flock
        74 => 82,             // fsync
        75 => 83,             // fdatasync
        76 => 45,             // truncate
        77 => 46,             // ftruncate
        79 => 17,             // getcwd
        80 => 49,             // chdir
        81 => 50,             // fchdir
        91 => 52,             // fchmod
        93 => 55,             // fchown
        95 => 166,            // umask
        96 => 169,            // gettimeofday
        97 => 163,            // getrlimit
        99 => 179,            // sysinfo
        102 => 174,           // getuid
        104 => 176,           // getgid
        105 => 146,           // setuid
        106 => 144,           // setgid
        107 => 175,           // geteuid
        108 => 177,           // getegid
        109 => 154,           // setpgid
        110 => 173,           // getppid
        112 => 157,           // setsid
        113 => 145,           // setreuid
        114 => 143,           // setregid
        115 => 158,           // getgroups
        116 => 159,           // setgroups
        117 => 147,           // setresuid
        118 => 148,           // getresuid
        119 => 149,           // setresgid
        120 => 150,           // getresgid
        121 => 155,           // getpgid
        122 => 151,           // setfsuid
        123 => 152,           // setfsgid
        124 => 156,           // getsid
        125 => 90,            // capget
        126 => 91,            // capset
        127 => 136,           // rt_sigpending
        128 => 137,           // rt_sigtimedwait
        129 => 138,           // rt_sigqueueinfo
        130 => 133,           // rt_sigsuspend
        131 => 132,           // sigaltstack
        137 => 43,            // statfs
        138 => 44,            // fstatfs
        140 => 141,           // getpriority
        141 => 140,           // setpriority
        157 => 167,           // prctl
        160 => 164,           // setrlimit
        162 => 81,            // sync
        164 => 170,           // settimeofday
        165 => 40,            // mount
        166 => 39,            // umount2
        169 => 142,           // reboot
        170 => 161,           // sethostname
        186 => 178,           // gettid
        188..=199 => n - 183, // setxattr through fremovexattr
        200 => 130,           // tkill
        202 => 98,            // futex
        203 => 122,           // sched_setaffinity
        204 => 123,           // sched_getaffinity
        217 => 61,            // getdents64
        218 => 96,            // set_tid_address
        227 => 112,           // clock_settime
        228 => 113,           // clock_gettime
        229 => 114,           // clock_getres
        230 => 115,           // clock_nanosleep
        231 => 94,            // exit_group
        233 => 21,            // epoll_ctl (packed native layout selected in io)
        234 => 131,           // tgkill
        247 => 95,            // waitid
        #[cfg(feature = "disk")]
        254 => 27, // inotify_add_watch
        #[cfg(feature = "disk")]
        255 => 28, // inotify_rm_watch
        258 => 34,            // mkdirat
        260 => 54,            // fchownat
        262 => 79,            // newfstatat (native output layout selected in sysfs)
        263 => 35,            // unlinkat
        264 => 38,            // renameat
        265 => 37,            // linkat
        266 => 36,            // symlinkat
        267 => 78,            // readlinkat
        268 => 53,            // fchmodat
        269 => 48,            // faccessat
        270 => 72,            // pselect6
        271 => 73,            // ppoll
        280 => 88,            // utimensat
        281 => 22,            // epoll_pwait
        283 => 85,            // timerfd_create
        285 => 47,            // fallocate
        286 => 86,            // timerfd_settime
        287 => 87,            // timerfd_gettime
        288 => 242,           // accept4
        289 => 74,            // signalfd4
        290 => 19,            // eventfd2
        291 => 20,            // epoll_create1
        292 => 24,            // dup3
        #[cfg(feature = "disk")]
        294 => 26, // inotify_init1
        295 => 69,            // preadv
        296 => 70,            // pwritev
        302 => 261,           // prlimit64
        306 => 267,           // syncfs
        309 => 168,           // getcpu
        316 => 276,           // renameat2
        318 => 278,           // getrandom
        319 => 279,           // memfd_create
        322 => 281,           // execveat
        327 => 286,           // preadv2
        328 => 287,           // pwritev2
        332 => 291,           // statx
        424 => n,             // pidfd_send_signal
        429..=432 | 442 => n, // move_mount through fsmount, mount_setattr
        434 => n,             // pidfd_open
        436 => n,             // close_range
        437 => n,             // openat2 (embedded flags converted in sysfs)
        439 => n,             // faccessat2
        441 => n,             // epoll_pwait2
        452 => n,             // fchmodat2
        _ => return None,
    })
}

impl Kernel<'_> {
    pub(crate) fn dispatch_x86(&mut self, n: usize, a: [usize; 6]) -> Result<usize> {
        let [a0, a1, a2, a3, a4, a5] = a;
        match n {
            2 => self.dispatch(56, [AT_FDCWD, a0, sysfs::from_x86_open(a1), a2, 0, 0]), // open
            4 | 6 => {
                let flags = if n == 6 { AT_SYMLINK_NOFOLLOW } else { 0 };
                self.dispatch(79, [AT_FDCWD, a0, a1, flags, 0, 0]) // stat, lstat
            }
            7 => self.poll_x86(a0, a1 as u32 as usize, a2 as i32),
            9 => {
                // The mapping arena is wholly below 2 GiB, satisfying MAP_32BIT.
                const MAP_32BIT: usize = 0x40;
                self.dispatch(222, [a0, a1, a2, a3 & !MAP_32BIT, a4, a5])
            }
            16 if a1 as u32 == TIOCGPTPEER => {
                self.dispatch(29, [a0, a1, sysfs::from_x86_open(a2), 0, 0, 0])
            }
            16 => self.dispatch(29, a),                           // ioctl
            21 => self.dispatch(48, [AT_FDCWD, a0, a1, 0, 0, 0]), // access
            22 => self.dispatch(59, [a0, 0, 0, 0, 0, 0]),         // pipe
            23 => self.select_x86([a0 as u32 as usize, a1, a2, a3, a4, 0]),
            33 if a0 as i32 == a1 as i32 => self
                .dispatch(25, [a0, 1, 0, 0, 0, 0])
                .map(|_| a0 as u32 as usize), // dup2 to the same fd still validates it
            33 => self.dispatch(24, [a0, a1, 0, 0, 0, 0]), // dup2
            34 => self.signal_call(1001, a),               // pause
            37 => Ok(self.alarm_x86(a0 as u32)),
            56 => self.dispatch(220, [a0, a1, a2, a4, a3, 0]), // clone
            57 | 58 => self.legacy_fork(n == 58),              // fork, vfork
            72 => match a1 as i32 {
                3 => self.dispatch(25, a).map(sysfs::to_x86_open), // F_GETFL
                4 => self.dispatch(25, [a0, a1, sysfs::from_x86_open(a2), 0, 0, 0]), // F_SETFL
                _ => self.dispatch(25, a),
            },
            78 => self.getdents_x86(a0 as i32, a1, a2 as u32 as usize),
            82 => self.dispatch(38, [AT_FDCWD, a0, AT_FDCWD, a1, 0, 0]), // rename
            83 => self.dispatch(34, [AT_FDCWD, a0, a1, 0, 0, 0]),        // mkdir
            84 => self.dispatch(35, [AT_FDCWD, a0, AT_REMOVEDIR, 0, 0, 0]), // rmdir
            85 => self.dispatch(56, [AT_FDCWD, a0, O_CREAT_TRUNC_WRONLY, a1, 0, 0]), // creat
            86 => self.dispatch(37, [AT_FDCWD, a0, AT_FDCWD, a1, 0, 0]), // link
            87 => self.dispatch(35, [AT_FDCWD, a0, 0, 0, 0, 0]),         // unlink
            88 => self.dispatch(36, [a0, AT_FDCWD, a1, 0, 0, 0]),        // symlink
            89 => self.dispatch(78, [AT_FDCWD, a0, a1, a2, 0, 0]),       // readlink
            90 => self.dispatch(53, [AT_FDCWD, a0, a1, 0, 0, 0]),        // chmod
            92 | 94 => {
                let flags = if n == 94 { AT_SYMLINK_NOFOLLOW } else { 0 };
                self.dispatch(54, [AT_FDCWD, a0, a1, a2, flags, 0]) // chown, lchown
            }
            111 => self.dispatch(155, [0; 6]), // getpgrp
            132 => self.utime_x86(AT_FDCWD as i32, a0, a1, false), // utime
            158 => self.arch_prctl(a0 as i32, a1),
            201 => self.time_x86(a0),
            213 if a0 as i32 <= 0 => Err(22),
            213 => self.dispatch(20, [0; 6]), // epoll_create
            232 => self.dispatch(22, [a0, a1, a2, a3, 0, 0]), // epoll_wait
            #[cfg(feature = "disk")]
            253 => self.dispatch(26, [0; 6]), // inotify_init
            235 => self.utime_x86(AT_FDCWD as i32, a0, a1, true), // utimes
            257 => self.dispatch(56, [a0, a1, sysfs::from_x86_open(a2), a3, 0, 0]), // openat
            261 => self.utime_x86(a0 as i32, a1, a2, true), // futimesat
            270 | 271 => {
                let mut args = a;
                // pselect6 takes a signed int count, ppoll an unsigned int.
                let count = usize::from(n == 271);
                args[count] = args[count] as u32 as usize;
                let result = self.dispatch(common_number(n).unwrap(), args);
                if result.is_ok() {
                    let _ = self.sleep_remainder_x86(n, a);
                }
                result
            }
            282 => self.dispatch(74, [a0, a1, a2, 0, 0, 0]), // signalfd
            284 => self.dispatch(19, [a0, 0, 0, 0, 0, 0]),   // eventfd
            293 => self.dispatch(59, [a0, sysfs::from_x86_open(a1), 0, 0, 0, 0]), // pipe2
            297 => self.signal_call(240, a),                 // rt_tgsigqueueinfo
            _ => self.dispatch(common_number(n).ok_or(38)?, a),
        }
    }

    pub(crate) fn sleep_remainder_x86(&mut self, n: usize, a: [usize; 6]) -> Result<()> {
        if n == 23 {
            // The optional timeout update does not change the syscall result.
            let _ = self.select_remainder(a[4]);
            return Ok(());
        }
        match common_number(n) {
            Some(common) => self.sleep_remainder(common, a),
            None => Ok(()),
        }
    }

    fn arch_prctl(&mut self, code: i32, value: usize) -> Result<usize> {
        match code {
            ARCH_SET_FS | ARCH_SET_GS => {
                validate_tls_base(value)?;
                let regs = &mut self.task_mut().ctx_mut().regs;
                if code == ARCH_SET_FS {
                    regs.tls = value;
                } else {
                    regs.x[15] = value;
                }
            }
            ARCH_GET_FS | ARCH_GET_GS => {
                let regs = &self.task().ctx().regs;
                let base = if code == ARCH_GET_FS {
                    regs.tls
                } else {
                    regs.x[15]
                };
                self.copyout(value, &base.to_le_bytes())?;
            }
            _ => return Err(22),
        }
        Ok(0)
    }
}

pub(crate) fn validate_tls_base(base: usize) -> Result<()> {
    if base >= memory::USER_LIMIT {
        return Err(1); // EPERM, matching the architecture's task-size check.
    }
    Ok(())
}

#[cfg(all(test, not(any(feature = "disk", keruba_network))))]
mod tests;
