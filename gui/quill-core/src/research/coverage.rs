//! Corpus-coverage maths for the gap-research loop (`utilis/coverage.py`).
//!
//! Which of a section's terms is the corpus unable to support? Plain token
//! overlap answers that wrong (placeholder sections scored as well covered as
//! written ones), so a term is judged by how many *pages* carry it: a term in
//! nearly every page says nothing about what to search for next. Nothing here
//! predicts a section's failure; it only chooses what to search for.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use super::text::{content_tokens, re};
use crate::verify::py_strip;

/// A term carried by this fraction of pages or more is ubiquitous.
pub const UBIQUITY_FRACTION: f64 = 0.5;
/// The shortest token worth searching for.
pub const MIN_TERM_LEN: usize = 4;

/// Planner framing vocabulary: words of a section's claim that are about the
/// task, not the subject, so their absence from a corpus means nothing.
const FRAME_TERMS: &[&str] = &[
    "about",
    "across",
    "after",
    "also",
    "among",
    "analysed",
    "analyze",
    "analyzed",
    "appears",
    "apply",
    "approach",
    "argue",
    "argument",
    "assessment",
    "assess",
    "beyond",
    "chapter",
    "claim",
    "claims",
    "clear",
    "compare",
    "compared",
    "consider",
    "considered",
    "context",
    "contribute",
    "data",
    "define",
    "defined",
    "definition",
    "describe",
    "described",
    "detail",
    "details",
    "determine",
    "develop",
    "discuss",
    "discussed",
    "document",
    "effect",
    "effects",
    "enough",
    "establish",
    "established",
    "evaluate",
    "evaluated",
    "evidence",
    "exam",
    "examine",
    "examined",
    "explain",
    "explained",
    "explore",
    "explored",
    "factor",
    "factors",
    "focus",
    "focused",
    "framework",
    "further",
    "general",
    "given",
    "highlight",
    "identify",
    "identified",
    "impact",
    "implication",
    "implications",
    "importance",
    "important",
    "include",
    "including",
    "indicate",
    "indicated",
    "individual",
    "influence",
    "interpret",
    "issue",
    "issues",
    "key",
    "known",
    "level",
    "main",
    "matter",
    "meaning",
    "means",
    "mention",
    "method",
    "multiple",
    "narrative",
    "necessary",
    "need",
    "objective",
    "obtained",
    "occur",
    "occurred",
    "outline",
    "outlined",
    "overview",
    "particular",
    "particularly",
    "part",
    "perspective",
    "point",
    "possible",
    "potential",
    "present",
    "presented",
    "preliminary",
    "primary",
    "principal",
    "problem",
    "process",
    "provide",
    "provided",
    "provides",
    "purpose",
    "question",
    "questions",
    "range",
    "record",
    "recorded",
    "regard",
    "relate",
    "related",
    "relationship",
    "requires",
    "research",
    "result",
    "results",
    "review",
    "role",
    "scope",
    "section",
    "sections",
    "sense",
    "series",
    "show",
    "shows",
    "shown",
    "significant",
    "significance",
    "similar",
    "situation",
    "specific",
    "specifically",
    "state",
    "states",
    "stated",
    "structure",
    "study",
    "subject",
    "such",
    "support",
    "supported",
    "term",
    "terms",
    "topic",
    "topics",
    "type",
    "types",
    "understanding",
    "used",
    "uses",
    "using",
    "various",
    "view",
    "whether",
    "within",
    "work",
    "would",
];

/// `gap_research_enabled`: default on; `QUILL_GAP_RESEARCH=0` (or no, off, ...) turns it off.
pub fn gap_research_enabled() -> bool {
    enabled_of(std::env::var("QUILL_GAP_RESEARCH").ok().as_deref())
}

pub(super) fn enabled_of(raw: Option<&str>) -> bool {
    !matches!(
        raw.unwrap_or("1").trim().to_lowercase().as_str(),
        "0" | "false" | "no" | "off" | "disabled" | "none"
    )
}

/// `_budget`: an int env value clamped to `1..=hard_max`; garbage keeps the default.
pub(super) fn budget_of(raw: Option<&str>, default: i64, hard_max: i64) -> i64 {
    let value = raw
        .and_then(|raw| raw.trim().parse::<i64>().ok())
        .unwrap_or(default);
    value.min(hard_max).max(1)
}

fn budget(name: &str, default: i64, hard_max: i64) -> usize {
    budget_of(std::env::var(name).ok().as_deref(), default, hard_max) as usize
}

/// Hard cap on queries issued by one targeted research round.
pub fn gap_research_queries_budget() -> usize {
    budget("QUILL_GAP_RESEARCH_QUERIES", 4, 5)
}

/// Hard cap on pages a single targeted research round may add.
pub fn gap_research_pages_budget() -> usize {
    budget("QUILL_GAP_RESEARCH_PAGES", 10, 12)
}

/// Hard cap on sections a single gap round may re-write.
pub fn gap_research_sections_budget() -> usize {
    budget("QUILL_GAP_RESEARCH_SECTIONS", 5, 8)
}

/// How many batches of failed sections may be repaired in one run.
pub fn gap_research_rounds() -> usize {
    budget("QUILL_GAP_RESEARCH_ROUNDS", 2, 3)
}

/// `page_blocks`: a research corpus split into its per-page blocks.
pub fn page_blocks(corpus: &str) -> Vec<String> {
    re!(r"\n(?:\s|[\x1c-\x1f])*\n")
        .split(corpus)
        .map(py_strip)
        .filter(|block| !block.is_empty())
        .map(str::to_string)
        .collect()
}

