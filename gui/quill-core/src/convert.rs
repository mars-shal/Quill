//! Converts a picked file into Markdown for the assistant, as the sidecar's `/convert` did.
//!
//! The common formats are read here so attaching a file does not need the
//! Python sidecar: text, Markdown, HTML, DOCX, PDF text, CSV and JSON. DOCX
//! goes through the same `docx_xml_to_html` the import path uses (so headings,
//! lists, tables and equations behave identically), then HTML becomes
//! Markdown. Slides, spreadsheets and e-books (PPTX, XLSX, EPUB, and the
//! OpenDocument ODT, ODS, ODP) are zipped XML and are read in the submodules,
//! laid out as the sidecar's MarkItDown prints them. Anything else is reported
//! as [`Converted::Unsupported`] so the caller can still ask the sidecar.

use std::collections::HashMap;
use std::fs::File;
use std::io::Read;
use std::path::Path;

use zip::ZipArchive;

use crate::import::{docx_xml_to_html, normalise_text};

mod epub;
mod odf;
mod package;
#[cfg(test)]
mod package_tests;
mod pptx;
mod xlsx;

/// What [`to_markdown`] made of a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Converted {
    Markdown(String),
    /// The format is not read natively; the sidecar may still know it.
    Unsupported,
}

/// Extensions read as text and passed through untouched.
const PLAIN_TEXT: &[&str] = &[
    "txt", "text", "log", "md", "markdown", "rst", "tex", "ini", "cfg", "conf", "toml", "yaml",
    "yml", "xml",
];

/// One file as Markdown, chosen by extension (case-insensitive).
///
/// Errors carry the reader-facing reason; a supported file with no text in it
/// is `"conversion produced no text"`, the same wording the sidecar path uses.
pub fn to_markdown(path: &Path) -> Result<Converted, String> {
    let extension = path
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let markdown = match extension.as_str() {
        "html" | "htm" => html_to_markdown(&read_text(path)?),
        "docx" => docx_to_markdown(path)?,
        "pdf" => pdf_to_markdown(path)?,
        "pptx" => pptx::to_markdown(path)?,
        "xlsx" => xlsx::to_markdown(path)?,
        "epub" => epub::to_markdown(path)?,
        "odt" => odf::text_to_markdown(path)?,
        "ods" => odf::sheet_to_markdown(path)?,
        "odp" => odf::presentation_to_markdown(path)?,
        "csv" => pipe_table(&parse_csv(&read_text(path)?)),
        "json" => fenced(&read_text(path)?, "json"),
        other if PLAIN_TEXT.contains(&other) => read_text(path)?,
        _ => return Ok(Converted::Unsupported),
    };
    if markdown.trim().is_empty() {
        return Err("conversion produced no text".into());
    }
    Ok(Converted::Markdown(markdown))
}

/// [`to_markdown`], with a scanned PDF read by `ocr` when its text layer is
/// missing or too thin. Every other file, and a PDF OCR could not improve, comes
/// back exactly as [`to_markdown`] returns it.
pub fn to_markdown_with_ocr(path: &Path, ocr: &crate::ocr::PdfOcr) -> Result<Converted, String> {
    let converted = to_markdown(path);
    let is_pdf = path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("pdf"));
    if !is_pdf {
        return converted;
    }
    let text = match &converted {
        Ok(Converted::Markdown(text)) => text.clone(),
        _ => String::new(),
    };
    if !crate::ocr::needs_ocr(&text) {
        return converted;
    }
    let Ok(data) = std::fs::read(path) else {
        return converted;
    };
    let outcome = crate::ocr::read_if_thin(text, &data, Some(ocr));
    if outcome.ocr {
        Ok(Converted::Markdown(outcome.text))
    } else {
        converted
    }
}

fn failed(reason: impl std::fmt::Display) -> String {
    format!("conversion failed: {reason}")
}

fn read_text(path: &Path) -> Result<String, String> {
    let bytes = std::fs::read(path).map_err(failed)?;
    let text = String::from_utf8(bytes)
        .unwrap_or_else(|error| String::from_utf8_lossy(error.as_bytes()).into_owned());
    Ok(text.trim_start_matches('\u{feff}').to_string())
}

// ---------------------------------------------------------------------------
// PDF

