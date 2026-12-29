//! PPTX to Markdown, in the shape MarkItDown (python-pptx) gives it: a
//! `<!-- Slide number: N -->` marker per slide, the title as `# Title`, every
//! other text frame as plain lines, tables as pipe tables, pictures as
//! `![alt](Name.jpg)`, charts as a `### Chart` table, and speaker notes under
//! `### Notes:`. Shapes are read in (top, left) order, as MarkItDown sorts them.

use std::path::Path;

use roxmltree::{Document, Node, NodeId};

use super::package::{
    self, child, children_named, is, py_float_repr, rel_attr, related, text_of, Package, Rel,
};
use super::{failed, html_to_markdown};

const SHAPES: &[&str] = &["sp", "pic", "graphicFrame", "grpSp", "cxnSp"];

pub(super) fn to_markdown(path: &Path) -> Result<String, String> {
    let mut package = package::open(path)?;
    let not_a_deck = |error: String| failed(format!("not a PowerPoint presentation: {error}"));
    let presentation = package::entry(&mut package, "ppt/presentation.xml").map_err(not_a_deck)?;
    let rels = package::relationships(
        &package::entry_opt(&mut package, "ppt/_rels/presentation.xml.rels").unwrap_or_default(),
    );
    let presentation = package::parse(&presentation).map_err(failed)?;
    let parts: Vec<String> = presentation
        .descendants()
        .filter(|node| is(*node, "sldId"))
        .filter_map(|node| rel_attr(node, "id"))
        .filter_map(|id| rels.iter().find(|rel| rel.id == id))
        .map(|rel| package::resolve("ppt", &rel.target))
        .collect();

    let mut markdown = String::new();
    for (index, part) in parts.iter().enumerate() {
        markdown.push_str(&format!("\n\n<!-- Slide number: {} -->\n", index + 1));
        let slide = slide_markdown(&mut package, part).map_err(failed)?;
        markdown.push_str(&slide);
        markdown = markdown.trim().to_string();
    }
    Ok(package::normalise(&markdown, false))
}

/// The shapes and notes of one slide, appended after its marker.
fn slide_markdown(package: &mut Package, part: &str) -> Result<String, String> {
    let xml = package::entry(package, part)?;
    let slide = package::parse(&xml)?;
    let rels = package::relationships(
        &package::entry_opt(package, &package::rels_path(part)).unwrap_or_default(),
    );
    let dir = package::parent_dir(part).to_string();

    let layout_part = related(&rels, "slideLayout").map(|rel| package::resolve(&dir, &rel.target));
    let layout_xml = layout_part
        .as_ref()
        .and_then(|part| package::entry_opt(package, part));
    let master_part = layout_part.as_ref().and_then(|part| {
        let rels = package::relationships(
            &package::entry_opt(package, &package::rels_path(part)).unwrap_or_default(),
        );
        related(&rels, "slideMaster")
            .map(|rel| package::resolve(package::parent_dir(part), &rel.target))
    });
    let master_xml = master_part.and_then(|part| package::entry_opt(package, &part));
    let layout = layout_xml
        .as_deref()
        .and_then(|xml| package::parse(xml).ok());
    let master = master_xml
        .as_deref()
        .and_then(|xml| package::parse(xml).ok());

    let Some(tree) = slide.descendants().find(|node| is(*node, "spTree")) else {
        return Ok(String::new());
    };
    let title = shape_elements(tree)
        .into_iter()
        .find(|shape| placeholder(*shape).is_some_and(|(_, index)| index == 0))
        .map(|shape| shape.id());

    let mut walker = Walker {
        package,
        rels: &rels,
        dir: &dir,
        layout: layout.as_ref(),
        master: master.as_ref(),
        title,
        out: String::new(),
    };
    for shape in walker.sorted(tree) {
        walker.shape(shape);
    }
    let mut markdown = std::mem::take(&mut walker.out);

    if let Some(notes) = notes_text(walker.package, &rels, &dir) {
        if !notes.trim().is_empty() {
            markdown.push_str("\n\n### Notes:\n");
            markdown.push_str(&notes);
        }
    }
    Ok(markdown)
}

