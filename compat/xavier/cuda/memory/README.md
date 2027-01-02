# Xavier R32.6.1 address-space and NvMap probes

Build the standalone Linux LP64 programs from the checkout root with the published Jetson Linux headers. Use native `gcc` on a Linux arm64 build host or the cross compiler below. [Header sources and checksums](../discovery/README.md#published-headers-and-build)

```sh
headers=target/bootstrap/session70/cuda-discovery-headers
for name in as-smoke nvmap-smoke nvmap-from-va clock-sync; do
    aarch64-linux-gnu-gcc -std=c11 -O2 -Wall -Wextra -Werror -Wpedantic \
        -static -isystem "$headers" "compat/xavier/cuda/memory/$name.c" -o "$name"
done
```

Run the probes separately on stock Jetson Linux or Keruba.

```sh
./as-smoke
./clock-sync
./nvmap-smoke
./nvmap-smoke --as-map
./nvmap-from-va
# Extra writer accounting check on Keruba
./nvmap-from-va --seal-write
```

- **`as-smoke`** opens `/dev/nvhost-ctrl-gpu`, creates a default kernel-managed GPU address space, closes the control fd, and reads the advertised VA regions. It prints the optional read-only syncpoint mapping or the errno returned by its query. It reserves two 4 KiB pages, checks the full interval against the advertised regions, duplicates the AS descriptor, closes the original, frees the reservation through the duplicate and closes the last descriptor. The test requires no allocated syncpoint or channel. [NVIDIA AS UAPI](https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/include/uapi/linux/nvgpu.h#L1837-L1882)
- **`nvmap-smoke`** opens only `/dev/nvmap`. It creates and allocates 64 KiB of cacheable system RAM using the IOVMM heap bit and requests 4 KiB alignment. It obtains another dma-buf descriptor with `NVMAP_IOC_GET_FD`, queries `NVMAP_IOC_PARAMETERS` through that handle, and checks size, heap and alignment. Two distinct `MAP_SHARED` mappings exchange full-buffer patterns in both directions. After unmapping the original alias and releasing the creation handle with scalar `NVMAP_IOC_FREE`, the test verifies the surviving alias again. R32's `GET_AVAILABLE_HEAPS` enumerates carveouts, so this test requests the system heap directly. [NVIDIA NvMap implementation](https://github.com/OE4T/linux-tegra-4.9/blob/24bb9fd5cc76d7358a2082cf8b8ad9753c5bd98f/nvidia/drivers/video/tegra/nvmap/nvmap_ioctl.c#L895-L910)
- **`nvmap-smoke --as-map`** adds a fresh AS, reserves 16 small pages, maps the surviving dma-buf at that exact VA using `MAP_BUFFER_EX` with uncompressed pitch-linear kind zero, then unmaps it and releases the VA. Run this mode when the GPU page-table backend is available. It checks the mapping ioctl contract. GPU execution and GPU-visible contents require a separate submission test. [NVIDIA mapping ABI](https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/include/uapi/linux/nvgpu.h#L1920-L2049)

- **`clock-sync`** queries the programmed GPCCLK rate without changing it. It reads the GPU syncpoint base and stride, duplicates the address space, closes the original descriptor, reserves two pages and requires the same base and stride on the duplicate. It checks the reported range and descriptor lifetime. It does not issue a syncpoint increment or a GPU read.
- **`nvmap-from-va`** registers the middle three pages of a five-page
  shared, size-sealed memfd as a cacheable NvMap object. It checks
  `NVMAP_IOC_PARAMETERS`, maps the returned dma-buf, changes the data
  through each view and checks both outer guards. It unmaps and remaps
  the source and continues through `NVMAP_IOC_FREE` and close of the
  NvMap control file. The source memfd stays open until the last view
  is gone. On Jetson Linux R32.6.1 an earlier test that closed the
  source file sooner exited on SIGSEGV. The passing comparison only
  covers the retained-file variant.
- **`nvmap-from-va --seal-write`** additionally checks Keruba’s writer
  accounting. A new write seal must return `EBUSY` while the writable
  dma-buf mapping is the only remaining mapping. After its final unmap
  the seal must succeed and a fresh reader must see the last pattern.
  This extra check is specific to Keruba. The installed Linux kernel
  accepted the seal earlier.

The [R32 FROM_VA interface](https://github.com/OE4T/linux-tegra-4.9/blob/24bb9fd5cc76d7358a2082cf8b8ad9753c5bd98f/nvidia/drivers/video/tegra/nvmap/nvmap_ioctl.c#L261-L294)
takes a page-aligned pointer and length. Keruba currently supports
explicit lengths in writable, contiguous mappings of one memfd, with
full 4 KiB pages and cacheable flags. Physical pages need not be
contiguous. Read-only, private and implicit-length registrations
remain unsupported. [Tide](../tide/README.md) exercises the same
operation through the CUDA Driver API, including after the source
descriptor has closed.

Each successful run ends with a `PASS` line and exit status zero. Invalid arguments return 2. A required operation or data mismatch returns 1.
