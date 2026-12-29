//! Helpers shared by the zipped-XML formats (PPTX, XLSX, EPUB, ODF): reading
//! parts, relationships, part paths, and the text normalisation MarkItDown
//! applies to every result.

use std::fs::File;
use std::io::Read;
use std::path::Path;

use roxmltree::{Document, Node, ParsingOptions};
use zip::ZipArchive;

use super::failed;

pub(super) type Package = ZipArchive<File>;

/// No single XML part of a document is legitimately larger than this.
const MAX_PART: u64 = 256 * 1024 * 1024;

pub(super) fn open(path: &Path) -> Result<Package, String> {
    let file = File::open(path).map_err(failed)?;
    ZipArchive::new(file).map_err(failed)
}

/// One part as text. The error names the part, without the `conversion failed`
/// prefix, so callers can say what the package was supposed to be.
pub(super) fn entry(package: &mut Package, name: &str) -> Result<String, String> {
    let file = package
        .by_name(name)
        .map_err(|error| format!("{name}: {error}"))?;
    let mut bytes = Vec::new();
    file.take(MAX_PART + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("{name}: {error}"))?;
    if bytes.len() as u64 > MAX_PART {
        return Err(format!("{name} is too large"));
    }
    let text = String::from_utf8(bytes)
        .unwrap_or_else(|error| String::from_utf8_lossy(error.as_bytes()).into_owned());
    Ok(text.trim_start_matches('\u{feff}').to_string())
}

pub(super) fn entry_opt(package: &mut Package, name: &str) -> Option<String> {
    entry(package, name).ok()
}

pub(super) fn parse(xml: &str) -> Result<Document<'_>, String> {
    // XHTML-era packages still carry a DOCTYPE; roxmltree refuses those by default.
    let options = ParsingOptions {
        allow_dtd: true,
        ..ParsingOptions::default()
    };
    Document::parse_with_options(xml, options).map_err(|error| error.to_string())
}

// ---------------------------------------------------------------------------
// Relationships and part paths

pub(super) struct Rel {
    pub id: String,
    pub kind: String,
    pub target: String,
}

/// The relationships of a `.rels` part; an unreadable part has none.
pub(super) fn relationships(xml: &str) -> Vec<Rel> {
    let Ok(document) = parse(xml) else {
        return Vec::new();
    };
    document
        .descendants()
        .filter(|node| is(*node, "Relationship"))
        .filter_map(|node| {
            Some(Rel {
                id: node.attribute("Id")?.to_string(),
                kind: node.attribute("Type")?.to_string(),
                target: node.attribute("Target")?.to_string(),
            })
        })
        .collect()
}

/// The first relationship whose type ends with `/suffix` (`slideLayout`, ...).
pub(super) fn related<'a>(rels: &'a [Rel], suffix: &str) -> Option<&'a Rel> {
    rels.iter()
        .find(|rel| rel.kind.rsplit('/').next() == Some(suffix))
}

pub(super) fn parent_dir(part: &str) -> &str {
    part.rsplit_once('/').map_or("", |(dir, _)| dir)
}

/// `ppt/slides/slide1.xml` -> `ppt/slides/_rels/slide1.xml.rels`.
pub(super) fn rels_path(part: &str) -> String {
    match part.rsplit_once('/') {
        Some((dir, file)) => format!("{dir}/_rels/{file}.rels"),
        None => format!("_rels/{part}.rels"),
    }
}

/// A relationship target as a package path, relative to the folder of its source part.
pub(super) fn resolve(dir: &str, target: &str) -> String {
    match target.strip_prefix('/') {
        Some(absolute) => normalise_path(absolute),
        None if dir.is_empty() => normalise_path(target),
        None => normalise_path(&format!("{dir}/{target}")),
    }
}

pub(super) fn normalise_path(path: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for segment in path.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    parts.join("/")
}

// ---------------------------------------------------------------------------
// XML navigation by local name (the packages use several namespace spellings)

