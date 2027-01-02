//! AArch64 upload for a single shared red, green and blue transfer curve.
//! The caller checks the three LUTs first. Each round maps 16 full pixels.
//! No floating point, saturating operations, or use of callee-saved vectors.
use core::arch::asm;

#[repr(C, align(16))]
pub(super) struct Table(pub [u8; 256]);

impl Table {
    pub(super) fn apply(&self, page: &mut [u8; 4096]) {
        self.convert(None, page);
    }

    pub(super) fn copy_page(&self, source: &[u8; 4096], page: &mut [u8; 4096]) {
        self.convert(Some(source), page);
    }

    fn convert(&self, source: Option<&[u8; 4096]>, page: &mut [u8; 4096]) {
        let dst = page.as_mut_ptr();
        let src = source.map_or(dst.cast_const(), |bytes| bytes.as_ptr());
        // SAFETY: the four LD1s read the entire 256-byte table once.
        // Both cursors advance 64 bytes in each of 64 iterations. The
        // source is either a distinct read-only page or the destination
        // itself. LD4 reads the entire group before ST4 overwrites it.
        // No reference to the source escapes this call. The kernel saves
        // every user vector on exception entry and enables Advanced SIMD.
        unsafe {
            asm!(
                ".arch_extension simd",
                "ld1 {{v16.16b-v19.16b}}, [{table}], #64",
                "ld1 {{v20.16b-v23.16b}}, [{table}], #64",
                "ld1 {{v24.16b-v27.16b}}, [{table}], #64",
                "ld1 {{v28.16b-v31.16b}}, [{table}]",
                "movi v7.16b, #255",
                "2:",
                // Read B,G,R,X and produce R,G,B,255. TBL selects the
                // first bank or zero. TBX retains its prior result on
                // miss. Subtract 64 modulo 256 before each later bank.
                "ld4 {{v0.16b-v3.16b}}, [{source}], #64",
                "movi v3.16b, #64",
                "tbl v4.16b, {{v16.16b-v19.16b}}, v2.16b",
                "tbl v5.16b, {{v16.16b-v19.16b}}, v1.16b",
                "tbl v6.16b, {{v16.16b-v19.16b}}, v0.16b",
                "sub v2.16b, v2.16b, v3.16b",
                "sub v1.16b, v1.16b, v3.16b",
                "sub v0.16b, v0.16b, v3.16b",
                "tbx v4.16b, {{v20.16b-v23.16b}}, v2.16b",
                "tbx v5.16b, {{v20.16b-v23.16b}}, v1.16b",
                "tbx v6.16b, {{v20.16b-v23.16b}}, v0.16b",
                "sub v2.16b, v2.16b, v3.16b",
                "sub v1.16b, v1.16b, v3.16b",
                "sub v0.16b, v0.16b, v3.16b",
                "tbx v4.16b, {{v24.16b-v27.16b}}, v2.16b",
                "tbx v5.16b, {{v24.16b-v27.16b}}, v1.16b",
                "tbx v6.16b, {{v24.16b-v27.16b}}, v0.16b",
                "sub v2.16b, v2.16b, v3.16b",
                "sub v1.16b, v1.16b, v3.16b",
                "sub v0.16b, v0.16b, v3.16b",
                "tbx v4.16b, {{v28.16b-v31.16b}}, v2.16b",
                "tbx v5.16b, {{v28.16b-v31.16b}}, v1.16b",
                "tbx v6.16b, {{v28.16b-v31.16b}}, v0.16b",
                "st4 {{v4.16b-v7.16b}}, [{pixels}], #64",
                "subs {left}, {left}, #1",
                "b.ne 2b",
                source = inout(reg) src => _,
                pixels = inout(reg) dst => _,
                table = inout(reg) self.0.as_ptr() => _,
                left = inout(reg) 64usize => _,
                out("v0") _, out("v1") _, out("v2") _, out("v3") _,
                out("v4") _, out("v5") _, out("v6") _, out("v7") _,
                out("v16") _, out("v17") _, out("v18") _, out("v19") _,
                out("v20") _, out("v21") _, out("v22") _, out("v23") _,
                out("v24") _, out("v25") _, out("v26") _, out("v27") _,
                out("v28") _, out("v29") _, out("v30") _, out("v31") _,
                options(nostack),
            );
        }
    }
}
