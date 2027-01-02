# Large lazy userspace VA probe

This Linux LP64 probe reserves 96 MiB, 33,470,926,848 bytes with an 8 GiB hint, and 536,866,816 bytes. Each request uses anonymous private PROT_NONE memory. The probe checks whether the hinted interval was available and reports whether mmap honored the hint. It reads /proc/self/maps in 4 KiB chunks and checks private PROT_NONE coverage across any merged or split records.

The probe unmaps the first 167,215,104 bytes of the third reservation and checks that the prefix is a hole and the suffix remains reserved. It then releases all remaining reservations and verifies that each original interval is empty. It leaves the inaccessible pages untouched and prints only status fields.

Build directly on Linux arm64 or cross-compile from the checkout root.

    aarch64-linux-gnu-gcc -std=c11 -O2 -Wall -Wextra -Werror -static \
        compat/xavier/cuda/va-reserve/va-reserve.c -o va-reserve
    ./va-reserve

On an otherwise available hint interval, expected output is

    hint_available=true hint_match=true
    reservations=pass maps_mode=---p ranges=3
    partial_munmap=pass prefix=hole suffix=---p
    PASS lazy-va reservations=3 released=all
