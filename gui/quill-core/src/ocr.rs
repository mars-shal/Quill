//! The seam for reading scanned PDFs.
//!
//! The Python sidecar OCRs a PDF whose text layer is missing or thin
//! (`utilis/ocr.py`, RapidOCR on pages rendered with pypdfium2). The native app
//! runs the same PaddleOCR models with ONNX Runtime and renders pages itself, and
//! both dependencies live in the native crate: this module holds the two traits it
//! implements, plain image and line types so `quill-core` (and with it the Tauri
//! app) stays free of ONNX and of any image crate, and the PDF-side logic the
//! sidecar has: when a PDF counts as scanned, how pages become text, and how a
//! failure is reported.
//!
//! An engine is optional everywhere. Without one a scan keeps whatever thin text
//! it has and records `ocr_unavailable`, exactly as the sidecar does when its OCR
//! extra is not installed.

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::Arc;

use crate::verify::py_strip;

/// A PDF below this many extracted characters is treated as scanned
/// (`ResearchEngine.MIN_PDF_TEXT`).
pub const MIN_PDF_TEXT: usize = 200;
/// Pages read from one PDF, from the first (`extract_pdf_text`'s `max_pages`).
pub const MAX_PAGES: usize = 8;
/// Resolution pages are rendered at (`extract_pdf_text`'s `dpi`).
pub const DPI: u32 = 200;
/// The longest `ocr_error` the research payload carries.
const ERROR_CHARS: usize = 120;

/// A picture to read: `rgb` holds `width * height` pixels of three bytes each,
/// left to right, top to bottom.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub rgb: Vec<u8>,
}

impl Image {
    /// An image from RGB bytes; the length must match the size.
    pub fn new(width: u32, height: u32, rgb: Vec<u8>) -> Result<Self, String> {
        let expected = (width as usize)
            .checked_mul(height as usize)
            .and_then(|n| n.checked_mul(3));
        if expected != Some(rgb.len()) {
            return Err(format!(
                "a {width}x{height} RGB image needs {expected:?} bytes, got {}",
                rgb.len()
            ));
        }
        Ok(Self { width, height, rgb })
    }
}

/// One recognised line of text.
#[derive(Debug, Clone, PartialEq)]
pub struct Line {
    pub text: String,
    /// The recogniser's mean confidence for the line, 0 to 1.
    pub confidence: f32,
    /// The line's corners in the image, clockwise from the top left, in pixels.
    pub quad: [[f32; 2]; 4],
}

/// An OCR engine. Implementations may be slow (model load, inference): call them
/// from background work, never from the UI thread.
pub trait Ocr: Send + Sync {
    /// Whether the engine can run at all, for instance whether its model is
    /// installed. An `Err` is reported as `ocr_unavailable`, not as a failure.
    fn ready(&self) -> Result<(), String> {
        Ok(())
    }

    /// The text lines of `image` in reading order, blank and low-confidence
    /// lines already dropped.
    fn recognise(&self, image: &Image) -> Result<Vec<Line>, String>;
}

/// Turns PDF pages into images for [`Ocr`].
pub trait PageRenderer: Send + Sync {
    /// The first `max_pages` pages of `pdf` rendered at `dpi`, one image each.
    fn render(&self, pdf: &[u8], max_pages: usize, dpi: u32) -> Result<Vec<Image>, String>;
}

/// Why a scan could not be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OcrError {
    /// There is no engine, or it cannot run here (`OCRUnavailable`).
    Unavailable(String),
    /// The engine ran and failed.
    Failed(String),
}

impl std::fmt::Display for OcrError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            OcrError::Unavailable(reason) | OcrError::Failed(reason) => f.write_str(reason),
        }
    }
}

/// What reading a scanned PDF found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scan {
    /// The recognised lines of every page read, one per line.
    pub text: String,
    /// How many pages were read.
    pub pages: usize,
}

/// An engine with the renderer it reads pages through; cheap to clone.
#[derive(Clone)]
pub struct PdfOcr {
    ocr: Arc<dyn Ocr>,
    renderer: Arc<dyn PageRenderer>,
}

impl PdfOcr {
    pub fn new(ocr: Arc<dyn Ocr>, renderer: Arc<dyn PageRenderer>) -> Self {
        Self { ocr, renderer }
    }

