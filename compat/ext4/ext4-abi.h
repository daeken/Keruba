/* SPDX-License-Identifier: MIT */
#ifndef KERUBA_EXT4_ABI_H
#define KERUBA_EXT4_ABI_H

#include "raw-call.h"

#if defined(__aarch64__)
#define ABI(aarch64, x86_64) (aarch64)
#elif defined(__x86_64__) && defined(__LP64__)
#define ABI(aarch64, x86_64) (x86_64)
#else
#error "ext4 probes require a supported 64-bit Linux ABI"
#endif

/* Native Linux syscall numbers. The raw-call header provides the trap. */
enum {
    READ = ABI(63, 0),
    WRITE = ABI(64, 1),
    CLOSE = ABI(57, 3),
    FSTAT = ABI(80, 5),
    LSEEK = ABI(62, 8),
    MMAP = ABI(222, 9),
    MUNMAP = ABI(215, 11),
    PREAD = ABI(67, 17),
    PWRITE = ABI(68, 18),
    MSYNC = ABI(227, 26),
    DUP = ABI(23, 32),
    GETPID = ABI(172, 39),
    SENDFILE = ABI(71, 40),
    CLONE = ABI(220, 56),
    EXIT = ABI(93, 60),
    WAIT4 = ABI(260, 61),
    FSYNC = ABI(82, 74),
    FTRUNCATE = ABI(46, 77),
    FCHMOD = ABI(52, 91),
    FSTATFS = ABI(44, 138),
    MOUNT = ABI(40, 165),
    UMOUNT2 = ABI(39, 166),
    REBOOT = ABI(142, 169),
    SETXATTR = ABI(5, 188),
    LSETXATTR = ABI(6, 189),
    FSETXATTR = ABI(7, 190),
    GETXATTR = ABI(8, 191),
    LGETXATTR = ABI(9, 192),
    FGETXATTR = ABI(10, 193),
    LISTXATTR = ABI(11, 194),
    LLISTXATTR = ABI(12, 195),
    FLISTXATTR = ABI(13, 196),
    REMOVEXATTR = ABI(14, 197),
    LREMOVEXATTR = ABI(15, 198),
    FREMOVEXATTR = ABI(16, 199),
    OPENAT = ABI(56, 257),
    MKDIRAT = ABI(34, 258),
    UNLINKAT = ABI(35, 263),
    RENAMEAT = ABI(38, 264),
    LINKAT = ABI(37, 265),
    FALLOCATE = ABI(47, 285),
    RENAMEAT2 = ABI(276, 316),
};

/* Native struct stat size and st_nlink field. The probes use the same
 * st_ino, st_size and st_blocks offsets on both architectures. */
enum {
    STAT_BYTES = ABI(128, 144),
    STAT_NLINK_OFFSET = ABI(20, 16),
    STAT_NLINK_BYTES = ABI(4, 8),
    DIRECTORY = ABI(040000, 0200000),
};

#undef ABI
#endif
