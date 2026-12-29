//! Fetching a source and reading its text (`_fetch`, `_http_get`,
//! `_http_get_pdf`, `_pdf_text`, `_ocr_if_needed`).
//!
//! Fetching fails soft: a blocked URL, a transport error, an HTTP error status
//! or an unreadable document gives an empty text and never an error, so one bad
//! site cannot fail a run.

use std::time::{Duration, Instant};

use reqwest::header::{ACCEPT, ACCEPT_ENCODING, USER_AGENT};

use super::text::head;
use crate::convert::{to_markdown, Converted};
use crate::ocr::{needs_ocr, read_if_thin, Outcome, PdfOcr};
use crate::verify::{py_strip, scan_html, words, Piece};
use crate::websearch::{blocked_reason, Http, BROWSER_UA};

/// A PDF is read with its own deadline and size cap. A timeout is per socket
/// operation, so a slow document server could otherwise hold a run for minutes.
pub(crate) const MAX_PDF_BYTES: usize = 12 * 1024 * 1024;
pub(crate) const PDF_DEADLINE: Duration = Duration::from_secs(25);
/// A shorter socket timeout than the HTML path: a stalled document server
/// should fail this page, not hold the run.
const PDF_SOCKET_TIMEOUT: Duration = Duration::from_secs(6);
const HTML_TIMEOUT: Duration = Duration::from_secs(12);
/// A PDF below this many extracted characters is treated as scanned.
pub(crate) const MIN_PDF_TEXT: usize = crate::ocr::MIN_PDF_TEXT;

/// What `_fetch` read, with what it learned about the document on the way.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Fetched {
    pub text: String,
    pub is_pdf: bool,
    pub ocr: bool,
    pub ocr_error: String,
    pub content_type: String,
}

/// The one outbound path for page and document fetches.
pub(crate) struct Fetcher {
    client: reqwest::Client,
    /// Reads scanned PDFs; without one a scan records `ocr_unavailable`.
    ocr: Option<PdfOcr>,
}

impl Fetcher {
    pub(crate) fn new() -> Self {
        Self {
            client: Http::new().client,
            ocr: None,
        }
    }

    pub(crate) fn with_ocr(mut self, ocr: PdfOcr) -> Self {
        self.ocr = Some(ocr);
        self
    }

    fn request(&self, url: &str) -> Result<reqwest::RequestBuilder, String> {
        if let Some(reason) = blocked_reason(url) {
            tracing::info!("BLOCKED url={} reason={reason}", head(url, 120));
            return Err(format!("blocked url ({reason}): {url:?}"));
        }
        Ok(self
            .client
            .get(url)
            .header(USER_AGENT, BROWSER_UA)
            .header(ACCEPT, "text/html,application/rss+xml")
            // The bytes as they are: a proxy that mislabels a gzip body otherwise
            // fails deep in the decoder.
            .header(ACCEPT_ENCODING, "identity"))
    }

    /// `_http_get`: the body, whole.
    async fn get(&self, url: &str) -> Result<Vec<u8>, String> {
        let response = self
            .request(url)?
            .timeout(HTML_TIMEOUT)
            .send()
            .await
            .and_then(reqwest::Response::error_for_status)
            .map_err(|err| err.without_url().to_string())?;
        response
            .bytes()
            .await
            .map(|body| body.to_vec())
            .map_err(|err| err.without_url().to_string())
    }

    /// `_http_get_pdf`: a PDF with a total deadline and a hard byte cap. What
    /// arrived before a stall is kept: a PDF cut in the middle fails in the
    /// parser, but the caller may retry with more time.
    async fn get_pdf(&self, url: &str, deadline: Duration) -> Result<Vec<u8>, String> {
        let limit = Instant::now() + deadline;
        let sent = tokio::time::timeout(PDF_SOCKET_TIMEOUT, self.request(url)?.send())
            .await
            .map_err(|_| "timed out".to_string())?;
        let mut response = sent
            .and_then(reqwest::Response::error_for_status)
            .map_err(|err| err.without_url().to_string())?;
        let mut data: Vec<u8> = Vec::new();
        while data.len() < MAX_PDF_BYTES && Instant::now() < limit {
            match tokio::time::timeout(PDF_SOCKET_TIMEOUT, response.chunk()).await {
                Ok(Ok(Some(chunk))) => {
                    let room = MAX_PDF_BYTES - data.len();
                    data.extend_from_slice(&chunk[..chunk.len().min(room)]);
                }
                Ok(Ok(None)) => break,
                Ok(Err(err)) => {
                    tracing::debug!("pdf read stopped after {} bytes: {err}", data.len());
                    break;
                }
                Err(_) => {
                    tracing::debug!("pdf read stopped after {} bytes: timed out", data.len());
                    break;
                }
            }
        }
        Ok(data)
    }

