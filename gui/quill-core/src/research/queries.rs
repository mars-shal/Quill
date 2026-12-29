//! Building search queries without a model: anchoring on the resolved entity,
//! structural coverage, dorks for documents, the PDF rescue lane and the gap
//! round. The same inputs always give the same queries, so two runs of one
//! document stay comparable, and the count, length and terms in them are fixed
//! by the caller rather than by whatever a model returns.

use std::collections::HashSet;

use super::entity::is_proper_name;
use super::text::{flat, head, is_word, re};
use super::types::{Page, SearchHit};
use crate::verify::{py_strip, words};

/// Terms one gap query joins (`GAP_TERMS_PER_QUERY`).
pub(crate) const GAP_TERMS_PER_QUERY: usize = 3;
const GAP_TERM_MAX_CHARS: usize = 40;
pub(crate) const GAP_QUERY_MAX_CHARS: usize = 200;

/// Facets an academic treatment is expected to cover. A model plan can still
/// return four variations of the opening query; this deterministic pass
/// notices a missing facet in the corpus and buys one anchored query for it.
const COVERAGE_FACETS: &[(&str, &[&str], &str)] = &[
    (
        "background",
        &[
            "history",
            "historical",
            "origin",
            "origins",
            "background",
            "context",
            "founded",
            "built",
            "established",
        ],
        "history background context",
    ),
    (
        "mechanism",
        &[
            "mechanism",
            "work",
            "works",
            "working",
            "process",
            "method",
            "how",
        ],
        "process mechanism method",
    ),
    (
        "evidence",
        &[
            "evidence",
            "data",
            "study",
            "studies",
            "research",
            "statistics",
            "measurement",
            "results",
        ],
        "evidence data studies analysis",
    ),
    (
        "critique",
        &[
            "criticism",
            "critique",
            "limitation",
            "limitations",
            "debate",
            "controversy",
            "risk",
            "risks",
            "challenge",
        ],
        "criticism limitations debate",
    ),
    (
        "recent",
        &["recent", "current", "modern", "today", "latest", "future"],
        "recent developments",
    ),
];

/// `_usable_query`: whether a plan query is a real search string rather than
/// template text echoed from the planner's JSON shape.
pub(crate) fn usable_query(query: &str) -> bool {
    let text = py_strip(query);
    !text.is_empty()
        && !re!(r"(?i)<[^<>]+>|\bunified\s+or\s+extracted\s+concept\b|\bextracted\s+concept\b")
            .is_match(text)
}

/// `_anchor`: ensures a query names the resolved entity.
///
/// Bare topical words drift to the wrong entity. But anchoring only makes sense
/// when the entity is a NAME: a fallback returns the concept itself, and pasting
/// that clause onto every query dilutes it.
pub(crate) fn anchor(query: &str, entity: &str) -> String {
    let query = py_strip(query);
    if entity.is_empty() {
        return query.to_string();
    }
    let entity = py_strip(entity);
    if !is_proper_name(entity) || query.to_lowercase().contains(&entity.to_lowercase()) {
        return query.to_string();
    }
    // Avoid duplicating generic words already leading the query.
    let lead = words(query).next().unwrap_or_default().to_lowercase();
    if !lead.is_empty() && entity.to_lowercase().contains(&lead) {
        return query.to_string();
    }
    py_strip(&format!("{query} {entity}")).to_string()
}

