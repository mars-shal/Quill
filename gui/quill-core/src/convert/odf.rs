//! OpenDocument text, spreadsheets and presentations. MarkItDown has no ODF
//! converter, so these follow the shapes it uses for the Office formats: a text
//! document goes through the HTML converter (headings, emphasis, links, lists,
//! tables), a spreadsheet is a `## Sheet` section with a pandas-style pipe
//! table (the XLSX renderer), and a presentation is a `<!-- Slide number: N -->`
//! marker, `# Title`, plain text lines and `### Notes:` per slide (the PPTX layout).

use std::collections::HashMap;
use std::path::Path;

use roxmltree::Node;

use super::package::{self, child, children_named, is, local_attr};
use super::xlsx::{number_cell, parse_iso, sheets_markdown, Cell};
use super::{failed, html_to_markdown};

/// Elements whose text is not part of the reading flow.
const SKIPPED: &[&str] = &[
    "note",
    "annotation",
    "annotation-end",
    "tracked-changes",
    "forms",
    "image",
];

fn content(path: &Path) -> Result<(String, String), String> {
    let mut package = package::open(path)?;
    let content = package::entry(&mut package, "content.xml")
        .map_err(|error| failed(format!("not an OpenDocument file: {error}")))?;
    let styles = package::entry_opt(&mut package, "styles.xml").unwrap_or_default();
    Ok((content, styles))
}

// ---------------------------------------------------------------------------
// Text documents (ODT)

/// Character styles that mean bold or italic, and list styles that number.
#[derive(Default)]
struct Styles {
    emphasis: HashMap<String, (bool, bool)>,
    numbered: HashMap<String, bool>,
}

impl Styles {
    fn read(&mut self, xml: &str) {
        let Ok(document) = package::parse(xml) else {
            return;
        };
        for node in document.descendants().filter(|node| node.is_element()) {
            let Some(name) = local_attr(node, "name") else {
                continue;
            };
            match node.tag_name().name() {
                "style" => {
                    let Some(properties) = child(node, "text-properties") else {
                        continue;
                    };
                    let bold = local_attr(properties, "font-weight") == Some("bold");
                    let italic = matches!(
                        local_attr(properties, "font-style"),
                        Some("italic" | "oblique")
                    );
                    self.emphasis.insert(name.to_string(), (bold, italic));
                }
                "list-style" => {
                    let numbered = node
                        .children()
                        .find(|level| level.is_element())
                        .is_some_and(|level| is(level, "list-level-style-number"));
                    self.numbered.insert(name.to_string(), numbered);
                }
                _ => {}
            }
        }
    }
}

pub(super) fn text_to_markdown(path: &Path) -> Result<String, String> {
    let (content, styles_xml) = content(path)?;
    let mut styles = Styles::default();
    styles.read(&styles_xml);
    styles.read(&content);
    let document = package::parse(&content).map_err(failed)?;
    let mut html = String::new();
    if let Some(body) = document.descendants().find(|node| is(*node, "text")) {
        blocks(body, &styles, false, &mut html);
    }
    Ok(html_to_markdown(&html))
}

fn blocks(parent: Node, styles: &Styles, numbered: bool, out: &mut String) {
    for node in parent.children().filter(|node| node.is_element()) {
        match node.tag_name().name() {
            "h" => {
                let level = local_attr(node, "outline-level")
                    .and_then(|level| level.parse::<usize>().ok())
                    .unwrap_or(1)
                    .clamp(1, 6);
                out.push_str(&format!("<h{level}>"));
                inline(node, styles, out);
                out.push_str(&format!("</h{level}>"));
            }
            "p" => {
                out.push_str("<p>");
                inline(node, styles, out);
                out.push_str("</p>");
            }
            "list" => {
                let numbered = local_attr(node, "style-name")
                    .and_then(|name| styles.numbered.get(name))
                    .copied()
                    .unwrap_or(numbered);
                let tag = if numbered { "ol" } else { "ul" };
                out.push_str(&format!("<{tag}>"));
                for item in node
                    .children()
                    .filter(|item| is(*item, "list-item") || is(*item, "list-header"))
                {
                    out.push_str("<li>");
                    blocks(item, styles, numbered, out);
                    out.push_str("</li>");
                }
                out.push_str(&format!("</{tag}>"));
            }
            "table" => table_html(node, styles, out),
            name if SKIPPED.contains(&name) => {}
            _ => blocks(node, styles, numbered, out),
        }
    }
}

