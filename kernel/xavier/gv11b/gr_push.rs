//! Volta A (C36F) GPFIFO descriptors and a polled HOST completion packet.
//! All returned words are little endian. Inputs are byte addresses and lengths.
//!
//! The caller validates residency, ownership, and read/write access in the
//! submitting GPU VM. Reserve one GPFIFO slot after all user entries for the
//! kernel tail, including when a sync-only batch has no user pushes. Publish
//! the immutable tail and descriptors to DMA before updating GP_PUT.
//!
//! On an ordinary graphics channel with one VEID, the GR and GR-copy engines
//! can both receive work. A switch between them completes and idles the old
//! engine and flushes to system memory before dispatching to the new engine.
//! HOST methods ignore their subchannel field. A WFI-enabled HOST release
//! waits for the last engine, performs a system memory barrier, and writes
//! its payload. This orders the channel's preceding graphics, compute and
//! inline copy work before a poll observes that payload. A concurrent channel,
//! dedicated async copy queue, or independently executing VEID needs its own
//! completion and an explicit dependency or software join.
//!
//! Use a kernel-owned, coherently observable report word whose value differs
//! from the expected token before submission. Prevent user writes to it,
//! retain the word and command storage through completion/quiescence, and
//! use the platform DMA acquire/cache synchronization before consuming output.
//! Multiple in-flight jobs need distinct report slots or an ordered sequence
//! comparison that tolerates a later report overwriting an earlier one.
//! A channel fault/timeout takes the recovery path. GP_GET reflects fetch
//! progress. The client must bring writes out of engine-private caches using
//! the appropriate graphics/compute barriers before they need host visibility.
//! The HOST system barrier orders writes at the coherence point (GV100
//! dev_pbdma.ref.txt:3894–3913). It does not itself flush a shader cache.
//!
//! NVIDIA's [GV100 GP entry semantics](https://github.com/NVIDIA/open-gpu-doc/blob/9fdf5c4062007929d9f4e6cbad9c9771fe61b880/manuals/volta/gv100/dev_pbdma.ref.txt#L120-L154),
//! [semaphore release ordering](https://github.com/NVIDIA/open-gpu-doc/blob/9fdf5c4062007929d9f4e6cbad9c9771fe61b880/manuals/volta/gv100/dev_pbdma.ref.txt#L3430-L3453),
//! [engine-switch semantics](https://github.com/NVIDIA/open-gpu-doc/blob/9fdf5c4062007929d9f4e6cbad9c9771fe61b880/manuals/volta/gv100/dev_ram.ref.txt#L961-L1000),
//! and [WFI engine/VEID scope](https://github.com/NVIDIA/open-gpu-doc/blob/9fdf5c4062007929d9f4e6cbad9c9771fe61b880/manuals/volta/gv100/dev_pbdma.ref.txt#L4190-L4229).
//! [C36F method and entry fields](https://github.com/NVIDIA/open-gpu-kernel-modules/blob/f6913565e860631c94879f463d0f3e0a7e7da9e2/src/common/sdk/nvidia/inc/class/clc36f.h#L201-L278).
//! Nouveau [user entries](https://github.com/torvalds/linux/blob/4282ca8931bb8199f569bb2bb46752b22b6b31f4/drivers/gpu/drm/nouveau/nvif/chan506f.c#L15-L31)
//! and [Volta fence emission](https://github.com/torvalds/linux/blob/4282ca8931bb8199f569bb2bb46752b22b6b31f4/drivers/gpu/drm/nouveau/gv100_fence.c#L16-L42).
//! NVIDIA [GV11B silicon semaphore sequence](https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/gv11b/fifo_gv11b.c#L1833-L1868).

const VA_END: u64 = 1 << 40;
pub const MAX_PUSH_BYTES: u32 = 0x1f_ffff * 4;
/// DRM_NOUVEAU_EXEC_PUSH_NO_PREFETCH (per drm_nouveau_exec_push).
pub const NO_PREFETCH: u32 = 1;
pub const FENCE_WORDS: usize = 6;
pub const FENCE_BYTES: u32 = FENCE_WORDS as u32 * 4;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    Address,
    Length,
    Flags,
}

fn address(va: u64, bytes: u32) -> Result<(), Error> {
    if va & 3 != 0 || va >= VA_END || u64::from(bytes) > VA_END - va {
        return Err(Error::Address);
    }
    Ok(())
}

