//! EPUB to Markdown, as MarkItDown does it: a block of `**Key:** value`
//! metadata lines, then each spine document in reading order through the HTML
//! converter, separated by blank lines.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use roxmltree::Document;

use super::package::{self, is, percent_decode, text_of};
use super::{failed, html_to_markdown};

const DUBLIN_CORE: &str = "http://purl.org/dc/elements/1.1/";

pub(super) fn to_markdown(path: &Path) -> Result<String, String> {
    let mut package = package::open(path)?;
    let not_a_book = |error: String| failed(format!("not an EPUB: {error}"));
    let container = package::entry(&mut package, "META-INF/container.xml").map_err(not_a_book)?;
    let container = package::parse(&container).map_err(failed)?;
    let opf_path = container
        .descendants()
        .find(|node| is(*node, "rootfile"))
        .and_then(|node| node.attribute("full-path"))
        .ok_or_else(|| failed("not an EPUB: the container names no package document"))?
        .to_string();
    let opf_xml = package::entry(&mut package, &opf_path).map_err(failed)?;
    let opf = package::parse(&opf_xml).map_err(failed)?;

    let manifest: HashMap<&str, &str> = opf
        .descendants()
        .filter(|node| is(*node, "item"))
        .filter_map(|node| Some((node.attribute("id")?, node.attribute("href")?)))
        .collect();
    let base = package::parent_dir(&opf_path).to_string();
    let names: HashSet<String> = package.file_names().map(str::to_string).collect();

    let mut parts = vec![metadata(&opf)];
    for idref in opf
        .descendants()
        .filter(|node| is(*node, "itemref"))
        .filter_map(|node| node.attribute("idref"))
    {
        let Some(href) = manifest.get(idref) else {
            continue;
        };
        let file = spine_file(href, &base, &names);
        if !names.contains(&file) {
            continue;
        }
        let html = package::entry(&mut package, &file).map_err(failed)?;
        parts.push(html_to_markdown(&html).trim().to_string());
    }
    Ok(package::normalise(&parts.join("\n\n"), true))
}

/// The package entry a manifest href names: hrefs are percent-encoded URI
/// references relative to the package document, entry names are not.
fn spine_file(href: &str, base: &str, names: &HashSet<String>) -> String {
    let candidates = [percent_decode(href), href.to_string()];
    let resolved: Vec<String> = candidates
        .iter()
        .map(|candidate| package::resolve(base, candidate))
        .collect();
    resolved
        .iter()
        .find(|candidate| names.contains(*candidate))
        .unwrap_or(&resolved[0])
        .clone()
}

/// `**Title:** ...` lines for the Dublin Core fields MarkItDown reports.
fn metadata(opf: &Document) -> String {
    let texts = |name: &str| -> Vec<String> {
        opf.descendants()
            .filter(|node| is(*node, name) && node.tag_name().namespace() == Some(DUBLIN_CORE))
            .map(|node| text_of(node).trim().to_string())
            .filter(|text| !text.is_empty())
            .collect()
    };
    let fields = [
        ("Title", "title"),
        ("Authors", "creator"),
        ("Language", "language"),
        ("Publisher", "publisher"),
        ("Date", "date"),
        ("Description", "description"),
        ("Identifier", "identifier"),
    ];
    fields
        .iter()
        .filter_map(|(label, name)| {
            let found = texts(name);
            let value = if *label == "Authors" {
                found.join(", ")
            } else {
                found.into_iter().next().unwrap_or_default()
            };
            (!value.is_empty()).then(|| format!("**{label}:** {value}"))
        })
        .collect::<Vec<_>>()
        .join("\n")
}