/// `_coverage_queries`: anchored queries for facets the corpus does not yet mention.
///
/// Reads the corpus only, so it cannot itself invent a subject. `recent` is
/// added only when the request is about the present: a 1968 demolition asked
/// for "recent developments" is exactly the drift the entity anchor exists to prevent.
pub(crate) fn coverage_queries(
    concept: &str,
    pages: &[Page],
    prompt: &str,
    last_entity: &str,
    limit: usize,
) -> Vec<String> {
    let text = pages
        .iter()
        .map(|page| format!("{} {} {}", page.title, page.snippet, page.text))
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    // `\bword\b` for a plain word is "a whole \w+ run equals the word".
    let present: HashSet<&str> = text
        .split(|c: char| !is_word(c))
        .filter(|run| !run.is_empty())
        .collect();
    let wants_recent = re!(r"(?i)\b(?:recent|current|modern|today|latest|future|20\d{2})\b")
        .is_match(&format!("{concept} {prompt}"));
    let mut queries: Vec<String> = Vec::new();
    for (name, keywords, phrase) in COVERAGE_FACETS {
        if *name == "recent" && !wants_recent {
            continue;
        }
        if keywords.iter().any(|word| present.contains(word)) {
            continue;
        }
        let query = anchor(&format!("{concept} {phrase}"), last_entity);
        let query = py_strip(&head(&query, GAP_QUERY_MAX_CHARS)).to_string();
        if !query.is_empty()
            && !queries
                .iter()
                .any(|q| q.to_lowercase() == query.to_lowercase())
        {
            queries.push(query);
        }
        if queries.len() >= limit {
            break;
        }
    }
    queries
}

