#!/bin/sh
# SPDX-License-Identifier: MIT
# Run inside the documented Linux build environment. No guest execution.
set -eu

if [ "$#" != 3 ]; then
    echo 'usage: sh configure-linux-reference.sh ARM64_OR_X86_64 LINUX_TREE NEW_OUTPUT_DIR' >&2
    exit 2
fi

arch=$1
case "$arch" in
    arm64) seed=defconfig; cross=aarch64-linux-gnu- ;;
    x86_64) seed=x86_64_defconfig; cross=x86_64-linux-gnu- ;;
    *) echo "unsupported ARCH: $arch" >&2; exit 2 ;;
esac
src=$(cd "$2" && pwd -P)
export PATH=/usr/bin:/bin LC_ALL=C TZ=UTC

# No caller-supplied compiler flags, Kconfig overrides, or locale.
kmake() {
    env -i PATH="$PATH" LC_ALL=C TZ=UTC make -C "$src" \
        O="$out" ARCH="$arch" CROSS_COMPILE="$cross" "$@"
}

mkdir "$3" # Require a fresh build directory outside all checkouts.
out=$(cd "$3" && pwd -P)
[ "$(kmake -s kernelversion)" = 6.12.121 ] || {
    echo 'expected Linux 6.12.121; verify the source digest before configuration' >&2
    exit 1
}
kmake "$seed"
sym() { bash "$src/scripts/config" --file "$out/.config" "$@"; }
sym -e 64BIT -e BINFMT_ELF -e BLK_DEV_INITRD --set-str INITRAMFS_SOURCE '' \
    -e PRINTK -e TTY -e PROC_FS -e SYSFS -e DEVTMPFS -e TMPFS \
    -d RANDOMIZE_BASE -d LOCALVERSION_AUTO --set-str LOCALVERSION '' \
    -e DEBUG_INFO_NONE -d DEBUG_INFO_DWARF_TOOLCHAIN_DEFAULT -d DEBUG_INFO_BTF
case "$arch" in
    arm64)
        sym -e ARM64_4K_PAGES -d ARM64_16K_PAGES -d ARM64_64K_PAGES \
            -e ARM64_VA_BITS_48 -d ARM64_VA_BITS_39 -d ARM64_VA_BITS_52 \
            -d CPU_BIG_ENDIAN -d COMPAT -e ARM_GIC_V3 -e ARM_ARCH_TIMER \
            -e SERIAL_AMBA_PL011 -e SERIAL_AMBA_PL011_CONSOLE \
            --set-str CMDLINE '' -d CMDLINE_FORCE
        ;;
    x86_64)
        sym -d IA32_EMULATION -d X86_X32_ABI -d X86_5LEVEL \
            -d CMDLINE_BOOL -e SERIAL_8250 -e SERIAL_8250_CONSOLE
        ;;
esac
kmake olddefconfig

# Check that Kconfig resolved the wanted settings, not just the requests.
expect() {
    for line do
        grep -Fqx -- "$line" "$out/.config" || {
            echo "$arch: missing final setting: $line" >&2; exit 1
        }
    done
}
reject_enabled() {
    for name do
        if grep -Eq "^CONFIG_${name}=[ym]$" "$out/.config"; then
            echo "$arch: unexpectedly enabled: $name" >&2; exit 1
        fi
    done
}
expect CONFIG_64BIT=y CONFIG_BINFMT_ELF=y CONFIG_BLK_DEV_INITRD=y \
    'CONFIG_INITRAMFS_SOURCE=""' CONFIG_PRINTK=y CONFIG_TTY=y CONFIG_TMPFS=y \
    CONFIG_DEVTMPFS=y CONFIG_PROC_FS=y CONFIG_SYSFS=y CONFIG_DEBUG_INFO_NONE=y
reject_enabled RANDOMIZE_BASE LOCALVERSION_AUTO DEBUG_INFO_BTF
case "$arch" in
    arm64)
        expect CONFIG_ARM64=y CONFIG_ARM64_4K_PAGES=y CONFIG_ARM64_VA_BITS=48 \
            CONFIG_ARM_GIC_V3=y CONFIG_ARM_ARCH_TIMER=y CONFIG_SERIAL_AMBA_PL011=y \
            CONFIG_SERIAL_AMBA_PL011_CONSOLE=y 'CONFIG_CMDLINE=""'
        reject_enabled CPU_BIG_ENDIAN COMPAT CMDLINE_FORCE
        ;;
    x86_64)
        expect CONFIG_X86_64=y CONFIG_SERIAL_8250=y CONFIG_SERIAL_8250_CONSOLE=y
        reject_enabled IA32_EMULATION X86_X32_ABI X86_5LEVEL CMDLINE_BOOL
        ;;
esac
(cd "$out" && sha256sum .config)