    /// `extract_pdf_text`: the text of the first [`MAX_PAGES`] pages at [`DPI`].
    ///
    /// A panic inside a decoder is an error here, never a crash: a hostile scan
    /// must not take the run down.
    pub fn read(&self, pdf: &[u8]) -> Result<Scan, OcrError> {
        catch_unwind(AssertUnwindSafe(|| {
            read_pdf(
                self.ocr.as_ref(),
                self.renderer.as_ref(),
                pdf,
                MAX_PAGES,
                DPI,
            )
        }))
        .unwrap_or_else(|_| Err(OcrError::Failed("the scan could not be read".into())))
    }
}

/// The text of a page's lines: each trimmed, blanks dropped.
pub fn lines_text(lines: &[Line]) -> Vec<String> {
    lines
        .iter()
        .map(|line| py_strip(&line.text))
        .filter(|text| !text.is_empty())
        .map(str::to_string)
        .collect()
}

/// `extract_pdf_text`: renders the first `max_pages` pages of `pdf` at `dpi`,
/// reads each, and joins every line with a line break.
pub fn read_pdf(
    ocr: &dyn Ocr,
    renderer: &dyn PageRenderer,
    pdf: &[u8],
    max_pages: usize,
    dpi: u32,
) -> Result<Scan, OcrError> {
    if !pdf.starts_with(b"%PDF") {
        return Err(OcrError::Failed("not a PDF".into()));
    }
    ocr.ready().map_err(OcrError::Unavailable)?;
    let pages = renderer
        .render(pdf, max_pages.max(1), dpi)
        .map_err(OcrError::Failed)?;
    let mut lines = Vec::new();
    for page in &pages {
        lines.extend(lines_text(&ocr.recognise(page).map_err(OcrError::Failed)?));
    }
    Ok(Scan {
        text: py_strip(&lines.join("\n")).to_string(),
        pages: pages.len(),
    })
}

/// Whether a PDF's extracted text is too thin to be a real text layer.
pub fn needs_ocr(text: &str) -> bool {
    py_strip(text).chars().count() < MIN_PDF_TEXT
}

/// What [`read_if_thin`] decided.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    /// The text to use: the OCR text when it read something, else the input.
    pub text: String,
    /// Whether `text` came from OCR.
    pub ocr: bool,
    /// Why OCR did not help: `ocr_unavailable`, `ocr_empty` or the failure,
    /// cut to 120 characters. Empty when nothing went wrong.
    pub error: String,
}