/// `document_frequency`: how many blocks each token appears in.
pub fn document_frequency(
    blocks: &[String],
    tokenize: fn(&str) -> BTreeSet<String>,
) -> BTreeMap<String, usize> {
    let mut counts = BTreeMap::new();
    for block in blocks {
        for token in tokenize(block) {
            *counts.entry(token).or_insert(0) += 1;
        }
    }
    counts
}

/// `_stem_key`: the first 6 characters of the token with one plural or gerund
/// suffix removed. Crude on purpose: a wrong merge costs one skipped query.
fn stem_key(token: &str) -> String {
    const SUFFIXES: &[&str] = &["ings", "ing", "ments", "ment", "ness", "ed", "es", "s"];
    let length = token.chars().count();
    let mut stem = token.to_string();
    for suffix in SUFFIXES {
        if token.ends_with(suffix) && length - suffix.len() >= 4 {
            stem = token.chars().take(length - suffix.len()).collect();
            break;
        }
    }
    stem.chars().take(6).collect()
}

/// `ranked_missing_terms`: distinctive terms of `section_text` that `blocks`
/// cannot support, rarest first, then longest, then alphabetical.
///
/// Empty when the corpus is empty, when every term is ubiquitous, or when
/// every distinctive term is planner framing.
pub fn ranked_missing_terms(
    section_text: &str,
    blocks: &[String],
    tokenize: Option<fn(&str) -> BTreeSet<String>>,
    ubiquitous_fraction: f64,
    min_len: usize,
    limit: Option<usize>,
) -> Vec<String> {
    if blocks.is_empty() {
        return Vec::new();
    }
    let tokenize = tokenize.unwrap_or(plain_tokens);
    // A ceiling, not rounding: "in half the pages" includes half (2 of 5).
    let ubiquitous_at = ((blocks.len() as f64 * ubiquitous_fraction).ceil() as usize).max(1);
    let frequencies = document_frequency(blocks, tokenize);
    // A term is carried if any token sharing its stem is.
    let mut carried_by_stem: HashMap<String, usize> = HashMap::new();
    for (token, pages) in &frequencies {
        let slot = carried_by_stem.entry(stem_key(token)).or_insert(0);
        *slot = (*slot).max(*pages);
    }
    let mut seen = BTreeSet::new();
    let mut missing: Vec<(usize, i64, String)> = Vec::new();
    for token in tokenize(section_text) {
        if token.chars().count() < min_len || !seen.insert(token.clone()) {
            continue;
        }
        if FRAME_TERMS.contains(&token.as_str()) {
            continue;
        }
        let pages = frequencies
            .get(&token)
            .copied()
            .unwrap_or(0)
            .max(carried_by_stem.get(&stem_key(&token)).copied().unwrap_or(0));
        if pages >= ubiquitous_at {
            continue;
        }
        missing.push((pages, -(token.chars().count() as i64), token));
    }
    missing.sort();
    let terms = missing.into_iter().map(|(_, _, token)| token);
    match limit {
        Some(limit) if limit > 0 => terms.take(limit).collect(),
        _ => terms.collect(),
    }
}

/// `coverage.content_tokens`: lowercase alphanumeric tokens of three or more characters.
fn plain_tokens(text: &str) -> BTreeSet<String> {
    re!(r"[a-z0-9]{3,}")
        .find_iter(&text.to_lowercase())
        .map(|m| m.as_str().to_string())
        .collect()
}

/// `ResearchEngine.missing_terms`: section terms this corpus cannot support,
/// tokenised the way the planner and the hit filter tokenise.
pub fn missing_terms(section_text: &str, corpus: &str, limit: Option<usize>) -> Vec<String> {
    ranked_missing_terms(
        section_text,
        &page_blocks(corpus),
        Some(content_tokens),
        UBIQUITY_FRACTION,
        MIN_TERM_LEN,
        limit,
    )
}

/// `ResearchEngine.coverage`: which topic terms the corpus actually supports.
pub fn coverage(corpus: &str, claim_terms: &[String]) -> serde_json::Value {
    let lowered = corpus.to_lowercase();
    let blob = format!(" {} ", re!(r"[^a-z0-9]+").replace_all(&lowered, " "));
    let mut terms: Vec<&String> = Vec::new();
    for term in claim_terms {
        if term.chars().count() > 3 && !terms.contains(&term) {
            terms.push(term);
        }
    }
    terms.truncate(24);
    let (present, missing): (Vec<&String>, Vec<&String>) = terms
        .iter()
        .partition(|term| blob.contains(&format!(" {} ", term.to_lowercase())));
    serde_json::json!({
        "terms": terms.len(),
        "present": present.len(),
        "missing": missing,
        "ratio": if terms.is_empty() { 1.0 } else { super::text::round3(present.len() as f64 / terms.len() as f64) },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_split_on_blank_lines() {
        assert_eq!(
            page_blocks("[A] one\ntext\n\n\n[B] two\n  \nrest\n\n"),
            ["[A] one\ntext", "[B] two", "rest"]
        );
    }

    #[test]
    fn stems_merge_plurals() {
        assert_eq!(stem_key("students"), stem_key("student"));
        assert_eq!(stem_key("engagement"), "engage");
        assert_eq!(stem_key("is"), "is");
    }

    #[test]
    fn budgets_are_clamped_down_only() {
        assert_eq!(budget_of(None, 4, 5), 4);
        assert_eq!(budget_of(Some("9"), 4, 5), 5);
        assert_eq!(budget_of(Some("junk"), 4, 5), 4);
    }
}
