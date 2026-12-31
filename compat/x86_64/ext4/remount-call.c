/* SPDX-License-Identifier: MIT */
/* x86-64 build of the raw probe embedded in compat/ext4/test_remount.py. */
#include "ext4-abi.h"

enum { READ_ONLY = 1, REMOUNT = 32 };

int guest_main(usize argc, char **argv) {
    if (argc != 4 && argc != 5)
        return 125;
    long expected;
    switch (argv[3][0]) {
    case 'o': expected = 0; break;
    case 'b': expected = -16; break;
    case 'd': expected = -13; break;
    case 'i': expected = -22; break;
    default: return 125;
    }
    long source = argc == 5 ? (long)"/nonexistent-remount-source" : 0;
    long type = argc == 5 ? (long)"ignored-remount-type" : 0;
    long flags = REMOUNT | (argv[2][1] == 'o' ? READ_ONLY : 0);
    long result = call(MOUNT, source, (long)argv[1], type, flags, 0, 0);
    if (result == expected)
        return 0;
    return result < 0 && result > -125 ? -result : 125;
}