    /// `_fetch`: the text of one URL, at most `max_chars` characters, with
    /// whether it was a PDF. `text` is empty when anything went wrong, and the
    /// flags are the ones known at the point of failure.
    pub(crate) async fn fetch(&self, url: &str, max_chars: usize) -> Fetched {
        let mut state = Fetched::default();
        match self.read(url, max_chars, &mut state).await {
            Ok(text) => state.text = text,
            Err(reason) => tracing::debug!("fetch failed: {reason}"),
        }
        state
    }

    async fn read(
        &self,
        url: &str,
        max_chars: usize,
        state: &mut Fetched,
    ) -> Result<String, String> {
        // A `.pdf` path gets the bounded reader up front; anything else is read
        // normally and still checked for the magic bytes, because a PDF can sit
        // at a URL with no extension.
        let pdf_path = reqwest::Url::parse(url)
            .is_ok_and(|parsed| parsed.path().to_lowercase().ends_with(".pdf"));
        if pdf_path {
            let data = self.get_pdf(url, PDF_DEADLINE).await?;
            if !data.starts_with(b"%PDF") {
                state.content_type = "text/html".into();
                return Ok(head(&page_text(&String::from_utf8_lossy(&data)), max_chars));
            }
            state.is_pdf = true;
            state.content_type = "application/pdf".into();
            let mut data = data;
            let mut text = pdf_text(&data);
            // A PDF's xref usually sits at the end, so a body cut by the deadline
            // cannot be read even when most of it arrived. One slower retry
            // recovers those documents; a scan with no text layer still returns nothing.
            if text.is_empty() && !data.trim_ascii_end().ends_with(b"%%EOF") {
                tracing::debug!("pdf was truncated at {} bytes; retrying slower", data.len());
                data = self.get_pdf(url, PDF_DEADLINE * 3).await?;
                text = pdf_text(&data);
            }
            let text = self.ocr_if_needed(text, &data, state).await;
            return Ok(head(&text, max_chars));
        }
        let data = self.get(url).await?;
        if data.starts_with(b"%PDF") {
            state.is_pdf = true;
            state.content_type = "application/pdf".into();
            let text = self.ocr_if_needed(pdf_text(&data), &data, state).await;
            return Ok(head(&text, max_chars));
        }
        state.content_type = "text/html".into();
        Ok(head(&page_text(&String::from_utf8_lossy(&data)), max_chars))
    }

    /// `_ocr_if_needed`: OCR only runs when the text layer is missing or too thin.
    ///
    /// Reading a scan takes seconds of CPU, so it runs off the async threads. A
    /// scan the engine cannot read keeps whatever thin text it has and says why.
    async fn ocr_if_needed(&self, text: String, data: &[u8], state: &mut Fetched) -> String {
        let outcome = match &self.ocr {
            Some(engine) if needs_ocr(&text) => {
                let (engine, data, thin) = (engine.clone(), data.to_vec(), text.clone());
                tokio::task::spawn_blocking(move || read_if_thin(thin, &data, Some(&engine)))
                    .await
                    .unwrap_or_else(|err| Outcome {
                        text,
                        ocr: false,
                        error: format!("OcrError: {err}").chars().take(120).collect(),
                    })
            }
            _ => read_if_thin(text, data, None),
        };
        record(outcome, state)
    }
}

/// Keeps what OCR found on the fetch state and returns the text to use.
fn record(outcome: Outcome, state: &mut Fetched) -> String {
    state.ocr = outcome.ocr;
    state.ocr_error = outcome.error;
    outcome.text
}

/// Elements the parser closes as soon as they open.
const VOID: &[&str] = &[
    "area", "base", "br", "col", "embed", "hr", "img", "input", "keygen", "link", "menuitem",
    "meta", "param", "source", "track", "wbr", "basefont", "bgsound", "command", "frame", "image",
    "isindex", "nextid", "spacer",
];

/// Subtrees that are page furniture, not page text.
const FURNITURE: &[&str] = &["script", "style", "nav", "footer", "aside", "noscript"];