fn pdf_to_markdown(path: &Path) -> Result<String, String> {
    // pdf-extract panics on some malformed files; a corrupt attachment must be
    // an error the reader sees, not a crash.
    let text = std::panic::catch_unwind(|| pdf_extract::extract_text(path))
        .map_err(|_| failed("the PDF could not be parsed"))?
        .map_err(failed)?;
    Ok(normalise_text(&text)
        .split("\n\n")
        .map(join_lines)
        .filter(|paragraph| !paragraph.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n"))
}

/// One PDF paragraph on one line: extraction breaks at every visual line, and a
/// word hyphenated across the break is put back together.
fn join_lines(block: &str) -> String {
    let mut out = String::new();
    for line in block.lines().map(str::trim).filter(|line| !line.is_empty()) {
        if out.is_empty() {
            out.push_str(line);
            continue;
        }
        let hyphenated = out.ends_with('-')
            && out[..out.len() - 1]
                .chars()
                .last()
                .is_some_and(char::is_alphabetic)
            && line.chars().next().is_some_and(char::is_lowercase);
        if hyphenated {
            out.pop();
        } else {
            out.push(' ');
        }
        out.push_str(line);
    }
    out
}

// ---------------------------------------------------------------------------
// CSV, JSON

/// RFC 4180 records: quoted fields may hold commas, quotes and line breaks.
fn parse_csv(text: &str) -> Vec<Vec<String>> {
    let mut rows = Vec::new();
    let mut row = Vec::new();
    let mut field = String::new();
    let mut quoted = false;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match (c, quoted) {
            ('"', true) if chars.peek() == Some(&'"') => {
                chars.next();
                field.push('"');
            }
            ('"', true) => quoted = false,
            (_, true) => field.push(c),
            ('"', false) if field.is_empty() => quoted = true,
            (',', false) => row.push(std::mem::take(&mut field)),
            ('\r', false) => {}
            ('\n', false) => {
                row.push(std::mem::take(&mut field));
                rows.push(std::mem::take(&mut row));
            }
            _ => field.push(c),
        }
    }
    if !field.is_empty() || !row.is_empty() {
        row.push(field);
        rows.push(row);
    }
    rows.retain(|row| row.iter().any(|cell| !cell.trim().is_empty()));
    rows
}

/// A GitHub pipe table; the first row is the header. Cells are single-line.
fn pipe_table(rows: &[Vec<String>]) -> String {
    let width = rows.iter().map(Vec::len).max().unwrap_or(0);
    if width == 0 {
        return String::new();
    }
    let line = |row: &Vec<String>| {
        let cells: Vec<String> = (0..width)
            .map(|index| {
                row.get(index)
                    .map(|cell| {
                        cell.split_whitespace()
                            .collect::<Vec<_>>()
                            .join(" ")
                            .replace('|', "\\|")
                    })
                    .unwrap_or_default()
            })
            .collect();
        format!("| {} |", cells.join(" | "))
    };
    let mut lines = vec![line(&rows[0]), line(&vec!["---".to_string(); width])];
    lines.extend(rows[1..].iter().map(line));
    lines.join("\n")
}

/// `text` in a code fence long enough that nothing inside can close it.
fn fenced(text: &str, language: &str) -> String {
    let body = text.trim_start_matches(['\n', '\r']).trim_end();
    if body.trim().is_empty() {
        return String::new();
    }
    let fence = "`".repeat(longest_backtick_run(body).max(2) + 1);
    format!("{fence}{language}\n{body}\n{fence}")
}

fn longest_backtick_run(text: &str) -> usize {
    text.split(|c| c != '`').map(str::len).max().unwrap_or(0)
}

// ---------------------------------------------------------------------------
// DOCX

const LINK_OPEN: char = '\u{e000}';
const LINK_MID: char = '\u{e001}';
const LINK_CLOSE: char = '\u{e002}';

fn docx_to_markdown(path: &Path) -> Result<String, String> {
    let file = File::open(path).map_err(failed)?;
    let mut archive = ZipArchive::new(file).map_err(failed)?;
    let mut xml = String::new();
    archive
        .by_name("word/document.xml")
        .map_err(|error| failed(format!("not a Word document: {error}")))?
        .read_to_string(&mut xml)
        .map_err(failed)?;
    let links = docx_links(&mut archive);
    // Images are left out of the Markdown, so none are read from the package.
    let html = docx_xml_to_html(&mark_hyperlinks(&xml, &links), &HashMap::new()).map_err(failed)?;
    Ok(html_to_markdown(&open_links(&html)))
}

/// Relationship id to URL for the external links of a DOCX.
fn docx_links(archive: &mut ZipArchive<File>) -> HashMap<String, String> {
    let mut text = String::new();
    let Ok(mut rels) = archive.by_name("word/_rels/document.xml.rels") else {
        return HashMap::new();
    };
    if rels.read_to_string(&mut text).is_err() {
        return HashMap::new();
    }
    let Ok(document) = roxmltree::Document::parse(&text) else {
        return HashMap::new();
    };
    document
        .descendants()
        .filter(|node| {
            node.tag_name().name() == "Relationship"
                && node.attribute("TargetMode") == Some("External")
        })
        .filter_map(|node| {
            Some((
                node.attribute("Id")?.to_string(),
                node.attribute("Target")?.to_string(),
            ))
        })
        .collect()
}

/// The import extractor drops `w:hyperlink` wrappers and keeps their text. To
/// keep the links, each one is bracketed with two marker runs (private-use
/// characters carrying the URL) that [`open_links`] turns into an anchor once
/// the extractor has produced HTML.
fn mark_hyperlinks(xml: &str, links: &HashMap<String, String>) -> String {
    let Ok(document) = roxmltree::Document::parse(xml) else {
        return xml.to_string();
    };
    let mut edits: Vec<(usize, String)> = Vec::new();
    for node in document
        .descendants()
        .filter(|node| node.tag_name().name() == "hyperlink")
    {
        let Some(url) = node
            .attributes()
            .find(|attribute| attribute.name() == "id")
            .and_then(|attribute| links.get(attribute.value()))
        else {
            continue;
        };
        let range = node.range();
        let element = &xml[range.clone()];
        let Some(open_end) = element.find('>') else {
            continue;
        };
        let Some(close_start) = element.rfind("</") else {
            continue;
        };
        if element[..open_end].ends_with('/') {
            continue;
        }
        let name = element[1..]
            .split(|c: char| c.is_whitespace() || c == '>')
            .next()
            .unwrap_or_default();
        let prefix = name
            .split_once(':')
            .map(|(prefix, _)| format!("{prefix}:"))
            .unwrap_or_default();
        let run = |text: String| format!("<{prefix}r><{prefix}t>{text}</{prefix}t></{prefix}r>");
        let url = url.replace('&', "&amp;").replace('<', "&lt;");
        edits.push((
            range.start + open_end + 1,
            run(format!("{LINK_OPEN}{url}{LINK_MID}")),
        ));
        edits.push((range.start + close_start, run(LINK_CLOSE.to_string())));
    }
    edits.sort_by(|a, b| b.0.cmp(&a.0));
    let mut marked = xml.to_string();
    for (position, text) in edits {
        marked.insert_str(position, &text);
    }
    marked
}

fn open_links(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut rest = html;
    while let Some(start) = rest.find(LINK_OPEN) {
        out.push_str(&rest[..start]);
        let after = &rest[start + LINK_OPEN.len_utf8()..];
        let Some(end) = after.find(LINK_MID) else {
            rest = after;
            continue;
        };
        out.push_str(&format!("<a href=\"{}\">", &after[..end]));
        rest = &after[end + LINK_MID.len_utf8()..];
    }
    out.push_str(rest);
    out.replace(LINK_CLOSE, "</a>")
}

// ---------------------------------------------------------------------------
// HTML

#[derive(Debug, Clone)]
enum Node {
    Text(String),
    Element(Element),
}

#[derive(Debug, Clone)]
struct Element {
    tag: String,
    attrs: Vec<(String, String)>,
    children: Vec<Node>,
}

impl Element {
    fn new(tag: &str) -> Self {
        Element {
            tag: tag.to_string(),
            attrs: Vec::new(),
            children: Vec::new(),
        }
    }
}

fn attr<'a>(element: &'a Element, name: &str) -> Option<&'a str> {
    element
        .attrs
        .iter()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.as_str())
}

