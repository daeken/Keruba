# Xavier GV11B GPFIFO fetch descriptor

Run the linked proof, negative controls and native copy tests with the pinned
toolchain. [Toolchain instructions](../../docs/verification.md)

```sh
VERUS=/absolute/path/to/verus python3 -B verification/gv11b-gpfifo/verify.py
```

The driver and proof expand the same encoder. It accepts exactly four-byte
aligned pushbuffer virtual addresses with 1 to 2,097,151 dwords and an
exclusive end at or below 4 GiB. It outputs the address in word zero and
the exact dword count in word one's bits 30 through 10. The alignment bits,
conditional-fetch bit, high-address bits, privilege bit, level bit and sync
bit are clear. The native driver stores the two resulting numeric words
little-endian in the descriptor. [Shared source](../../kernel/xavier/gv11b/gpfifo.rs)
· [Native entry point](../../kernel/xavier/gv11b/copy.rs) · [Proof](proof.rs)
· [Volta GPFIFO class definition](https://github.com/NVIDIA/open-gpu-kernel-modules/blob/f6913565e860631c94879f463d0f3e0a7e7da9e2/src/common/sdk/nvidia/inc/class/clc36f.h#L262)

The runner requires six altered implementations to fail Verus and exercises
the full native encoder, including its endianness conversion. DMA mapping,
memory ordering, engine execution and fences require separate evidence.
