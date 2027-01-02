# Xavier Nouveau render-node checks

[render-check.c](render-check.c) exercises the Linux DRM/Nouveau userspace ABI
on a 64-bit ARM Linux guest with 4 KiB pages. It uses libc and the render node
directly. The default node is `/dev/dri/renderD128`. An optional last argument
selects another node.

| Command | Checks |
| --- | --- |
| `render-check --discovery` | Nouveau version, GV11B chipset, VM initialization, graphics channel, Volta A class and binary syncobj |
| `render-check --syncobjs` | Create 1,027 live sync objects without a VM. Replace alternating objects via a duplicate descriptor, then check all wait results and destroy every handle. |
| `render-check --buffers` | Two independent GEM buffers, shared mappings and page offsets through duplicate file descriptors, and a live mapping after its GEM handle closes |
| `render-check --bindings` | Sparse VA reservation, mapping replacement and reservation release through `NOUVEAU_VM_BIND` |
| `render-check --switch` | Two graphics contexts. Draw on the second, then the first, then resume the second without resending its target, rectangle or color. |
| `render-check` | Discovery and buffers, then two overlapping Volta A rectangle clears in a 64 × 64 target. Checks the completion syncobj, every pixel and both guard pages after each clear. |

Run the three standalone checks independently during driver bring-up. All three
use CPU-side checks. The default run and `--switch` submit GPU work through
`NOUVEAU_EXEC`.

## Build and run

From the checkout on a host with the Debian arm64 cross compiler:

```sh
aarch64-linux-gnu-gcc-14 -std=c11 -O2 -Wall -Wextra -Werror -Wpedantic -Wformat=2 \
    compat/xavier/render/render-check.c -o render-check
```

Copy the executable to the guest. On a glibc ARM64 guest, run it directly. On
Alpine, use the arm64 glibc loader from the [NVK bundle](../nvk/README.md).
This example assumes the executable is at `/opt/render-check`.

```sh
/opt/nvk/lib/ld-linux-aarch64.so.1 --inhibit-cache --library-path /opt/nvk/lib \
    /opt/render-check --discovery
```

[Physical boot 106](../../results/xavier-20270101/gpu/render-node/README.md)
passed the three standalone checks. The default run reached `NOUVEAU_EXEC`,
which returned `EOPNOTSUPP` before the first clear.

## AArch64 cache operations

Mesa 26.1.6 on Tegra uses the CPU cache geometry when it sets up Vulkan
and can explicitly synchronize noncoherent buffers. [cache-ops.c](cache-ops.c)
exercises the same AArch64 instructions on one page of the calling process.
Run both modes independently. The first reads the cache type register.
The second cleans, then cleans and invalidates, then checks all 4,096 bytes.
The 64-byte step in this test targets Xavier's Carmel cores.

```sh
cc -std=c11 -O2 -Wall -Wextra -Werror cache-ops.c -o cache-ops
./cache-ops geometry
./cache-ops sync
```

[Linux arm64 SCTLR settings](https://github.com/torvalds/linux/blob/v6.12/arch/arm64/include/asm/sysreg.h#L825-L830) ·
[Mesa AArch64 cache operations](https://gitlab.freedesktop.org/mesa/mesa/-/blob/mesa-26.1.6/src/util/cache_ops_aarch64.c)