const VOID: &[&str] = &[
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source",
    "track", "wbr",
];

/// Elements whose content is never text for the reader.
const SKIPPED: &[&str] = &[
    "script", "style", "head", "title", "noscript", "template", "svg", "iframe",
];

const BLOCK: &[&str] = &[
    "#root",
    "address",
    "article",
    "aside",
    "blockquote",
    "body",
    "caption",
    "center",
    "dd",
    "details",
    "div",
    "dl",
    "dt",
    "fieldset",
    "figcaption",
    "figure",
    "footer",
    "form",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "header",
    "hr",
    "html",
    "li",
    "main",
    "nav",
    "ol",
    "p",
    "pre",
    "section",
    "summary",
    "table",
    "tbody",
    "td",
    "tfoot",
    "th",
    "thead",
    "tr",
    "ul",
];

/// Start tags that end an open paragraph.
const ENDS_PARAGRAPH: &[&str] = &[
    "address",
    "article",
    "aside",
    "blockquote",
    "div",
    "dl",
    "fieldset",
    "figure",
    "footer",
    "form",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "header",
    "hr",
    "main",
    "nav",
    "ol",
    "p",
    "pre",
    "section",
    "table",
    "ul",
];

/// Inline elements whose adjacent siblings merge (`**a****b**` otherwise).
const MERGEABLE: &[&str] = &["strong", "b", "em", "i", "del", "s", "strike"];

fn html_to_markdown(html: &str) -> String {
    blocks(&parse_html(html)).join("\n\n")
}