struct Walker<'a, 'd> {
    package: &'a mut Package,
    rels: &'a [Rel],
    dir: &'a str,
    layout: Option<&'a Document<'d>>,
    master: Option<&'a Document<'d>>,
    title: Option<NodeId>,
    out: String,
}

impl Walker<'_, '_> {
    fn shape(&mut self, shape: Node) {
        match shape.tag_name().name() {
            "pic" => self.out.push_str(&picture(shape)),
            "graphicFrame" => {
                if let Some(table) = shape.descendants().find(|node| is(*node, "tbl")) {
                    self.out.push_str(&table_markdown(table));
                }
                if let Some(chart) = shape.descendants().find(|node| is(*node, "chart")) {
                    let markdown = self.chart(chart);
                    self.out.push_str(&markdown);
                }
            }
            "sp" => {
                let text = shape_text(shape);
                if Some(shape.id()) == self.title {
                    if !text.trim().is_empty() {
                        self.out.push_str("# ");
                        self.out.push_str(text.trim_start());
                        self.out.push('\n');
                    }
                } else {
                    self.out.push_str(&text);
                    self.out.push('\n');
                }
            }
            "grpSp" => {
                for member in self.sorted(shape) {
                    self.shape(member);
                }
            }
            _ => {}
        }
    }

    /// The child shapes of a shape tree or group, in (top, left) order.
    fn sorted<'a, 'i>(&self, parent: Node<'a, 'i>) -> Vec<Node<'a, 'i>> {
        let mut shapes = shape_elements(parent);
        shapes.sort_by_key(|shape| self.position(*shape));
        shapes
    }

    /// (top, left) as MarkItDown sorts by it; a shape with no position sorts first.
    /// A placeholder without its own position takes its layout's, then the master's.
    fn position(&self, shape: Node) -> (i64, i64) {
        let offset = offset(shape).or_else(|| {
            let (kind, index) = placeholder(shape)?;
            let in_layout = self.layout?.descendants().find(|node| {
                SHAPES.contains(&node.tag_name().name())
                    && placeholder(*node).is_some_and(|(_, found)| found == index)
            })?;
            offset(in_layout).or_else(|| {
                let base = base_type(&kind);
                let in_master = self.master?.descendants().find(|node| {
                    SHAPES.contains(&node.tag_name().name())
                        && placeholder(*node).is_some_and(|(found, _)| found == base)
                })?;
                offset(in_master)
            })
        });
        offset.map_or((i64::MIN, i64::MIN), |(x, y)| (y, x))
    }

    fn chart(&mut self, chart: Node) -> String {
        let part = rel_attr(chart, "id")
            .and_then(|id| self.rels.iter().find(|rel| rel.id == id))
            .map(|rel| package::resolve(self.dir, &rel.target));
        part.and_then(|part| package::entry_opt(self.package, &part))
            .map_or_else(unsupported_chart, |xml| chart_markdown(&xml))
    }
}

fn shape_elements<'a, 'i>(parent: Node<'a, 'i>) -> Vec<Node<'a, 'i>> {
    parent
        .children()
        .filter(|node| node.is_element() && SHAPES.contains(&node.tag_name().name()))
        .collect()
}

/// The shape's own `a:off` as (x, y).
fn offset(shape: Node) -> Option<(i64, i64)> {
    let transform = match shape.tag_name().name() {
        "sp" | "pic" | "cxnSp" => child(shape, "spPr").and_then(|props| child(props, "xfrm")),
        "graphicFrame" => child(shape, "xfrm"),
        "grpSp" => child(shape, "grpSpPr").and_then(|props| child(props, "xfrm")),
        _ => None,
    }?;
    let origin = child(transform, "off")?;
    Some((
        origin.attribute("x")?.parse().ok()?,
        origin.attribute("y")?.parse().ok()?,
    ))
}

