//! Compose a reference section from the sources a run actually used
//! (`components/references.py`).
//!
//! The writer cites author-year fragments from the corpus but rarely emits a bibliography,
//! which leaves citation verification with nothing to resolve. This module builds a
//! deterministic list from the source rows the research engine already deduplicated. It
//! prefers DOI-bearing and full-text sources, removes mirror duplicates, and never touches a
//! draft that already has a reference section.
//!
//! The output is plain Markdown: one numbered line per source, with the DOI as a URL when one
//! is known.

use std::collections::BTreeSet;
use std::net::Ipv6Addr;

use serde_json::{json, Map, Value};

use super::{alnum_tokens, collapse, py_str_or_empty};
use crate::style::matches_ci;
use crate::verify::{is_space, py_strip, truthy};

pub const LONG_FORM_TYPES: &[&str] = &["report", "thesis", "paper"];
pub const DEFAULT_LIMIT: i64 = 25;

const GENERIC_TITLES: &[&str] = &[
    "article",
    "document",
    "download",
    "full text",
    "home",
    "index",
    "pdf",
    "publication",
    "research",
    "untitled",
    "view pdf",
];
const DOI_PREFIX: &str = "https://doi.org/";

/// True when the draft already has a References/Bibliography heading
/// (`^#{1,6}[ \t]*(?:\d+[.)]?[ \t]*)?(references|bibliography|works cited)[ \t]*#*[ \t]*$`,
/// case-insensitive, per line).
pub fn has_reference_section(markdown: &str) -> bool {
    markdown.split('\n').any(is_reference_heading)
}

fn is_reference_heading(line: &str) -> bool {
    let chars: Vec<char> = line.chars().collect();
    let hashes = chars.iter().take_while(|&&c| c == '#').count();
    if !(1..=6).contains(&hashes) {
        return false;
    }
    let blank = |c: char| c == ' ' || c == '\t';
    let skip_blanks = |mut at: usize| {
        while chars.get(at).is_some_and(|&c| blank(c)) {
            at += 1;
        }
        at
    };
    let mut at = skip_blanks(hashes);
    if chars.get(at).is_some_and(|&c| crate::verify::is_decimal(c)) {
        while chars.get(at).is_some_and(|&c| crate::verify::is_decimal(c)) {
            at += 1;
        }
        if matches!(chars.get(at), Some('.' | ')')) {
            at += 1;
        }
        at = skip_blanks(at);
    }
    ["references", "bibliography", "works cited"]
        .iter()
        .filter(|word| matches_ci(&chars, at, word))
        .any(|word| {
            let mut end = skip_blanks(at + word.len());
            while chars.get(end) == Some(&'#') {
                end += 1;
            }
            skip_blanks(end) == chars.len()
        })
}

/// `_clean(value)`: `" ".join(str(value or "").split())`.
fn clean(value: Option<&Value>) -> String {
    collapse(&py_str_or_empty(value))
}

/// `_title_key`: the lowercase `[a-z0-9]` runs, space separated.
fn title_key(value: &str) -> String {
    alnum_tokens(&collapse(value))
}

/// `urllib.parse.urlsplit(url)`'s netloc and path, or `None` where Python raises `ValueError`
/// (an unbalanced bracket or a bracketed host that is not an IPv6 address). The NFKC check
/// Python makes on a non-ASCII netloc is not reproduced.
fn split_netloc_path(url: &str) -> Option<(String, String)> {
    let mut rest = url.trim_start_matches(|c: char| c <= ' ');
    if let Some(i) = rest.find(':') {
        let scheme = &rest[..i];
        if scheme
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic())
            && scheme
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
        {
            rest = &rest[i + 1..];
        }
    }
    let mut netloc = "";
    if let Some(after) = rest.strip_prefix("//") {
        let end = after
            .find(|c| matches!(c, '/' | '?' | '#'))
            .unwrap_or(after.len());
        netloc = &after[..end];
        rest = &after[end..];
        let (open, close) = (netloc.contains('['), netloc.contains(']'));
        if open != close {
            return None;
        }
        if open {
            let host = netloc
                .split_once('[')?
                .1
                .split_once(']')
                .map_or("", |p| p.0);
            if !valid_bracketed_host(host) {
                return None;
            }
        }
    }
    let path = rest.split('#').next().unwrap_or("");
    let path = path.split('?').next().unwrap_or("");
    Some((netloc.to_string(), path.to_string()))
}