/// A forgiving tree builder: unclosed `p`, `li`, `td`, `tr` and friends are
/// closed the way a browser would, unknown end tags are ignored.
fn parse_html(html: &str) -> Vec<Node> {
    let mut stack = vec![Element::new("#root")];
    let mut rest = html;
    while !rest.is_empty() {
        let Some(lt) = rest.find('<') else {
            push_text(&mut stack, rest);
            break;
        };
        push_text(&mut stack, &rest[..lt]);
        rest = &rest[lt..];
        if let Some(comment) = rest.strip_prefix("<!--") {
            rest = comment.find("-->").map_or("", |end| &comment[end + 3..]);
        } else if rest.starts_with("<!") || rest.starts_with("<?") {
            rest = rest.find('>').map_or("", |end| &rest[end + 1..]);
        } else if let Some(end_tag) = rest.strip_prefix("</") {
            let end = end_tag.find('>').unwrap_or(end_tag.len());
            close_tag(
                &mut stack,
                end_tag[..end].trim().to_ascii_lowercase().as_str(),
            );
            rest = end_tag.get(end + 1..).unwrap_or("");
        } else if rest[1..].starts_with(|c: char| c.is_ascii_alphabetic()) {
            let (element, after) = read_start_tag(rest);
            rest = after;
            if matches!(element.tag.as_str(), "script" | "style") {
                rest = skip_raw_text(rest, &element.tag);
                continue;
            }
            implicit_close(&mut stack, &element.tag);
            if VOID.contains(&element.tag.as_str()) {
                if let Some(top) = stack.last_mut() {
                    top.children.push(Node::Element(element));
                }
            } else {
                stack.push(element);
            }
        } else {
            push_text(&mut stack, "<");
            rest = &rest[1..];
        }
    }
    pop_to(&mut stack, 1);
    stack.pop().map(|root| root.children).unwrap_or_default()
}

/// Reads one start tag; returns the element and the input after its `>`.
fn read_start_tag(input: &str) -> (Element, &str) {
    let mut cur = &input[1..];
    let name_len = cur
        .find(|c: char| c.is_whitespace() || matches!(c, '>' | '/'))
        .unwrap_or(cur.len());
    let mut element = Element::new(&cur[..name_len].to_ascii_lowercase());
    cur = &cur[name_len..];
    loop {
        cur = cur.trim_start_matches(|c: char| c.is_whitespace() || c == '/');
        match cur.chars().next() {
            None => return (element, cur),
            Some('>') => return (element, &cur[1..]),
            _ => {}
        }
        let name_len = cur
            .find(|c: char| c.is_whitespace() || matches!(c, '=' | '>' | '/'))
            .unwrap_or(cur.len());
        if name_len == 0 {
            cur = &cur[1..];
            continue;
        }
        let name = cur[..name_len].to_ascii_lowercase();
        cur = cur[name_len..].trim_start();
        let mut value = String::new();
        if let Some(after) = cur.strip_prefix('=') {
            let after = after.trim_start();
            match after.chars().next() {
                Some(quote @ ('"' | '\'')) => {
                    let body = &after[1..];
                    let end = body.find(quote).unwrap_or(body.len());
                    value = html_escape::decode_html_entities(&body[..end]).into_owned();
                    cur = body.get(end + 1..).unwrap_or("");
                }
                _ => {
                    let end = after
                        .find(|c: char| c.is_whitespace() || c == '>')
                        .unwrap_or(after.len());
                    value = html_escape::decode_html_entities(&after[..end]).into_owned();
                    cur = &after[end..];
                }
            }
        }
        element.attrs.push((name, value));
    }
}

/// The input after `</tag>`, skipping the script or style text before it.
fn skip_raw_text<'a>(input: &'a str, tag: &str) -> &'a str {
    let closing = format!("</{tag}");
    let Some(start) = input.to_ascii_lowercase().find(&closing) else {
        return "";
    };
    input[start..]
        .find('>')
        .map_or("", |end| &input[start + end + 1..])
}

fn push_text(stack: &mut [Element], text: &str) {
    if text.is_empty() {
        return;
    }
    let decoded = html_escape::decode_html_entities(text);
    let Some(top) = stack.last_mut() else {
        return;
    };
    if let Some(Node::Text(last)) = top.children.last_mut() {
        last.push_str(&decoded);
    } else {
        top.children.push(Node::Text(decoded.into_owned()));
    }
}

/// Closes everything above `depth` elements on the stack, attaching each to its parent.
fn pop_to(stack: &mut Vec<Element>, depth: usize) {
    while stack.len() > depth {
        if let Some(element) = stack.pop() {
            if let Some(parent) = stack.last_mut() {
                parent.children.push(Node::Element(element));
            }
        }
    }
}

fn close_tag(stack: &mut Vec<Element>, tag: &str) {
    if let Some(index) = stack.iter().rposition(|element| element.tag == tag) {
        if index > 0 {
            pop_to(stack, index);
        }
    }
}

