// SPDX-License-Identifier: MIT
__thread volatile int library_tls = 19;
volatile int library_bss;
int probe_library(int value) {
    library_bss += value;
    library_tls += value;
    return library_bss + library_tls;
}