fn inline(parent: Node, styles: &Styles, out: &mut String) {
    for node in parent.children() {
        if node.is_text() {
            out.push_str(&html_escape::encode_text(node.text().unwrap_or_default()));
            continue;
        }
        match node.tag_name().name() {
            "span" => {
                let (bold, italic) = local_attr(node, "style-name")
                    .and_then(|name| styles.emphasis.get(name))
                    .copied()
                    .unwrap_or_default();
                for (on, tag) in [(bold, "strong"), (italic, "em")] {
                    if on {
                        out.push_str(&format!("<{tag}>"));
                    }
                }
                inline(node, styles, out);
                for (on, tag) in [(italic, "em"), (bold, "strong")] {
                    if on {
                        out.push_str(&format!("</{tag}>"));
                    }
                }
            }
            "a" => match local_attr(node, "href") {
                Some(href) => {
                    out.push_str(&format!(
                        "<a href=\"{}\">",
                        html_escape::encode_double_quoted_attribute(href)
                    ));
                    inline(node, styles, out);
                    out.push_str("</a>");
                }
                None => inline(node, styles, out),
            },
            "s" => out.push(' '),
            "tab" => out.push(' '),
            "line-break" => out.push_str("<br>"),
            "frame" => {}
            name if SKIPPED.contains(&name) => {}
            _ => inline(node, styles, out),
        }
    }
}

fn table_html(table: Node, styles: &Styles, out: &mut String) {
    out.push_str("<table>");
    for row in table_rows(table) {
        out.push_str("<tr>");
        for cell in row
            .children()
            .filter(|cell| is(*cell, "table-cell") || is(*cell, "covered-table-cell"))
        {
            out.push_str("<td>");
            blocks(cell, styles, false, out);
            out.push_str("</td>");
        }
        out.push_str("</tr>");
    }
    out.push_str("</table>");
}

/// The rows of a table, including those grouped under header or row-group elements.
fn table_rows<'a, 'i>(table: Node<'a, 'i>) -> Vec<Node<'a, 'i>> {
    let mut rows = Vec::new();
    for node in table.children().filter(|node| node.is_element()) {
        match node.tag_name().name() {
            "table-row" => rows.push(node),
            "table-header-rows" | "table-row-group" | "table-rows" => {
                rows.extend(table_rows(node));
            }
            _ => {}
        }
    }
    rows
}

// ---------------------------------------------------------------------------
// Spreadsheets (ODS)