/// Closes the open element a new start tag implies (`<li>` after `<li>`).
fn implicit_close(stack: &mut Vec<Element>, tag: &str) {
    if ENDS_PARAGRAPH.contains(&tag) {
        if stack.last().is_some_and(|top| top.tag == "p") {
            pop_to(stack, stack.len() - 1);
        }
        return;
    }
    let (targets, boundary): (&[&str], &[&str]) = match tag {
        "li" => (&["li"], &["ul", "ol"]),
        "dt" | "dd" => (&["dt", "dd"], &["dl"]),
        "td" | "th" => (&["td", "th"], &["table"]),
        "tr" => (&["tr"], &["table"]),
        "thead" | "tbody" | "tfoot" => (&["thead", "tbody", "tfoot"], &["table"]),
        _ => return,
    };
    for (index, open) in stack.iter().enumerate().rev() {
        if targets.contains(&open.tag.as_str()) {
            pop_to(stack, index);
            return;
        }
        if boundary.contains(&open.tag.as_str()) {
            return;
        }
    }
}

fn is_block(tag: &str) -> bool {
    BLOCK.contains(&tag)
}

/// The Markdown blocks for a run of sibling nodes; loose text and inline
/// elements between block elements become paragraphs of their own.
fn blocks(nodes: &[Node]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut pending: Vec<Node> = Vec::new();
    // `out.len()` just after a bullet list was added, so a list that directly
    // follows it (DOCX emits one `ul` per paragraph) continues the same list.
    let mut bullet_list_at: Option<usize> = None;
    for node in nodes {
        match node {
            Node::Element(element) if SKIPPED.contains(&element.tag.as_str()) => {}
            Node::Element(element) if is_block(&element.tag) => {
                flush_inline(&mut pending, &mut out);
                let rendered = render_block(element);
                if rendered.is_empty() {
                    continue;
                }
                if element.tag == "ul" && bullet_list_at == Some(out.len()) && rendered.len() == 1 {
                    if let Some(last) = out.last_mut() {
                        last.push('\n');
                        last.push_str(&rendered[0]);
                    }
                } else {
                    out.extend(rendered);
                }
                bullet_list_at = (element.tag == "ul").then_some(out.len());
            }
            _ => pending.push(node.clone()),
        }
    }
    flush_inline(&mut pending, &mut out);
    out
}

fn flush_inline(pending: &mut Vec<Node>, out: &mut Vec<String>) {
    let text = tidy(&inline(pending));
    pending.clear();
    if !text.is_empty() {
        out.push(text);
    }
}

/// Drops the leading spaces a collapsed line break leaves on the next line.
fn tidy(text: &str) -> String {
    text.lines()
        .map(str::trim_start)
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_string()
}

fn flatten(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn render_block(element: &Element) -> Vec<String> {
    let one = |text: String| {
        if text.is_empty() {
            Vec::new()
        } else {
            vec![text]
        }
    };
    if attr(element, "data-type") == Some("block-math") {
        return one(attr(element, "data-latex")
            .map(str::trim)
            .filter(|latex| !latex.is_empty())
            .map(|latex| format!("$$\n{latex}\n$$"))
            .unwrap_or_default());
    }
    match element.tag.as_str() {
        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
            let level = element.tag[1..].parse::<usize>().unwrap_or(1);
            let text = flatten(&inline(&element.children));
            one(if text.is_empty() {
                String::new()
            } else {
                format!("{} {text}", "#".repeat(level))
            })
        }
        "ul" | "ol" => one(list(element)),
        "pre" => {
            let language = element
                .children
                .iter()
                .filter_map(as_element)
                .find(|child| child.tag == "code")
                .and_then(|code| attr(code, "class"))
                .and_then(|class| {
                    class.split_whitespace().find_map(|name| {
                        name.strip_prefix("language-")
                            .or(name.strip_prefix("lang-"))
                    })
                })
                .unwrap_or_default();
            one(fenced(&text_content(element), language))
        }
        "blockquote" => {
            let inner = blocks(&element.children).join("\n\n");
            one(inner
                .lines()
                .map(|line| {
                    if line.is_empty() {
                        ">".to_string()
                    } else {
                        format!("> {line}")
                    }
                })
                .collect::<Vec<_>>()
                .join("\n"))
        }
        "hr" => vec!["---".to_string()],
        "table" => {
            let mut rows = Vec::new();
            collect_rows(element, &mut rows);
            one(pipe_table(&rows))
        }
        _ => blocks(&element.children),
    }
}

fn as_element(node: &Node) -> Option<&Element> {
    match node {
        Node::Element(element) => Some(element),
        Node::Text(_) => None,
    }
}

fn collect_rows(element: &Element, rows: &mut Vec<Vec<String>>) {
    for child in element.children.iter().filter_map(as_element) {
        match child.tag.as_str() {
            "tr" => {
                let cells: Vec<String> = child
                    .children
                    .iter()
                    .filter_map(as_element)
                    .filter(|cell| matches!(cell.tag.as_str(), "td" | "th"))
                    .map(|cell| blocks(&cell.children).join(" "))
                    .collect();
                if cells.iter().any(|cell| !cell.trim().is_empty()) {
                    rows.push(cells);
                }
            }
            "thead" | "tbody" | "tfoot" => collect_rows(child, rows),
            _ => {}
        }
    }
}