/// `urllib.parse._check_bracketed_host` passes: an IPvFuture literal or an IPv6 address
/// (with an optional `%scope`), but not an IPv4 address.
fn valid_bracketed_host(host: &str) -> bool {
    if let Some(future) = host.strip_prefix('v') {
        // \Av[a-fA-F0-9]+\..+\Z
        let hex = future.chars().take_while(char::is_ascii_hexdigit).count();
        let after = &future[hex..];
        return hex > 0
            && after
                .strip_prefix('.')
                .is_some_and(|tail| !tail.is_empty() && !tail.contains('\n'));
    }
    let (address, scope) = match host.split_once('%') {
        Some((address, scope)) => (address, Some(scope)),
        None => (host, None),
    };
    if scope.is_some_and(|s| s.is_empty() || s.contains('%')) {
        return false;
    }
    address.parse::<Ipv6Addr>().is_ok()
}

/// `_url_key`: host (without `www.`) and path, lowercased, so mirrors of one page compare equal.
fn url_key(value: &str) -> String {
    let raw = collapse(value);
    if raw.is_empty() {
        return String::new();
    }
    let Some((netloc, path)) = split_netloc_path(&raw) else {
        return raw.to_lowercase();
    };
    let host = netloc.to_lowercase();
    let host = host.strip_prefix("www.").unwrap_or(&host);
    format!("{host}{}", path.trim_end_matches('/')).to_lowercase()
}

fn usable(source: &Value) -> bool {
    if !source.is_object() {
        return false;
    }
    let title = clean(source.get("title"));
    if title.chars().count() < 4 || GENERIC_TITLES.contains(&title_key(&title).as_str()) {
        return false;
    }
    !clean(source.get("doi")).is_empty() || !clean(source.get("url")).is_empty()
}

fn doi(source: &Value) -> String {
    let mut value = clean(source.get("doi")).to_lowercase();
    for prefix in ["https://doi.org/", "http://doi.org/", "doi:"] {
        if let Some(rest) = value.strip_prefix(prefix) {
            value = rest.to_string();
        }
    }
    py_strip(&value).to_string()
}

fn entry(source: &Value, number: usize) -> String {
    let title = clean(source.get("title"));
    let year = clean(source.get("year"));
    let venue = clean(source.get("venue"));
    let doi = doi(source);
    let url = clean(source.get("url"));

    let mut parts = vec![format!("{number}. {}.", title.trim_end_matches('.'))];
    parts.push(if year.is_empty() {
        "(n.d.).".to_string()
    } else {
        format!("({year}).")
    });
    if !venue.is_empty() {
        parts.push(format!("{}.", venue.trim_end_matches('.')));
    }
    if !doi.is_empty() {
        parts.push(format!("{DOI_PREFIX}{doi}"));
    } else if !url.is_empty() {
        parts.push(url);
    }
    parts.join(" ")
}

/// The identity keys a source is deduplicated by.
fn source_keys(source: &Value) -> BTreeSet<String> {
    let mut keys = BTreeSet::new();
    let doi = doi(source);
    if !doi.is_empty() {
        keys.insert(format!("doi:{doi}"));
    }
    keys.insert(format!("title:{}", title_key(&clean(source.get("title")))));
    let url = url_key(&clean(source.get("url")));
    if !url.is_empty() {
        keys.insert(format!("url:{url}"));
    }
    keys
}