fn entry(va: u64, bytes: u32, subroutine: bool, wait_fetch: bool) -> Result<[u32; 2], Error> {
    if bytes == 0 || bytes & 3 != 0 || bytes > MAX_PUSH_BYTES {
        return Err(Error::Length);
    }
    address(va, bytes)?;
    // Unconditional fetch, USER privilege. LEVEL controls which GET is
    // tracked. SYNC_WAIT applies to the segment described by THIS entry.
    let descriptor = ((va >> 32) as u32)
        | (u32::from(subroutine) << 9)
        | ((bytes / 4) << 10)
        | (u32::from(wait_fetch) << 31);
    Ok([(va as u32).to_le(), descriptor.to_le()])
}

/// User EXEC descriptor. NO_PREFETCH delays fetching the current segment until
/// HOST has parsed the previous one. It does not wait for prior engine work.
pub fn exec_entry(va: u64, bytes: u32, flags: u32) -> Result<[u32; 2], Error> {
    if flags & !NO_PREFETCH != 0 {
        return Err(Error::Flags);
    }
    entry(va, bytes, true, flags & NO_PREFETCH != 0)
}

/// Main-level descriptor for an already-published kernel command segment.
pub fn kernel_entry(va: u64, bytes: u32) -> Result<[u32; 2], Error> {
    entry(va, bytes, false, false)
}

const fn increment(method: u32, words: u32) -> u32 {
    (1 << 29) | (words << 16) | (method >> 2)
}

/// End-of-stream HOST semaphore. Only the 32-bit report word is written.
/// Nouveau's interrupt-driven path also issues a subsequent SYS_MEMBAR and
/// non-stall interrupt. This polled path uses the barrier built into the
/// WFI-enabled release itself, which precedes the report store.
pub fn completion(report_va: u64, token: u32) -> Result<[u32; FENCE_WORDS], Error> {
    address(report_va, 4)?;
    const SEM_ADDR_LO: u32 = 0x5c;
    const SEM_EXECUTE: u32 = 0x6c;
    const RELEASE: u32 = 1;
    const RELEASE_WFI_EN: u32 = 1 << 20;
    Ok([
        increment(SEM_ADDR_LO, 3),
        report_va as u32,
        (report_va >> 32) as u32,
        token,
        increment(SEM_EXECUTE, 1),
        RELEASE | RELEASE_WFI_EN, // 32-bit payload, timestamp disabled.
    ]
    .map(u32::to_le))
}

/// A driver-owned write alias of one leased T194 host1x shim page.
/// The dispatcher validates the lease and computes the VA from its ID.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Signal {
    pub va: u64,
    pub wfi: bool,
}

const SIGNAL_WORDS: usize = 10;
pub const MAX_TAIL_BYTES: u32 = FENCE_BYTES + 4 * SIGNAL_WORDS as u32;
pub struct Tail {
    words: [u32; SIGNAL_WORDS + FENCE_WORDS],
    len: usize,
}

impl Tail {
    /// R32 gv11b_fifo_add_syncpt_incr_cmd, followed by our independent
    /// private WFI completion. A write to the shim increments the counter.
    /// One main-level descriptor covers both, even for a fence-only batch.
    /// https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/gv11b/fifo_gv11b.c#L2025-L2064
    pub fn new(report_va: u64, token: u32, signal: Option<Signal>) -> Result<Self, Error> {
        let mut words = [0; SIGNAL_WORDS + FENCE_WORDS];
        let offset = if let Some(Signal { va, wfi }) = signal {
            if va == 0 || !va.is_multiple_of(4096) {
                return Err(Error::Address);
            }
            address(va, 4096)?;
            for (pair, (method, value)) in words[..SIGNAL_WORDS].chunks_exact_mut(2).zip([
                (0x5c, va as u32),
                (0x60, (va >> 32) as u32),
                (0x64, 0),
                (0x68, 0),
                (0x6c, 1 | (u32::from(wfi) << 20)),
            ]) {
                pair.copy_from_slice(&[increment(method, 1).to_le(), value.to_le()]);
            }
            SIGNAL_WORDS
        } else {
            0
        };
        let len = offset + FENCE_WORDS;
        words[offset..len].copy_from_slice(&completion(report_va, token)?);
        Ok(Self { words, len })
    }

