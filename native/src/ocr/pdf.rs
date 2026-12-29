//! Renders PDF pages to pictures with `hayro`, a PDF rasteriser written in pure
//! Rust: no pdfium or poppler library to ship, so Linux, macOS and Windows
//! builds need nothing beyond the lockfile. It decodes the image formats scans
//! use (DCT, JPEG 2000, JBIG2, CCITT) with its own pure-Rust decoders.

use hayro::hayro_interpret::InterpreterSettings;
use hayro::hayro_syntax::Pdf;
use hayro::vello_cpu::color::palette::css::WHITE;
use hayro::{PixmapSettings, RenderCache, RenderSettings, render};
use quill_core::ocr::{Image, PageRenderer};

/// The longest side a page is rendered at, in pixels: the detector shrinks
/// anything past 2000 anyway, and a poster-sized page must not take gigabytes.
const MAX_SIDE: f32 = 4096.0;
/// PDF user space is 72 units to the inch.
const POINTS_PER_INCH: f32 = 72.0;

pub(super) struct Hayro;

impl PageRenderer for Hayro {
    fn render(&self, pdf: &[u8], max_pages: usize, dpi: u32) -> Result<Vec<Image>, String> {
        let document = Pdf::new(pdf.to_vec()).map_err(|err| format!("could not open the PDF: {err:?}"))?;
        let cache = RenderCache::new();
        let interpreter = InterpreterSettings::default();
        let settings = RenderSettings::default();
        let mut images = Vec::new();
        for page in document.pages().iter().take(max_pages) {
            let (width, height) = page.render_dimensions();
            let longest = width.max(height).max(1.0);
            let scale = (dpi as f32 / POINTS_PER_INCH).min(MAX_SIDE / longest);
            let pixmap = render(
                page,
                &cache,
                &interpreter,
                &settings,
                &PixmapSettings { x_scale: scale, y_scale: scale, bg_color: WHITE },
            );
            let (width, height) = (u32::from(pixmap.width()), u32::from(pixmap.height()));
            // Premultiplied RGBA over an opaque white background: alpha is 255.
            let rgb =
                pixmap.data_as_u8_slice().as_chunks::<4>().0.iter().flat_map(|px| [px[0], px[1], px[2]]).collect();
            images.push(Image::new(width, height, rgb)?);
        }
        if images.is_empty() {
            return Err("the PDF has no pages".into());
        }
        Ok(images)
    }
}