/// Picks the sources a reference list should carry, best-evidenced first.
///
/// Duplicates are collapsed by DOI, then normalised title, then mirror URL, so the same paper
/// reached through a publisher page, a repository and a PDF does not appear three times.
pub fn select_sources(sources: &[Value], limit: i64) -> Vec<Value> {
    let mut ordered: Vec<&Value> = sources.iter().filter(|s| usable(s)).collect();
    ordered.sort_by_key(|s| (doi(s).is_empty(), !s.get("is_pdf").is_some_and(truthy)));
    let cap = limit.max(1) as usize;

    let mut chosen = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    for source in ordered {
        let keys = source_keys(source);
        if !keys.is_disjoint(&seen) {
            continue;
        }
        seen.extend(keys);
        chosen.push(source.clone());
        if chosen.len() >= cap {
            break;
        }
    }
    chosen
}

/// Numbered reference lines, best-evidenced sources first.
pub fn build_references(sources: &[Value], limit: i64) -> Vec<String> {
    select_sources(sources, limit)
        .iter()
        .enumerate()
        .map(|(index, source)| entry(source, index + 1))
        .collect()
}

/// Adds sources the list does not carry yet, without renumbering.
///
/// A gap round can add pages after the write. The body has already cited the numbers it was
/// given, so a new source joins the end of the list rather than shifting the entries above it.
pub fn extend_references(entries: &[String], sources: &[Value], limit: i64) -> Vec<String> {
    if entries.is_empty() {
        return build_references(sources, limit);
    }
    let mut taken: BTreeSet<String> = BTreeSet::new();
    for line in entries {
        let title = line.split_once(". ").map_or("", |(_, rest)| rest);
        taken.insert(format!("title:{}", title_key(title)));
        for marker in [".pdf", "http"] {
            if let Some(at) = title.find(marker) {
                let url = title[at..]
                    .split(is_space)
                    .find(|t| !t.is_empty())
                    .unwrap_or("")
                    .trim_end_matches('.');
                taken.insert(format!("url:{}", url_key(url)));
                break;
            }
        }
    }
    let mut out = entries.to_vec();
    for source in select_sources(sources, limit) {
        let keys = source_keys(&source);
        if !keys.is_disjoint(&taken) {
            continue;
        }
        taken.extend(keys);
        out.push(entry(&source, out.len() + 1));
    }
    out
}