    pub fn words(&self) -> &[u32] {
        &self.words[..self.len]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shim_increment_precedes_the_private_release_even_when_wfi_is_suppressed() {
        let fence = completion(0x80_0000_0100, 0x1234_5678).unwrap();
        assert_eq!(
            Tail::new(0x80_0000_0100, 0x1234_5678, None)
                .unwrap()
                .words(),
            fence
        );
        for (wfi, execute) in [(true, 0x0010_0001), (false, 1)] {
            let signal = Some(Signal {
                va: 0x1f_0040_1000,
                wfi,
            });
            let t = Tail::new(0x80_0000_0100, 0x1234_5678, signal).unwrap();
            assert_eq!(t.words().len() * 4, 64);
            assert_eq!(
                t.words()[..10],
                [
                    0x20010017, 0x401000, 0x20010018, 0x1f, 0x20010019, 0, 0x2001001a, 0,
                    0x2001001b, execute
                ]
                .map(u32::to_le)
            );
            assert_eq!(t.words()[10..], fence);
        }
        for va in [0, 1, 0x4004, VA_END, u64::MAX] {
            assert!(matches!(
                Tail::new(0x4000, 1, Some(Signal { va, wfi: true })),
                Err(Error::Address)
            ));
        }
    }

    #[test]
    fn upper_va_level_and_sync_are_independent_of_fetch_address_and_length() {
        let va = 0xa5_ffff_fffc;
        let bytes = 8;
        for (desc, level, sync) in [
            (kernel_entry(va, bytes), 0, 0),
            (exec_entry(va, bytes, 0), 1, 0),
            (exec_entry(va, bytes, NO_PREFETCH), 1, 1),
        ] {
            let [lo, hi] = desc.unwrap().map(u32::from_le);
            let addr = (u64::from(hi & 0xff) << 32) | u64::from(lo & !3);
            assert_eq!(addr, va);
            assert_eq!(lo & 3, 0);
            assert_eq!(hi & (1 << 8), 0);
            assert_eq!((hi >> 9) & 1, level);
            assert_eq!((hi >> 10) & 0x1f_ffff, bytes / 4);
            assert_eq!(hi >> 31, sync);
        }
    }

    #[test]
    fn limits_cover_last_word_maximum_length_alignment_and_flags() {
        assert_eq!(MAX_PUSH_BYTES, 0x7ffffc);
        let high = exec_entry(VA_END - 4, 4, NO_PREFETCH)
            .unwrap()
            .map(u32::from_le);
        assert_eq!(high, [0xffff_fffc, 0x8000_06ff]);
        let max = exec_entry(VA_END - u64::from(MAX_PUSH_BYTES), MAX_PUSH_BYTES, 0)
            .unwrap()
            .map(u32::from_le);
        assert_eq!(max[1], 0x7fff_feff);
        for va in [1, VA_END - 4, VA_END, u64::MAX - 3] {
            assert_eq!(kernel_entry(va, 8), Err(Error::Address));
        }
        for bytes in [0, 1, 3, 5, MAX_PUSH_BYTES + 4, u32::MAX] {
            assert_eq!(exec_entry(0x1000, bytes, 0), Err(Error::Length));
        }
        assert_eq!(exec_entry(0x1000, 4, 2), Err(Error::Flags));
        // Legacy GEM_PUSHBUF embeds its flag in the length. EXEC does not.
        assert_eq!(exec_entry(0x1000, 4, 1 << 23), Err(Error::Flags));
    }

    #[test]
    fn decode_completion_as_four_c36f_methods_and_one_report_word() {
        for (va, token) in [(0x01_0000_0004, 0), (0xff_ffff_fffc, 0xfade_7654)] {
            let words = completion(va, token).unwrap().map(u32::from_le);
            let mut cursor = 0;
            let mut decoded = Vec::new();
            while cursor < words.len() {
                let header = words[cursor];
                cursor += 1;
                assert_eq!(header >> 29, 1); // incrementing
                assert_eq!((header >> 13) & 7, 0);
                let count = ((header >> 16) & 0x1fff) as usize;
                let base = (header & 0x1fff) * 4;
                for (index, value) in words[cursor..cursor + count].iter().enumerate() {
                    decoded.push((base + 4 * index as u32, *value));
                }
                cursor += count;
            }
            assert_eq!(
                decoded,
                [
                    (0x5c, va as u32),
                    (0x60, (va >> 32) as u32),
                    (0x64, token),
                    (0x6c, 0x00100001)
                ]
            );
        }
        assert_eq!(FENCE_BYTES, 24);
        assert_eq!(
            kernel_entry(0x1_0000_4000, FENCE_BYTES)
                .unwrap()
                .map(u32::from_le),
            [0x4000, 0x1801]
        );
        for bad in [3, VA_END, VA_END + 4, u64::MAX] {
            assert_eq!(completion(bad, 1), Err(Error::Address));
        }
    }
}