/// A page's readable text: the furniture subtrees dropped, each text node
/// trimmed and joined by a space, runs of white space collapsed.
///
/// `BeautifulSoup(html, "html.parser")` with `decompose()` on the furniture tags
/// and `get_text(" ", strip=True)`. A close tag pops back to the nearest open
/// tag of its name, as the parser's tree builder does, so a `</div>` also ends
/// an unclosed `<nav>` inside it.
pub(crate) fn page_text(html: &str) -> String {
    let mut open: Vec<String> = Vec::new();
    let mut furniture = 0usize;
    let mut parts: Vec<String> = Vec::new();
    for piece in scan_html(html) {
        match piece {
            Piece::Open(name) if !VOID.contains(&name.as_str()) => {
                furniture += usize::from(FURNITURE.contains(&name.as_str()));
                open.push(name);
            }
            Piece::Open(_) => {}
            Piece::Close(name) => {
                if let Some(at) = open.iter().rposition(|open| *open == name) {
                    for closed in open.drain(at..) {
                        furniture -= usize::from(FURNITURE.contains(&closed.as_str()));
                    }
                }
            }
            Piece::Text(text) if furniture == 0 => {
                let stripped = py_strip(&text);
                if !stripped.is_empty() {
                    parts.push(stripped.to_string());
                }
            }
            Piece::Text(_) => {}
        }
    }
    words(&parts.join(" ")).collect::<Vec<_>>().join(" ")
}

/// `_pdf_text`: readable text from a PDF, or "" when it cannot be read. A bad
/// PDF must not fail the run.
pub(crate) fn pdf_text(data: &[u8]) -> String {
    if !data.starts_with(b"%PDF") {
        return String::new();
    }
    let converted = tempfile::Builder::new()
        .suffix(".pdf")
        .tempfile()
        .map_err(|err| err.to_string())
        .and_then(|file| {
            std::fs::write(file.path(), data).map_err(|err| err.to_string())?;
            to_markdown(file.path())
        });
    match converted {
        Ok(Converted::Markdown(text)) => words(&text).collect::<Vec<_>>().join(" "),
        Ok(Converted::Unsupported) => String::new(),
        Err(reason) => {
            tracing::debug!("pdf extraction failed: {reason}");
            String::new()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_text_drops_furniture_and_joins_text_nodes() {
        let html = "<html><head><title>T</title><style>p{}</style></head><body>\
            <nav>Menu <a>Home</a></nav><h1>Heading</h1><p>One &amp; two.</p>\
            <script>var x = 1;</script><aside>side</aside><p>Last<br>line</p>\
            <footer>foot</footer></body></html>";
        assert_eq!(page_text(html), "T Heading One & two. Last line");
    }

    #[test]
    fn an_unclosed_nav_ends_with_its_parent() {
        assert_eq!(page_text("<div><nav>menu</div><p>after</p>"), "after");
        assert_eq!(
            page_text("<div><nav><div>deep</div></nav>kept</div>"),
            "kept"
        );
    }

    struct Reads(&'static str);

    impl crate::ocr::Ocr for Reads {
        fn recognise(&self, _: &crate::ocr::Image) -> Result<Vec<crate::ocr::Line>, String> {
            Ok(vec![crate::ocr::Line {
                text: self.0.to_string(),
                confidence: 0.9,
                quad: [[0.0; 2]; 4],
            }])
        }
    }

    struct OnePage;

    impl crate::ocr::PageRenderer for OnePage {
        fn render(&self, _: &[u8], _: usize, _: u32) -> Result<Vec<crate::ocr::Image>, String> {
            Ok(vec![crate::ocr::Image::new(1, 1, vec![0; 3])?])
        }
    }

    #[tokio::test]
    async fn a_scanned_pdf_is_read_when_the_fetcher_has_an_engine() {
        use super::super::mock::{serve, Reply};
        let mock = serve(|_, target| match target {
            "/scan.pdf" => Reply::bytes("application/pdf", b"%PDF-1.4\n%%EOF\n".to_vec()),
            _ => Reply::status(404),
        });
        let url = format!("{}/scan.pdf", mock.base);
        let engine = PdfOcr::new(
            std::sync::Arc::new(Reads("Scanned text")),
            std::sync::Arc::new(OnePage),
        );
        let read = Fetcher::new().with_ocr(engine).fetch(&url, 8000).await;
        assert_eq!(
            (
                read.text.as_str(),
                read.is_pdf,
                read.ocr,
                read.ocr_error.as_str()
            ),
            ("Scanned text", true, true, "")
        );
        // Without an engine the same scan stays empty and says why.
        let unread = Fetcher::new().fetch(&url, 8000).await;
        assert_eq!(
            (unread.text.as_str(), unread.ocr, unread.ocr_error.as_str()),
            ("", false, "ocr_unavailable")
        );
    }

    #[test]
    fn a_thin_text_layer_records_that_ocr_was_unavailable() {
        let mut state = Fetched::default();
        let outcome = read_if_thin("short".into(), b"%PDF", None);
        assert_eq!(record(outcome, &mut state), "short");
        assert_eq!(state.ocr_error, "ocr_unavailable");
        let mut state = Fetched::default();
        record(
            read_if_thin("x".repeat(MIN_PDF_TEXT), b"%PDF", None),
            &mut state,
        );
        assert_eq!(state.ocr_error, "");
    }
}