/// One list as Markdown; nested lists indent under their item.
fn list(element: &Element) -> String {
    let ordered = element.tag == "ol";
    let mut number: usize = attr(element, "start")
        .and_then(|start| start.trim().parse().ok())
        .unwrap_or(1);
    let mut lines: Vec<String> = Vec::new();
    for item in element.children.iter().filter_map(as_element) {
        if matches!(item.tag.as_str(), "ul" | "ol") {
            lines.extend(list(item).lines().map(|line| format!("  {line}")));
            continue;
        }
        let marker = if ordered {
            format!("{number}. ")
        } else {
            "- ".to_string()
        };
        number += 1;
        let parts = blocks(&item.children);
        if parts.is_empty() {
            continue;
        }
        let mut body = String::new();
        for (index, part) in parts.iter().enumerate() {
            if index > 0 {
                body.push_str(if looks_like_list(part) { "\n" } else { "\n\n" });
            }
            body.push_str(part);
        }
        let indent = " ".repeat(marker.len());
        for (index, line) in body.lines().enumerate() {
            if index == 0 {
                lines.push(format!("{marker}{line}"));
            } else if line.is_empty() {
                lines.push(String::new());
            } else {
                lines.push(format!("{indent}{line}"));
            }
        }
    }
    lines.join("\n")
}

fn looks_like_list(block: &str) -> bool {
    block.starts_with("- ")
        || block.split_once(". ").is_some_and(|(number, _)| {
            !number.is_empty() && number.chars().all(|c| c.is_ascii_digit())
        })
}

/// The element's text with its whitespace as written (code blocks).
fn text_content(element: &Element) -> String {
    let mut out = String::new();
    for child in &element.children {
        match child {
            Node::Text(text) => out.push_str(text),
            Node::Element(inner) if inner.tag == "br" => out.push('\n'),
            Node::Element(inner) if SKIPPED.contains(&inner.tag.as_str()) => {}
            Node::Element(inner) => out.push_str(&text_content(inner)),
        }
    }
    out
}

fn inline(nodes: &[Node]) -> String {
    let mut out = String::new();
    for node in coalesce(nodes) {
        match &node {
            Node::Text(text) => push_collapsed(&mut out, text),
            Node::Element(element) => out.push_str(&inline_element(element)),
        }
    }
    out
}

/// Adjacent bare `strong`/`em`/... siblings become one element.
fn coalesce(nodes: &[Node]) -> Vec<Node> {
    let mut out: Vec<Node> = Vec::new();
    for node in nodes {
        if let (Some(Node::Element(previous)), Node::Element(next)) = (out.last_mut(), node) {
            if previous.tag == next.tag
                && MERGEABLE.contains(&previous.tag.as_str())
                && previous.attrs.is_empty()
                && next.attrs.is_empty()
            {
                previous.children.extend(next.children.iter().cloned());
                continue;
            }
        }
        out.push(node.clone());
    }
    out
}

/// Whitespace runs become one space; none follows a space or line break.
fn push_collapsed(out: &mut String, text: &str) {
    for c in text.chars() {
        if c.is_whitespace() {
            if !out.ends_with(' ') && !out.ends_with('\n') {
                out.push(' ');
            }
        } else {
            out.push(c);
        }
    }
}

fn inline_element(element: &Element) -> String {
    if SKIPPED.contains(&element.tag.as_str()) {
        return String::new();
    }
    if attr(element, "data-type") == Some("inline-math") {
        return attr(element, "data-latex")
            .map(str::trim)
            .filter(|latex| !latex.is_empty())
            .map(|latex| format!("${latex}$"))
            .unwrap_or_default();
    }
    match element.tag.as_str() {
        "br" => "  \n".to_string(),
        "strong" | "b" => wrap(&inline(&element.children), "**", "**"),
        "em" | "i" => wrap(&inline(&element.children), "*", "*"),
        "del" | "s" | "strike" => wrap(&inline(&element.children), "~~", "~~"),
        "code" | "kbd" | "samp" | "tt" => {
            let text = flatten(&text_content(element));
            if text.is_empty() {
                return text;
            }
            let ticks = "`".repeat(longest_backtick_run(&text) + 1);
            if text.contains('`') {
                format!("{ticks} {text} {ticks}")
            } else {
                format!("{ticks}{text}{ticks}")
            }
        }
        "a" => {
            let text = inline(&element.children);
            let url = attr(element, "href")
                .map(str::trim)
                .filter(|href| {
                    !href.is_empty()
                        && !href.starts_with('#')
                        && !href.to_ascii_lowercase().starts_with("javascript:")
                })
                .map(|href| {
                    href.replace(' ', "%20")
                        .replace('(', "%28")
                        .replace(')', "%29")
                });
            match url {
                Some(url) => wrap(&text, "[", &format!("]({url})")),
                None => text,
            }
        }
        "img" => {
            let source = attr(element, "src").map(str::trim).unwrap_or_default();
            if source.is_empty() || source.starts_with("data:") {
                String::new()
            } else {
                let alt = flatten(attr(element, "alt").unwrap_or_default());
                format!("![{alt}]({source})")
            }
        }
        tag if is_block(tag) => format!(" {} ", inline(&element.children)),
        _ => inline(&element.children),
    }
}