/// A planner query with its search operators and quoting taken out, so a dork
/// lane can add its own (`filetype:pdf filetype:pdf` narrows an engine to nothing).
fn plain_base(raw: &str) -> String {
    let stripped =
        re!(r"(?i)\b(?:filetype|site|intitle|inurl|allintext|related):\S+").replace_all(raw, " ");
    let unquoted = re!(r#"["()\[\]]"#).replace_all(&stripped, " ");
    flat(&unquoted)
}

/// `_dork_queries`: capped `filetype:pdf` variants of the plan's best queries.
pub(crate) fn dork_queries(
    queries: &[String],
    concept: &str,
    enabled: bool,
    cap: usize,
) -> Vec<String> {
    if !enabled || cap == 0 {
        return Vec::new();
    }
    let mut bases: Vec<String> = Vec::new();
    for raw in queries.iter().map(String::as_str).chain([concept]) {
        let base = plain_base(raw);
        if base.chars().count() < 8
            || bases
                .iter()
                .any(|b| b.to_lowercase() == base.to_lowercase())
        {
            continue;
        }
        bases.push(head(&base, 120));
        if bases.len() >= cap {
            break;
        }
    }
    bases
        .iter()
        .take(cap)
        .map(|base| format!("{base} filetype:pdf"))
        .collect()
}

/// `_pdf_rescue_queries`: `filetype:pdf` queries for one rescue attempt.
///
/// The bases are the queries that already worked (the plan's own anchored
/// strategies and the resolved entity), not the distilled concept sentence: a
/// paragraph with `filetype:pdf` appended matches nothing.
pub(crate) fn pdf_rescue_queries(
    plan_queries: &[String],
    last_entity: &str,
    concept: &str,
    attempt: usize,
) -> Vec<String> {
    let mut bases: Vec<String> = Vec::new();
    for raw in plan_queries.iter().map(String::as_str).chain([last_entity]) {
        let base = plain_base(raw);
        if base.chars().count() < 8
            || bases
                .iter()
                .any(|b| b.to_lowercase() == base.to_lowercase())
        {
            continue;
        }
        bases.push(head(&base, 90));
        if bases.len() >= 3 {
            break;
        }
    }
    if bases.is_empty() {
        let base = plain_base(concept);
        if base.chars().count() < 8 {
            return Vec::new();
        }
        bases.push(head(&base, 90));
    }
    const QUALIFIERS: [&str; 5] = ["review", "study", "report", "assessment", "journal article"];
    let qualifier = QUALIFIERS[attempt % QUALIFIERS.len()];
    let mut queries: Vec<String> = bases
        .iter()
        .map(|base| format!("{base} {qualifier} filetype:pdf"))
        .collect();
    // A second round asks for the plain document: "green roofs report
    // filetype:pdf" and "green roofs filetype:pdf" return different documents.
    if attempt >= QUALIFIERS.len() {
        queries.push(format!("{} filetype:pdf", bases[0]));
    }
    queries
}

/// `_ranked_terms`: de-duplicated, trimmed and bounded terms, in their order.
/// The order carries the rarity ranking the caller computed.
pub(crate) fn ranked_terms(terms: &[String]) -> Vec<String> {
    let mut ranked: Vec<String> = Vec::new();
    for term in terms {
        let clean = head(&flat(term), GAP_TERM_MAX_CHARS);
        if !clean.is_empty()
            && !ranked
                .iter()
                .any(|t| t.to_lowercase() == clean.to_lowercase())
        {
            ranked.push(clean);
        }
    }
    ranked
}

/// `gap_queries`: ranked missing terms as at most `limit` anchored queries.
///
/// Built directly rather than asked of a model: it costs no call, two runs of
/// one document produce the same queries, and the count and length are fixed.
pub(crate) fn gap_queries(
    terms: &[String],
    entity: &str,
    limit: usize,
    per_query: Option<usize>,
) -> Vec<String> {
    let ranked = ranked_terms(terms);
    if ranked.is_empty() || limit == 0 {
        return Vec::new();
    }
    let per = per_query.filter(|n| *n > 0).unwrap_or(GAP_TERMS_PER_QUERY);
    // The tail beyond limit*per is dropped, not queued: there is one round.
    // Empty chunks go BEFORE anchoring, which would turn "" into the bare entity.
    ranked
        .chunks(per)
        .take(limit)
        .map(|chunk| anchor(&chunk.join(" "), entity))
        .map(|query| py_strip(&head(&query, GAP_QUERY_MAX_CHARS)).to_string())
        .filter(|query| !query.is_empty())
        .collect()
}

/// `_looks_like_document`: whether a hit points at a document rather than a page.
///
/// A backend that ignores `filetype:pdf` answers a PDF query with web pages;
/// fetching those spends the document budget on the wrong thing.
pub(crate) fn looks_like_document(hit: &SearchHit) -> bool {
    let url = hit.url.to_lowercase();
    if url.ends_with(".pdf") || url.contains(".pdf?") || url.contains(".pdf#") {
        return true;
    }
    let blob = format!(
        "{} {}",
        hit.title.to_lowercase(),
        hit.snippet.to_lowercase()
    );
    [
        ".pdf",
        "pdf",
        "report",
        "compendium",
        "guidance",
        "handbook",
        "white paper",
        "journal article",
        "study",
    ]
    .iter()
    .any(|marker| blob.contains(marker))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn anchoring_names_only_a_real_name() {
        assert_eq!(
            anchor("history of the arena", "Stadio dei Marmi"),
            "history of the arena Stadio dei Marmi"
        );
        assert_eq!(
            anchor("Stadio dei Marmi history", "Stadio dei Marmi"),
            "Stadio dei Marmi history"
        );
        // A restated sentence is dropped, not pasted onto the query.
        assert_eq!(
            anchor("history", "The demolition of the stadium in Rome today"),
            "history"
        );
        assert_eq!(anchor(" history ", ""), "history");
    }

    #[test]
    fn template_text_is_not_a_query() {
        assert!(usable_query("Colosseum seating capacity"));
        assert!(!usable_query(
            "<key milestone event> Unified or Extracted Concept:"
        ));
        assert!(!usable_query("   "));
    }

    #[test]
    fn gap_queries_chunk_terms_and_stay_bounded() {
        let terms: Vec<String> = ["alpha", "beta", "gamma", "delta", "epsilon", "zeta", "eta"]
            .iter()
            .map(|t| t.to_string())
            .collect();
        let queries = gap_queries(&terms, "Stadio dei Marmi", 2, None);
        assert_eq!(
            queries,
            [
                "alpha beta gamma Stadio dei Marmi",
                "delta epsilon zeta Stadio dei Marmi"
            ]
        );
        assert!(gap_queries(&[], "x", 3, None).is_empty());
    }
}
