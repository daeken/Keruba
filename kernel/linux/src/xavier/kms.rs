//! Fixed HDMI scanout backed by GV11B's asynchronous copy engine.
//! The firmware retains the head, timing, PHY and LUT. Userspace has
//! ordinary cached shmem. Only the driver sees the actual scanout.
extern crate alloc;
use super::{SCANOUT, dynamic, gpu, runtime};
use alloc::{boxed::Box, vec::Vec};
use core::{arch::asm, ptr};
use keruba_linux::{
    drm::{self, Device, Scanout},
    layout::PAGE,
    vfs::{Node, Result, Vfs},
    xavier::loopback::{BYTES, PAGES},
};

#[repr(C, align(4096))]
#[derive(Clone)]
struct UploadPage([u8; PAGE]);
const _: () = assert!(BYTES == drm::FRAME_BYTES && PAGE == size_of::<UploadPage>());
const EIO: i32 = 5;

struct Display {
    original: Vec<u64>,
    upload: Vec<UploadPage>,
    frames: Vec<u64>,
    first: bool,
    retired: bool,
}

fn reserve<T>(count: usize) -> Result<Vec<T>> {
    let mut v = Vec::new();
    v.try_reserve_exact(count).map_err(|_| 12)?;
    Ok(v)
}

pub(crate) fn install_drm(fs: &mut Vfs<'_>) -> Result<Option<Device>> {
    // Only a physical boot that passed resource validation, swatch
    // readback and power release can claim this privileged mapping.
    if !gpu::claim() {
        return Ok(None);
    }
    let mut upload = reserve(PAGES)?;
    let mut frames = reserve(PAGES)?;
    let mut original = reserve(BYTES / 8)?;
    upload.resize(PAGES, UploadPage([0; PAGE]));
    for p in &upload {
        frames.push(dynamic::table_address(p.0.as_ptr().addr()));
    }
    for i in 0..BYTES / 8 {
        // SAFETY: exclusively owned, aligned 64-bit device reads bounded
        // by the preflighted, reserved CBoot image on CPU 0.
        original.push(unsafe { ptr::read_volatile((SCANOUT as *const u64).add(i)) });
    }
    runtime::driver_log(format_args!(
        "Keruba DRM saved={} upload={} pages first={:#x} last={:#x}\n",
        BYTES,
        PAGES,
        frames[0],
        frames[PAGES - 1]
    ));
    let display = Box::new(Display {
        original,
        upload,
        frames,
        first: true,
        retired: false,
    });
    Ok(Some(Device::new(fs.install_drm()?, display)))
}

impl Display {
    fn write_original(&self, blank: bool) {
        for (i, word) in self.original.iter().enumerate() {
            let pixel = if blank { 0xff00_0000_ff00_0000 } else { *word };
            // SAFETY: the driver is idle and CPU 0 has exclusive use of
            // this device alias. Every store is within the saved image.
            unsafe { ptr::write_volatile((SCANOUT as *mut u64).add(i), pixel) };
        }
        // SAFETY: finish the Device stores before the next job or return.
        unsafe { asm!("dsb sy", options(nostack)) };
    }

    fn compare(&self) -> usize {
        let mut wrong = 0;
        for (page, bytes) in self.upload.iter().enumerate() {
            for (i, expected) in bytes.0.chunks_exact(8).enumerate() {
                let index = page * (PAGE / 8) + i;
                // SAFETY: the CE job has completed and released the domain.
                // Same validated, bounded reads as the original snapshot.
                let got = unsafe { ptr::read_volatile((SCANOUT as *const u64).add(index)) };
                wrong += usize::from(got.to_le_bytes() != expected);
            }
        }
        wrong
    }
}

impl Scanout for Display {
    fn present(&mut self, fs: &Vfs<'_>, node: Node, gamma: &drm::gamma::Gamma) -> Result<()> {
        if self.retired {
            return Err(EIO);
        }
        let view = fs.file_view(node)?;
        let adjust = gamma != &drm::gamma::Gamma::IDENTITY;
        for (i, page) in self.upload.iter_mut().enumerate() {
            if view.read(i * PAGE, &mut page.0) != PAGE {
                return Err(EIO);
            }
            if adjust {
                gamma.apply(&mut page.0);
            }
            drm::rgb::convert(&mut page.0);
        }
        // SAFETY: exclusive CPU 0 dispatcher. The upload allocation cannot
        // move, be modified or drop until the domain has powered down.
        // Uncertain hardware ownership resets rather than returning here.
        let mut ok = unsafe { gpu::blit(&self.frames, self.first) };
        if ok && self.first {
            let wrong = self.compare();
            runtime::driver_log(format_args!(
                "Keruba DRM first blit checked_bytes={BYTES} wrong_u64={wrong}\n"
            ));
            ok = wrong == 0;
        }
        self.first = false;
        if !ok {
            self.retired = true;
            self.restore();
            return Err(EIO);
        }
        Ok(())
    }

    fn restore(&mut self) {
        self.write_original(false);
    }

    fn blank(&mut self) {
        self.write_original(true);
    }
}