pub(super) fn sheet_to_markdown(path: &Path) -> Result<String, String> {
    let (content, _) = content(path)?;
    let document = package::parse(&content).map_err(failed)?;
    let sheets = document
        .descendants()
        .find(|node| is(*node, "spreadsheet"))
        .map(|book| {
            children_named(book, "table")
                .into_iter()
                .map(|sheet| {
                    (
                        local_attr(sheet, "name").unwrap_or_default().to_string(),
                        sheet_rows(sheet),
                    )
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(sheets_markdown(sheets))
}

/// What a sheet's `number-columns-repeated` and `number-rows-repeated` expand to,
/// at most: files pad their sheets with a million blank rows.
const MAX_ROWS: usize = 1_048_576;
const MAX_COLUMNS: usize = 16_384;
/// Repeats of a row that has content.
const MAX_REPEAT: usize = 1_024;

fn repeat(node: Node, name: &str) -> usize {
    local_attr(node, name)
        .and_then(|count| count.parse().ok())
        .unwrap_or(1)
        .max(1)
}

fn sheet_rows(sheet: Node) -> Vec<Vec<Cell>> {
    let mut grid: Vec<Vec<Cell>> = Vec::new();
    let mut blank_rows = 0;
    for row in table_rows(sheet) {
        let mut cells: Vec<Cell> = Vec::new();
        for cell in row
            .children()
            .filter(|cell| is(*cell, "table-cell") || is(*cell, "covered-table-cell"))
        {
            let times = repeat(cell, "number-columns-repeated");
            let value = cell_value(cell);
            if value == Cell::Empty {
                cells.resize((cells.len() + times).min(MAX_COLUMNS), Cell::Empty);
            } else {
                let room = MAX_COLUMNS.saturating_sub(cells.len());
                cells.extend(std::iter::repeat_n(value, times.min(room)));
            }
        }
        while cells.last() == Some(&Cell::Empty) {
            cells.pop();
        }
        let times = repeat(row, "number-rows-repeated");
        if cells.is_empty() {
            blank_rows += times;
            continue;
        }
        grid.extend(std::iter::repeat_n(
            Vec::new(),
            blank_rows.min(MAX_ROWS.saturating_sub(grid.len())),
        ));
        blank_rows = 0;
        for _ in 0..times.min(MAX_REPEAT) {
            grid.push(cells.clone());
        }
    }
    grid
}

fn cell_value(cell: Node) -> Cell {
    let attribute = |name: &str| local_attr(cell, name);
    match attribute("value-type") {
        Some("float" | "percentage" | "currency") => attribute("value")
            .and_then(number_cell)
            .unwrap_or(Cell::Empty),
        Some("date") => attribute("date-value").map_or(Cell::Empty, |value| {
            parse_iso(value).map_or_else(|| Cell::Text(value.to_string()), Cell::DateTime)
        }),
        Some("time") => {
            attribute("time-value").map_or(Cell::Empty, |value| Cell::Text(clock(value)))
        }
        Some("boolean") => Cell::Bool(attribute("boolean-value") == Some("true")),
        Some("string") => Cell::Text(attribute("string-value").map_or_else(
            || {
                cell.children()
                    .filter(|node| is(*node, "p") || is(*node, "h"))
                    .map(plain_text)
                    .collect::<Vec<_>>()
                    .join("\n")
            },
            str::to_string,
        )),
        _ => Cell::Empty,
    }
}

/// `PT09H30M00S` as `09:30:00`.
fn clock(duration: &str) -> String {
    let mut parts = [0u64; 3];
    let mut number = String::new();
    for c in duration.trim_start_matches("PT").chars() {
        match c {
            'H' | 'M' | 'S' => {
                let index = "HMS".find(c).unwrap_or(0);
                parts[index] = number.parse::<f64>().unwrap_or(0.0) as u64;
                number.clear();
            }
            other => number.push(other),
        }
    }
    format!("{:02}:{:02}:{:02}", parts[0], parts[1], parts[2])
}

/// A paragraph's text with its spaces, tabs and line breaks.
fn plain_text(paragraph: Node) -> String {
    let mut out = String::new();
    for node in paragraph.children() {
        if node.is_text() {
            out.push_str(node.text().unwrap_or_default());
            continue;
        }
        match node.tag_name().name() {
            "s" => {
                let count = local_attr(node, "c")
                    .and_then(|count| count.parse().ok())
                    .unwrap_or(1);
                out.push_str(&" ".repeat(count));
            }
            "tab" => out.push('\t'),
            "line-break" => out.push('\n'),
            name if SKIPPED.contains(&name) => {}
            _ => out.push_str(&plain_text(node)),
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Presentations (ODP)

pub(super) fn presentation_to_markdown(path: &Path) -> Result<String, String> {
    let (content, _) = content(path)?;
    let document = package::parse(&content).map_err(failed)?;
    let mut markdown = String::new();
    let Some(deck) = document
        .descendants()
        .find(|node| is(*node, "presentation"))
    else {
        return Ok(markdown);
    };
    for (index, page) in children_named(deck, "page").into_iter().enumerate() {
        markdown.push_str(&format!("\n\n<!-- Slide number: {} -->\n", index + 1));
        for shape in page
            .children()
            .filter(|node| node.is_element() && !is(*node, "notes"))
        {
            shape_markdown(shape, &mut markdown);
        }
        markdown = markdown.trim().to_string();
        if let Some(notes) = child(page, "notes") {
            let text = paragraphs(notes).join("\n");
            if !text.trim().is_empty() {
                markdown.push_str("\n\n### Notes:\n");
                markdown.push_str(&text);
            }
        }
    }
    Ok(package::normalise(&markdown, false))
}

fn shape_markdown(shape: Node, out: &mut String) {
    if let Some(table) = shape.descendants().find(|node| is(*node, "table")) {
        let mut html = String::new();
        table_html(table, &Styles::default(), &mut html);
        out.push_str(html_to_markdown(&html).trim());
        out.push('\n');
        return;
    }
    let lines = paragraphs(shape);
    if lines.is_empty() {
        return;
    }
    let text = lines.join("\n");
    if local_attr(shape, "class") == Some("title") {
        if !text.trim().is_empty() {
            out.push_str("# ");
            out.push_str(text.trim_start());
            out.push('\n');
        }
    } else {
        out.push_str(&text);
        out.push('\n');
    }
}

/// The paragraphs and headings under a node, in order.
fn paragraphs(node: Node) -> Vec<String> {
    node.descendants()
        .filter(|inner| is(*inner, "p") || is(*inner, "h"))
        .filter(|inner| !inner.ancestors().any(|up| is(up, "annotation")))
        .map(plain_text)
        .collect()
}
