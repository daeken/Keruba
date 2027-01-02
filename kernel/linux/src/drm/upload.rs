//! A scanout may offer its page converter while reading the framebuffer.
//! Readers with aligned, pinned source pages can use it before dropping
//! their read-only mappings. Sparse files still fill raw XRGB pages.
use super::{FramePage, PAGE, Result};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Encoding {
    Xrgb,
    Converted,
}

/// Neither page may escape the scope of a single invocation.
pub type WritePage<'a> = dyn FnMut(&[u8; PAGE], &mut FramePage) + 'a;

pub struct Upload<'a> {
    pages: &'a mut [FramePage],
    converter: Option<&'a mut WritePage<'a>>,
}

impl<'a> Upload<'a> {
    pub fn new(pages: &'a mut [FramePage]) -> Self {
        Self {
            pages,
            converter: None,
        }
    }

    pub fn with_converter(pages: &'a mut [FramePage], converter: &'a mut WritePage<'a>) -> Self {
        Self {
            pages,
            converter: Some(converter),
        }
    }

    pub fn raw(self, fill: impl FnOnce(&mut [FramePage]) -> Result<()>) -> Result<Encoding> {
        fill(self.pages)?;
        Ok(Encoding::Xrgb)
    }

    /// Choose one operation for the entire image. Return the encoding only
    /// when the producer has successfully visited the entire page range.
    pub fn paged(
        self,
        fill: impl FnOnce(&mut [FramePage], &mut WritePage<'_>) -> Result<()>,
    ) -> Result<Encoding> {
        if let Some(convert) = self.converter {
            fill(self.pages, convert)?;
            Ok(Encoding::Converted)
        } else {
            fill(self.pages, &mut |src, dst| dst.0.copy_from_slice(src))?;
            Ok(Encoding::Xrgb)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn visit(pages: &mut [FramePage], write: &mut WritePage<'_>) -> Result<()> {
        for (i, dst) in pages.iter_mut().enumerate() {
            let src = [i as u8; PAGE];
            write(&src, dst);
            assert_eq!(src, [i as u8; PAGE]);
        }
        Ok(())
    }

    #[test]
    fn pinned_pages_use_the_offered_converter_once_per_page() {
        let mut dst = [const { FramePage([0; PAGE]) }; 3];
        let mut calls = 0usize;
        let mut invert = |src: &[u8; PAGE], out: &mut FramePage| {
            assert_eq!(src[0], calls as u8);
            calls += 1;
            out.0.fill(!src[0]);
        };
        let target = Upload::with_converter(&mut dst, &mut invert);
        assert_eq!(target.paged(visit), Ok(Encoding::Converted));
        assert_eq!(calls, dst.len());
        for (i, page) in dst.iter().enumerate() {
            assert_eq!(page.0, [!(i as u8); PAGE]);
        }
        assert_eq!(Upload::new(&mut dst).paged(visit), Ok(Encoding::Xrgb));
        for (i, page) in dst.iter().enumerate() {
            assert_eq!(page.0, [i as u8; PAGE]);
        }
    }

    #[test]
    fn raw_fallback_declines_conversion_and_failures_never_report_a_complete_image() {
        let mut dst = [const { FramePage([0; PAGE]) }; 2];
        let mut unused = |_: &[u8; PAGE], _: &mut FramePage| panic!("raw source");
        let target = Upload::with_converter(&mut dst, &mut unused);
        assert_eq!(
            target.raw(|pages| {
                pages[1].0.fill(93);
                Ok(())
            }),
            Ok(Encoding::Xrgb)
        );
        let mut convert = |_: &[u8; PAGE], page: &mut FramePage| page.0.fill(17);
        let target = Upload::with_converter(&mut dst, &mut convert);
        let result = target.paged(|pages, write| {
            write(&[0; PAGE], &mut pages[0]);
            Err(5)
        });
        assert_eq!(result, Err(5));
        assert_eq!(dst[0].0, [17; PAGE]);
        assert_eq!(dst[1].0, [93; PAGE]);
        assert_eq!(Upload::new(&mut dst).raw(|_| Err(5)), Err(5));
    }
}