/// `inner` between markers, with the whitespace around it kept outside them
/// (`** x **` is not emphasis in Markdown).
fn wrap(inner: &str, open: &str, close: &str) -> String {
    let body = inner.trim();
    if body.is_empty() {
        return inner.to_string();
    }
    let lead = &inner[..inner.len() - inner.trim_start().len()];
    let trail = &inner[inner.trim_end().len()..];
    format!("{lead}{open}{body}{close}{trail}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use docx_rs::{
        Docx, Hyperlink, HyperlinkType, IndentLevel, NumberingId, Paragraph, Run, Table, TableCell,
        TableRow,
    };
    use std::path::PathBuf;

    fn fixture(name: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/convert")
            .join(name)
    }

    fn markdown(path: &Path) -> String {
        match to_markdown(path) {
            Ok(Converted::Markdown(text)) => text,
            other => panic!("expected Markdown for {}, got {other:?}", path.display()),
        }
    }

    fn write_to(dir: &tempfile::TempDir, name: &str, bytes: &[u8]) -> PathBuf {
        let path = dir.path().join(name);
        std::fs::write(&path, bytes).expect("write fixture");
        path
    }

    #[test]
    fn plain_text_and_markdown_pass_through() {
        let text = markdown(&fixture("sample.txt"));
        assert_eq!(
            text,
            "Plain notes.\n  Indented line stays.\n\nSecond paragraph.\n"
        );
        let dir = tempfile::tempdir().expect("temp dir");
        let note = write_to(&dir, "NOTE.MD", b"# Title\n\n- item\n");
        assert_eq!(markdown(&note), "# Title\n\n- item\n");
    }

    #[test]
    fn html_becomes_markdown() {
        let text = markdown(&fixture("sample.html"));
        assert!(text.starts_with("# Field notes\n\n"), "{text}");
        assert!(text.contains(
            "First paragraph with **bold**, *italic* and a [link](https://example.com/a)."
        ));
        assert!(text.contains("- Alpha\n- Beta\n  - Nested"), "{text}");
        assert!(text.contains("1. One\n2. Two"), "{text}");
        assert!(
            text.contains("| Name | Score |\n| --- | --- |\n| Ann | 9 |\n| Bo | 7 |"),
            "{text}"
        );
        assert!(text.contains("```rust\nfn main() {}\n```"), "{text}");
        for dropped in ["not text", "color", "Ignored title", "<"] {
            assert!(!text.contains(dropped), "{dropped} leaked: {text}");
        }
    }

    #[test]
    fn csv_becomes_a_pipe_table() {
        let text = markdown(&fixture("sample.csv"));
        assert_eq!(
            text,
            "| name | quote | score |\n| --- | --- | --- |\n\
             | Ann | Hello, world | 9 |\n| Bo | She said \"hi\"\\|bye | 7 |"
        );
    }

    #[test]
    fn json_becomes_a_fenced_block() {
        let text = markdown(&fixture("sample.json"));
        assert_eq!(
            text,
            "```json\n{\"title\": \"Field notes\", \"tags\": [\"a\", \"b\"]}\n```"
        );
    }

    fn sample_docx() -> Vec<u8> {
        let cell = |text: &str| {
            TableCell::new().add_paragraph(Paragraph::new().add_run(Run::new().add_text(text)))
        };
        let doc = Docx::new()
            .add_paragraph(
                Paragraph::new()
                    .style("Heading1")
                    .add_run(Run::new().add_text("Field guide")),
            )
            .add_paragraph(
                Paragraph::new()
                    .add_run(Run::new().add_text("Some "))
                    .add_run(Run::new().add_text("bold").bold())
                    .add_run(Run::new().add_text(" and "))
                    .add_run(Run::new().add_text("italic").italic())
                    .add_run(Run::new().add_text(" text, see "))
                    .add_hyperlink(
                        Hyperlink::new("https://example.com/docs?a=1&b=2", HyperlinkType::External)
                            .add_run(Run::new().add_text("the docs")),
                    )
                    .add_run(Run::new().add_text(".")),
            )
            .add_paragraph(
                Paragraph::new()
                    .add_run(Run::new().add_text("First point"))
                    .numbering(NumberingId::new(1), IndentLevel::new(0)),
            )
            .add_paragraph(
                Paragraph::new()
                    .add_run(Run::new().add_text("Second point"))
                    .numbering(NumberingId::new(1), IndentLevel::new(0)),
            )
            .add_table(Table::new(vec![
                TableRow::new(vec![cell("Feature"), cell("Value")]),
                TableRow::new(vec![cell("Gain"), cell("40")]),
            ]));
        let mut buffer = Vec::new();
        doc.build()
            .pack(std::io::Cursor::new(&mut buffer))
            .expect("pack docx");
        buffer
    }

    #[test]
    fn docx_keeps_headings_emphasis_links_lists_and_tables() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = write_to(&dir, "guide.docx", &sample_docx());
        let text = markdown(&path);
        assert!(text.starts_with("# Field guide\n\n"), "{text}");
        assert!(
            text.contains(
                "Some **bold** and *italic* text, see [the docs](https://example.com/docs?a=1&b=2)."
            ),
            "{text}"
        );
        assert!(text.contains("- First point\n- Second point"), "{text}");
        assert!(
            text.contains("| Feature | Value |\n| --- | --- |\n| Gain | 40 |"),
            "{text}"
        );
    }

    /// A one-page PDF: each entry of `lines` is drawn as its own text line.
    fn sample_pdf(lines: &[&str]) -> Vec<u8> {
        let mut content = String::from("BT /F1 12 Tf 14 TL 72 720 Td\n");
        for line in lines {
            content.push_str(&format!("({line}) Tj T*\n"));
        }
        content.push_str("ET");
        let objects = [
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R \
             /Resources << /Font << /F1 5 0 R >> >> >>"
                .to_string(),
            format!(
                "<< /Length {} >>\nstream\n{content}\nendstream",
                content.len()
            ),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
        ];
        let mut pdf = b"%PDF-1.4\n".to_vec();
        let mut offsets = Vec::new();
        for (index, object) in objects.iter().enumerate() {
            offsets.push(pdf.len());
            pdf.extend(format!("{} 0 obj\n{object}\nendobj\n", index + 1).bytes());
        }
        let xref = pdf.len();
        pdf.extend(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).bytes());
        for offset in offsets {
            pdf.extend(format!("{offset:010} 00000 n \n").bytes());
        }
        pdf.extend(
            format!(
                "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
                objects.len() + 1
            )
            .bytes(),
        );
        pdf
    }

    #[test]
    fn pdf_text_becomes_paragraphs_with_hyphenated_words_rejoined() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = write_to(
            &dir,
            "report.pdf",
            &sample_pdf(&[
                "Quarterly report",
                "A sentence that is hyph-",
                "enated here.",
            ]),
        );
        let text = markdown(&path);
        assert!(text.contains("Quarterly report"), "{text}");
        assert!(text.contains("hyphenated here."), "{text}");
    }

    #[test]
    fn pdf_line_joining_keeps_paragraph_breaks() {
        let joined = "First line\nsecond co-\noperative line\n\nNext paragraph\n";
        let paragraphs: Vec<String> = joined.split("\n\n").map(join_lines).collect();
        assert_eq!(
            paragraphs,
            ["First line second cooperative line", "Next paragraph"]
        );
        assert_eq!(join_lines("well-\nKnown"), "well- Known");
    }

    #[test]
    fn other_formats_are_left_to_the_sidecar() {
        for name in ["old.xls", "old.PPT", "old.doc", "photo.png", "noext"] {
            assert_eq!(
                to_markdown(Path::new(name)),
                Ok(Converted::Unsupported),
                "{name}"
            );
        }
    }

    #[test]
    fn files_without_text_are_an_error() {
        let dir = tempfile::tempdir().expect("temp dir");
        for name in ["blank.txt", "blank.html", "blank.csv", "blank.json"] {
            let path = write_to(&dir, name, b" \n\t\n");
            assert_eq!(
                to_markdown(&path),
                Err("conversion produced no text".to_string()),
                "{name}"
            );
        }
    }

    #[test]
    fn unreadable_files_report_why() {
        let dir = tempfile::tempdir().expect("temp dir");
        let missing = to_markdown(&dir.path().join("missing.txt")).expect_err("missing file");
        assert!(missing.starts_with("conversion failed: "), "{missing}");
        for name in ["broken.docx", "broken.pdf"] {
            let path = write_to(&dir, name, b"this is not a document");
            let error = to_markdown(&path).expect_err(name);
            assert!(error.starts_with("conversion failed: "), "{name}: {error}");
        }
    }

    #[test]
    fn malformed_html_still_converts() {
        let text = html_to_markdown(
            "<p>One<p>Two <b>bold <i>both</b> tail<br>next<ul><li>a<li>b</ul><a href=x y>link</a> 1 < 2",
        );
        assert!(
            text.starts_with("One\n\nTwo **bold *both*** tail"),
            "{text}"
        );
        assert!(text.contains("- a\n- b"), "{text}");
        assert!(text.contains("[link](x)"), "{text}");
        assert!(text.ends_with("1 < 2"), "{text}");
    }
}