/// `_ocr_if_needed`: OCR runs only when the text layer is missing or too thin.
pub fn read_if_thin(text: String, pdf: &[u8], engine: Option<&PdfOcr>) -> Outcome {
    let keep = |text: String, error: &str| Outcome {
        text,
        ocr: false,
        error: error.to_string(),
    };
    if !needs_ocr(&text) {
        return keep(text, "");
    }
    let Some(engine) = engine else {
        return keep(text, "ocr_unavailable");
    };
    match engine.read(pdf) {
        Ok(scan) if !scan.text.is_empty() => Outcome {
            text: scan.text,
            ocr: true,
            error: String::new(),
        },
        Ok(_) => keep(text, "ocr_empty"),
        Err(OcrError::Unavailable(reason)) => {
            tracing::debug!("ocr unavailable: {reason}");
            keep(text, "ocr_unavailable")
        }
        Err(OcrError::Failed(reason)) => {
            tracing::debug!("ocr failed: {reason}");
            let error = format!("OcrError: {reason}");
            keep(text, &error.chars().take(ERROR_CHARS).collect::<String>())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fake {
        ready: Result<(), String>,
        pages: Vec<Vec<&'static str>>,
    }

    impl Ocr for Fake {
        fn ready(&self) -> Result<(), String> {
            self.ready.clone()
        }

        fn recognise(&self, image: &Image) -> Result<Vec<Line>, String> {
            // The fake renderer paints the page number into the first byte.
            let page = usize::from(image.rgb[0]);
            Ok(self.pages[page]
                .iter()
                .map(|text| Line {
                    text: (*text).to_string(),
                    confidence: 0.9,
                    quad: [[0.0; 2]; 4],
                })
                .collect())
        }
    }

    struct Pages;

    impl PageRenderer for Pages {
        fn render(&self, _: &[u8], max_pages: usize, _: u32) -> Result<Vec<Image>, String> {
            (0..max_pages.min(2))
                .map(|n| Image::new(1, 1, vec![n as u8, 0, 0]))
                .collect()
        }
    }

    fn engine(ready: Result<(), String>, pages: Vec<Vec<&'static str>>) -> PdfOcr {
        PdfOcr::new(Arc::new(Fake { ready, pages }), Arc::new(Pages))
    }

    #[test]
    fn pages_are_read_in_order_and_blank_lines_dropped() {
        let engine = engine(Ok(()), vec![vec!["  First ", ""], vec!["Second", "  "]]);
        let scan = engine.read(b"%PDF-1.4").unwrap();
        assert_eq!(
            scan,
            Scan {
                text: "First\nSecond".into(),
                pages: 2
            }
        );
    }

    #[test]
    fn anything_but_a_pdf_is_a_failure() {
        let engine = engine(Ok(()), vec![]);
        assert_eq!(
            engine.read(b"hello"),
            Err(OcrError::Failed("not a PDF".into()))
        );
    }

    #[test]
    fn a_thick_text_layer_is_never_read_again() {
        let text = "x".repeat(MIN_PDF_TEXT);
        let outcome = read_if_thin(text.clone(), b"%PDF", None);
        assert_eq!(
            outcome,
            Outcome {
                text,
                ocr: false,
                error: String::new()
            }
        );
    }

    #[test]
    fn without_an_engine_a_scan_says_ocr_is_unavailable() {
        let outcome = read_if_thin("short".into(), b"%PDF", None);
        assert_eq!(
            outcome,
            Outcome {
                text: "short".into(),
                ocr: false,
                error: "ocr_unavailable".into()
            }
        );
    }

    #[test]
    fn a_scan_is_replaced_by_what_ocr_read() {
        let engine = engine(Ok(()), vec![vec!["Scanned"], vec![]]);
        let outcome = read_if_thin("tiny".into(), b"%PDF", Some(&engine));
        assert_eq!(
            outcome,
            Outcome {
                text: "Scanned".into(),
                ocr: true,
                error: String::new()
            }
        );
    }

    #[test]
    fn an_engine_that_cannot_run_is_unavailable_and_one_that_reads_nothing_is_empty() {
        let missing = engine(Err("no model".into()), vec![]);
        assert_eq!(
            read_if_thin("tiny".into(), b"%PDF", Some(&missing)).error,
            "ocr_unavailable"
        );
        let blank = engine(Ok(()), vec![vec![" "], vec![]]);
        let outcome = read_if_thin("tiny".into(), b"%PDF", Some(&blank));
        assert_eq!(
            outcome,
            Outcome {
                text: "tiny".into(),
                ocr: false,
                error: "ocr_empty".into()
            }
        );
    }

    #[test]
    fn a_failure_keeps_the_text_and_reports_a_short_reason() {
        let outcome = read_if_thin("tiny".into(), b"not a pdf", Some(&engine(Ok(()), vec![])));
        assert_eq!(outcome.text, "tiny");
        assert_eq!(outcome.error, "OcrError: not a PDF");
        struct Broken;
        impl Ocr for Broken {
            fn recognise(&self, _: &Image) -> Result<Vec<Line>, String> {
                Err("y".repeat(300))
            }
        }
        let broken = PdfOcr::new(Arc::new(Broken), Arc::new(Pages));
        assert_eq!(
            read_if_thin("tiny".into(), b"%PDF", Some(&broken))
                .error
                .chars()
                .count(),
            ERROR_CHARS
        );
    }

    #[test]
    fn a_panic_in_the_engine_is_an_error_not_a_crash() {
        struct Panics;
        impl Ocr for Panics {
            fn recognise(&self, _: &Image) -> Result<Vec<Line>, String> {
                panic!("decoder bug");
            }
        }
        let engine = PdfOcr::new(Arc::new(Panics), Arc::new(Pages));
        assert!(matches!(engine.read(b"%PDF"), Err(OcrError::Failed(_))));
    }

    #[test]
    fn an_image_must_match_its_size() {
        assert!(Image::new(2, 2, vec![0; 12]).is_ok());
        assert!(Image::new(2, 2, vec![0; 11]).is_err());
    }
}