/// A placeholder's type (`obj` when unstated) and index (0 when unstated).
fn placeholder(shape: Node) -> Option<(String, u32)> {
    let properties = shape
        .children()
        .find(|node| node.is_element() && node.tag_name().name().starts_with("nv"))?;
    let marker = child(child(properties, "nvPr")?, "ph")?;
    Some((
        marker.attribute("type").unwrap_or("obj").to_string(),
        marker
            .attribute("idx")
            .and_then(|idx| idx.parse().ok())
            .unwrap_or(0),
    ))
}

/// The master placeholder type a layout placeholder of `kind` inherits from.
fn base_type(kind: &str) -> &str {
    match kind {
        "ctrTitle" | "title" => "title",
        "pic" | "bitmap" => "pic",
        "dt" | "ftr" | "sldNum" => kind,
        _ => "body",
    }
}

/// A text body as python-pptx reads it: paragraphs on lines, `a:br` as a vertical tab.
fn text_body(body: Node) -> String {
    children_named(body, "p")
        .into_iter()
        .map(|paragraph| {
            paragraph
                .children()
                .filter(|node| node.is_element())
                .map(|node| match node.tag_name().name() {
                    "r" | "fld" => child(node, "t").map(text_of).unwrap_or_default(),
                    "br" => "\u{b}".to_string(),
                    _ => String::new(),
                })
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn shape_text(shape: Node) -> String {
    child(shape, "txBody").map(text_body).unwrap_or_default()
}

fn picture(shape: Node) -> String {
    let properties = child(shape, "nvPicPr").and_then(|node| child(node, "cNvPr"));
    let name = properties
        .and_then(|node| node.attribute("name"))
        .unwrap_or_default();
    let description = properties
        .and_then(|node| node.attribute("descr"))
        .unwrap_or_default();
    let alt = if description.trim().is_empty() {
        name
    } else {
        description
    }
    .replace(['\r', '\n', '[', ']'], " ");
    let alt = alt.split_whitespace().collect::<Vec<_>>().join(" ");
    let file: String = name
        .chars()
        .filter(|c| c.is_alphanumeric() || *c == '_')
        .collect();
    format!("\n![{alt}]({file}.jpg)\n")
}

/// The table through the HTML converter, as MarkItDown does it: the first row
/// is the header.
fn table_markdown(table: Node) -> String {
    let mut html = String::from("<html><body><table>");
    for (index, row) in children_named(table, "tr").into_iter().enumerate() {
        html.push_str("<tr>");
        let tag = if index == 0 { "th" } else { "td" };
        for cell in children_named(row, "tc") {
            let text = child(cell, "txBody").map(text_body).unwrap_or_default();
            html.push_str(&format!(
                "<{tag}>{}</{tag}>",
                html_escape::encode_text(&text)
            ));
        }
        html.push_str("</tr>");
    }
    html.push_str("</table></body></html>");
    format!("{}\n", html_to_markdown(&html).trim())
}

fn unsupported_chart() -> String {
    "\n\n[unsupported chart]\n\n".to_string()
}

/// A chart as MarkItDown prints it: its title and one row per category of the
/// first plot, one column per series, values as Python prints them.
fn chart_markdown(xml: &str) -> String {
    let Ok(document) = package::parse(xml) else {
        return unsupported_chart();
    };
    let Some(chart) = document.descendants().find(|node| is(*node, "chart")) else {
        return unsupported_chart();
    };
    let Some(area) = child(chart, "plotArea") else {
        return unsupported_chart();
    };
    let plots: Vec<Node> = area
        .children()
        .filter(|node| node.is_element() && node.tag_name().name().ends_with("Chart"))
        .collect();
    let Some(first) = plots.first() else {
        return unsupported_chart();
    };

    let mut markdown = String::from("\n\n### Chart");
    if let Some(rich) = child(chart, "title")
        .and_then(|title| child(title, "tx"))
        .and_then(|text| child(text, "rich"))
    {
        markdown.push_str(&format!(": {}", text_body(rich)));
    }
    markdown.push_str("\n\n");

    let mut series: Vec<Node> = plots
        .iter()
        .flat_map(|plot| children_named(*plot, "ser"))
        .collect();
    series.sort_by_key(|ser| {
        child(*ser, "order")
            .and_then(|order| order.attribute("val"))
            .and_then(|value| value.parse::<i64>().ok())
            .unwrap_or(0)
    });

    let categories = children_named(*first, "ser")
        .first()
        .and_then(|ser| child(*ser, "cat"))
        .map(points)
        .unwrap_or_default();
    let mut rows = vec![std::iter::once("Category".to_string())
        .chain(series.iter().map(|ser| series_name(*ser)))
        .collect::<Vec<_>>()];
    let values: Vec<Vec<Option<f64>>> = series
        .iter()
        .map(|ser| {
            let points = child(*ser, "val").or_else(|| child(*ser, "yVal"));
            points
                .map(|node| {
                    let (count, found) = point_cache(node);
                    (0..count)
                        .map(|index| found.get(&index).and_then(|text| text.parse().ok()))
                        .collect()
                })
                .unwrap_or_default()
        })
        .collect();
    for (index, label) in categories.iter().enumerate() {
        let mut row = vec![label.clone()];
        for column in &values {
            row.push(match column.get(index) {
                Some(Some(value)) => py_float_repr(*value),
                _ => "None".to_string(),
            });
        }
        rows.push(row);
    }

    let lines: Vec<String> = rows
        .iter()
        .map(|row| format!("| {} |", row.join(" | ")))
        .collect();
    let separator = format!("|{}|", vec!["---"; rows[0].len()].join("|"));
    markdown.push_str(&lines[0]);
    markdown.push('\n');
    markdown.push_str(&separator);
    for line in &lines[1..] {
        markdown.push('\n');
        markdown.push_str(line);
    }
    markdown
}

fn series_name(series: Node) -> String {
    child(series, "tx")
        .and_then(|text| text.descendants().find(|node| is(*node, "v")).map(text_of))
        .unwrap_or_default()
}

/// (point count, index to text) of a `c:cat` or `c:val` cache.
fn point_cache(node: Node) -> (usize, std::collections::HashMap<usize, String>) {
    let count = node
        .descendants()
        .find(|node| is(*node, "ptCount"))
        .and_then(|count| count.attribute("val"))
        .and_then(|value| value.parse().ok())
        .unwrap_or(0);
    let found = node
        .descendants()
        .filter(|point| is(*point, "pt"))
        .filter_map(|point| {
            let index = point.attribute("idx")?.parse().ok()?;
            Some((index, child(point, "v").map(text_of).unwrap_or_default()))
        })
        .collect();
    (count, found)
}

fn points(node: Node) -> Vec<String> {
    let (count, mut found) = point_cache(node);
    (0..count)
        .map(|index| found.remove(&index).unwrap_or_default())
        .collect()
}

/// The speaker notes of a slide: the body placeholder of its notes slide.
fn notes_text(package: &mut Package, rels: &[Rel], dir: &str) -> Option<String> {
    let rel = related(rels, "notesSlide")?;
    let xml = package::entry_opt(package, &package::resolve(dir, &rel.target))?;
    let document = package::parse(&xml).ok()?;
    let tree = document.descendants().find(|node| is(*node, "spTree"))?;
    let body = shape_elements(tree)
        .into_iter()
        .find(|shape| placeholder(*shape).is_some_and(|(kind, _)| kind == "body"))?;
    Some(shape_text(body))
}