pub(super) fn is(node: Node, name: &str) -> bool {
    node.is_element() && node.tag_name().name() == name
}

pub(super) fn child<'a, 'i>(node: Node<'a, 'i>, name: &str) -> Option<Node<'a, 'i>> {
    node.children().find(|candidate| is(*candidate, name))
}

pub(super) fn children_named<'a, 'i>(node: Node<'a, 'i>, name: &str) -> Vec<Node<'a, 'i>> {
    node.children()
        .filter(|candidate| is(*candidate, name))
        .collect()
}

/// An attribute by local name, whatever its namespace.
pub(super) fn local_attr<'a>(node: Node<'a, '_>, name: &str) -> Option<&'a str> {
    node.attributes()
        .find(|attribute| attribute.name() == name)
        .map(|attribute| attribute.value())
}

/// The `r:<name>` relationship-id attribute (`id`, `embed`).
pub(super) fn rel_attr<'a>(node: Node<'a, '_>, name: &str) -> Option<&'a str> {
    node.attributes()
        .find(|attribute| {
            attribute.name() == name
                && attribute
                    .namespace()
                    .is_some_and(|namespace| namespace.ends_with("/relationships"))
        })
        .map(|attribute| attribute.value())
}

/// All the text under a node.
pub(super) fn text_of(node: Node) -> String {
    node.descendants()
        .filter(|descendant| descendant.is_text())
        .filter_map(|descendant| descendant.text())
        .collect()
}

// ---------------------------------------------------------------------------
// Text

/// Python's `repr(float)`, which MarkItDown prints for chart and cell values.
pub(super) fn py_float_repr(value: f64) -> String {
    if value.is_nan() {
        return "nan".into();
    }
    if value.is_infinite() {
        return if value > 0.0 { "inf" } else { "-inf" }.into();
    }
    let magnitude = value.abs();
    if magnitude != 0.0 && !(1e-4..1e16).contains(&magnitude) {
        return exponent_form(&format!("{value:e}"));
    }
    let plain = value.to_string();
    if plain.contains('.') {
        plain
    } else {
        format!("{plain}.0")
    }
}

/// Rust's `1.5e22` as C and Python write it: `1.5e+22`, `1e-05`.
pub(super) fn exponent_form(rust: &str) -> String {
    let (mantissa, exponent) = rust.split_once('e').unwrap_or((rust, "0"));
    let exponent: i32 = exponent.parse().unwrap_or(0);
    let sign = if exponent < 0 { '-' } else { '+' };
    format!("{mantissa}e{sign}{:02}", exponent.abs())
}

/// The clean-up MarkItDown runs over every conversion: trailing whitespace is
/// dropped from each line (except a Markdown hard break when `hard_breaks`),
/// three or more newlines become two, and the ends are trimmed.
pub(super) fn normalise(text: &str, hard_breaks: bool) -> String {
    let mut out = String::with_capacity(text.len());
    let mut blank_lines = 0;
    for (index, line) in text.lines().enumerate() {
        let trimmed = line.trim_end();
        if trimmed.is_empty() {
            blank_lines += 1;
            continue;
        }
        if index > 0 {
            // One newline ends the previous line; each blank line adds one more, up to one.
            out.push('\n');
            if blank_lines > 0 {
                out.push('\n');
            }
        }
        blank_lines = 0;
        out.push_str(trimmed);
        if hard_breaks && line.ends_with("  ") {
            out.push_str("  ");
        }
    }
    out.trim().to_string()
}

/// A percent-decoded path (`ch%202.xhtml` -> `ch 2.xhtml`).
pub(super) fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        let hex = |offset: usize| {
            bytes
                .get(index + offset)
                .and_then(|byte| (*byte as char).to_digit(16))
        };
        if bytes[index] == b'%' {
            if let (Some(high), Some(low)) = (hex(1), hex(2)) {
                out.push((high * 16 + low) as u8);
                index += 3;
                continue;
            }
        }
        out.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}