/// A numbered source list the writer can cite as `[12]`.
///
/// Handing the writer the numbered list it must draw from gives every inline citation a
/// referent that exists in the reference section.
pub fn citation_guide(entries: &[String]) -> String {
    entries
        .iter()
        .map(|line| {
            let (number, rest) = line.split_once(". ").unwrap_or((line, ""));
            format!("[{number}] {rest}")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Appends a References section when the genre expects one.
///
/// Returns the possibly extended Markdown and a small report. A non-long-form type, an
/// existing reference heading, or an empty source list leaves the text unchanged. `entries`
/// is the list the writer was already handed, so the numbers it cited are the numbers that end
/// up here; without it the list is built from `sources`.
pub fn append_references(
    markdown: &str,
    sources: &[Value],
    document_type: &str,
    limit: i64,
    entries: Option<&[String]>,
) -> (String, Value) {
    let key = py_strip(document_type).to_lowercase().replace('-', "_");
    let mut report = Map::new();
    report.insert("document_type".into(), json!(key));
    report.insert("appended".into(), json!(0));
    report.insert("source_count".into(), json!(sources.len()));
    report.insert("reason".into(), json!(""));
    let mut unchanged = |reason: &str| {
        report.insert("reason".into(), json!(reason));
        (markdown.to_string(), Value::Object(report.clone()))
    };
    if !LONG_FORM_TYPES.contains(&key.as_str()) {
        return unchanged("not_long_form");
    }
    if has_reference_section(markdown) {
        return unchanged("already_present");
    }

    let entries: Vec<String> = match entries {
        Some(given) => given.to_vec(),
        None => build_references(sources, limit),
    };
    if entries.is_empty() {
        return unchanged("no_usable_sources");
    }

    let body = markdown.trim_end_matches(is_space);
    let mut out = if body.is_empty() {
        "# References\n\n".to_string()
    } else {
        format!("{body}\n\n# References\n\n")
    };
    out.push_str(&entries.join("\n"));
    out.push('\n');
    report.insert("appended".into(), json!(entries.len()));
    report.insert(
        "dois".into(),
        json!(entries.iter().filter(|l| l.contains(DOI_PREFIX)).count()),
    );
    (out, Value::Object(report))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::prose::parity::{assert_same, cases};

    fn sources(value: &Value) -> Vec<Value> {
        value.as_array().expect("sources").clone()
    }

    fn strings(value: &Value) -> Vec<String> {
        value
            .as_array()
            .expect("strings")
            .iter()
            .map(|v| v.as_str().expect("string").to_string())
            .collect()
    }

    #[test]
    fn has_reference_section_matches_python() {
        let all = cases("references", "has_reference_section");
        assert!(all.len() >= 30);
        for case in all {
            let text = case["args"][0].as_str().unwrap();
            assert_eq!(
                has_reference_section(text),
                case["out"].as_bool().unwrap(),
                "{text:?}"
            );
        }
    }

    #[test]
    fn keys_match_python() {
        let titles = cases("references", "_title_key");
        let urls = cases("references", "_url_key");
        assert!(titles.len() >= 10 && urls.len() >= 40);
        for case in titles {
            let text = case["args"][0].as_str().unwrap();
            assert_eq!(title_key(text), case["out"].as_str().unwrap(), "{text:?}");
        }
        for case in urls {
            let text = case["args"][0].as_str().unwrap();
            assert_eq!(url_key(text), case["out"].as_str().unwrap(), "{text:?}");
        }
    }

    #[test]
    fn source_fields_match_python() {
        let all = cases("references", "_source");
        assert!(all.len() >= 20);
        for case in all {
            let source = &case["args"][0];
            let want = &case["out"];
            assert_eq!(
                usable(source),
                want["usable"].as_bool().unwrap(),
                "{source}"
            );
            assert_eq!(doi(source), want["doi"].as_str().unwrap(), "{source}");
            assert_eq!(
                entry(source, 7),
                want["entry"].as_str().unwrap(),
                "{source}"
            );
            let keys: Vec<String> = source_keys(source).into_iter().collect();
            assert_same(&source.to_string(), &json!(keys), &want["keys"]);
        }
    }

    #[test]
    fn select_and_build_match_python() {
        let all = cases("references", "build_references");
        assert!(all.len() >= 15);
        for case in all {
            let args = case["args"].as_array().unwrap();
            let list = sources(&args[0]);
            let limit = args[1].as_i64().unwrap();
            assert_same(
                "select_sources",
                &Value::Array(select_sources(&list, limit)),
                &case["out"]["selected"],
            );
            assert_same(
                "build_references",
                &json!(build_references(&list, limit)),
                &case["out"]["entries"],
            );
        }
    }

    #[test]
    fn extend_references_and_citation_guide_match_python() {
        let all = cases("references", "extend_references");
        assert!(all.len() >= 10);
        for case in all {
            let args = case["args"].as_array().unwrap();
            let entries = strings(&args[0]);
            let got = extend_references(&entries, &sources(&args[1]), args[2].as_i64().unwrap());
            assert_same("extend_references", &json!(got), &case["out"]["entries"]);
            assert_eq!(
                citation_guide(&got),
                case["out"]["guide"].as_str().unwrap(),
                "citation_guide"
            );
        }
    }

    #[test]
    fn append_references_matches_python() {
        let all = cases("references", "append_references");
        assert!(all.len() >= 25);
        for case in all {
            let args = case["args"].as_array().unwrap();
            let given = (!args[4].is_null()).then(|| strings(&args[4]));
            let (text, report) = append_references(
                args[0].as_str().unwrap(),
                &sources(&args[1]),
                args[2].as_str().unwrap(),
                args[3].as_i64().unwrap(),
                given.as_deref(),
            );
            assert_eq!(text, case["out"]["text"].as_str().unwrap(), "{args:?}");
            assert_same("report", &report, &case["out"]["report"]);
        }
    }
}
