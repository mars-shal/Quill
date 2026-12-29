//! Telling the subject of a run from search junk.
//!
//! "Stadio delle Alpi" once returned download pages for a video-call program,
//! and a substring test "confirmed" "Stadio del Sole" against an AS Roma page
//! because "stadio" appeared inside "Stadio Olimpico". Matching here is
//! word-bounded and needs the full name or several *distinctive* tokens, never
//! a generic one.

use std::collections::BTreeSet;

use serde_json::{json, Value};

use super::text::{casefold, content_tokens, flat, is_word, re};
use super::types::SearchHit;
use crate::verify::{py_strip, words};

/// Longest name a query may be anchored on (`_MAX_ANCHOR_WORDS`).
const MAX_ANCHOR_WORDS: usize = 5;

/// Title fragments that are not entities: "How to Write a Report" is a page, not a subject.
const GENERIC_ENTITY_WORDS: &[&str] = &[
    "how",
    "what",
    "why",
    "when",
    "where",
    "who",
    "which",
    "the",
    "a",
    "an",
    "this",
    "that",
    "these",
    "those",
    "write",
    "writing",
    "read",
    "reading",
    "guide",
    "handbook",
    "report",
    "reports",
    "paper",
    "papers",
    "pdf",
    "download",
    "best",
    "top",
    "free",
    "complete",
    "ultimate",
    "introduction",
    "overview",
    "summary",
    "examples",
    "template",
    "tips",
];

/// `_entity_tokens`: the distinctive words of a name.
pub(crate) fn entity_tokens(entity: &str) -> Vec<String> {
    const STOP: &[&str] = &[
        "the",
        "of",
        "and",
        "stadium",
        "amphitheatre",
        "amphitheater",
        "arena",
        "park",
        "national",
        "site",
        "official",
        "rome",
        "roma",
        "di",
        "dei",
        "della",
        "delle",
    ];
    re!(r"[A-Za-z][A-Za-z\-']{2,}")
        .find_iter(entity)
        .map(|m| m.as_str().to_lowercase())
        .filter(|token| !STOP.contains(&token.as_str()))
        .collect()
}

/// Whether `\b<token>\b` matches in `haystack` (both sides are Unicode word boundaries).
fn has_bounded(haystack: &str, token: &str) -> bool {
    let boundary = |before: Option<char>, after: Option<char>| {
        before.is_some_and(is_word) != after.is_some_and(is_word)
    };
    let first = token.chars().next();
    let last = token.chars().next_back();
    let mut from = 0;
    while let Some(at) = haystack[from..].find(token) {
        let start = from + at;
        let end = start + token.len();
        if boundary(haystack[..start].chars().next_back(), first)
            && boundary(last, haystack[end..].chars().next())
        {
            return true;
        }
        from = start + haystack[start..].chars().next().map_or(1, char::len_utf8);
    }
    false
}

/// Letters, digits and single spaces of a lowercased text.
fn normalised(text: &str) -> String {
    let kept = re!(r"[^a-z0-9 ]+")
        .replace_all(&text.to_lowercase(), "")
        .to_string();
    py_strip(&re!(r"\s+").replace_all(&kept, " ")).to_string()
}

/// `_entity_confirmed`: true only when results actually name the entity.
///
/// A single-token name must match as that token; multi-token names need at
/// least half their distinctive tokens present.
pub(crate) fn entity_confirmed(entity: &str, hits: &[SearchHit]) -> bool {
    let tokens = entity_tokens(entity);
    if tokens.is_empty() {
        return false;
    }
    let full = normalised(entity);
    for hit in hits {
        let blob = format!("{} {}", hit.title, hit.snippet).to_lowercase();
        if !full.is_empty() && normalised(&blob).contains(&full) {
            return true;
        }
        let present = tokens.iter().filter(|t| has_bounded(&blob, t)).count();
        if tokens.len() == 1 && present > 0 {
            return true;
        }
        if tokens.len() > 1 && present >= 2.max(tokens.len().div_ceil(2)) {
            return true;
        }
    }
    false
}

/// `_is_proper_name`: a name, not a restated clause of prose.
pub(crate) fn is_proper_name(entity: &str) -> bool {
    (1..=MAX_ANCHOR_WORDS).contains(&words(entity).count())
}

/// `_shares_subject`: whether a title-derived phrase shares a content word with
/// the request. A phrase that shares none is not an answer to the question,
/// whatever its capital letters say.
pub(crate) fn shares_subject(phrase: &str, texts: &[&str]) -> bool {
    let wanted = content_tokens(phrase);
    !wanted.is_empty()
        && texts
            .iter()
            .any(|text| !content_tokens(text).is_disjoint(&wanted))
}

/// `_usable_entity`: whether a title-derived phrase can stand in as a subject.
pub(crate) fn usable_entity(text: &str) -> bool {
    let found: Vec<&str> = re!(r"[A-Za-z][A-Za-z'\x{2019}-]*")
        .find_iter(text)
        .map(|m| m.as_str())
        .collect();
    if found.len() < 2 || found.join(" ").chars().count() > 60 {
        return false;
    }
    let generic = |word: &str| GENERIC_ENTITY_WORDS.contains(&word.to_lowercase().as_str());
    if generic(found[0]) {
        return false;
    }
    let content: Vec<&&str> = found.iter().filter(|word| !generic(word)).collect();
    content.len() >= 2
        && content
            .iter()
            .any(|word| word.chars().next().is_some_and(char::is_uppercase))
}

/// `_entity_in_text`: whether `entity` occurs in `text` as a standalone phrase.
pub(crate) fn entity_in_text(entity: &str, text: &str) -> bool {
    let needle: Vec<char> = casefold(&flat(entity)).chars().collect();
    let hay: Vec<char> = casefold(&flat(text)).chars().collect();
    if needle.is_empty() || hay.is_empty() || needle.len() > hay.len() {
        return false;
    }
    (0..=hay.len() - needle.len()).any(|start| {
        let end = start + needle.len();
        hay[start..end] == needle[..]
            && !start
                .checked_sub(1)
                .is_some_and(|b| hay[b].is_alphanumeric())
            && !hay.get(end).is_some_and(|c| c.is_alphanumeric())
    })
}

/// `_prompt_comparison`: an anchor compared against both texts it could have
/// come from, the user's prompt and the distilled concept.
pub(crate) fn prompt_comparison(entity: &str, concept: &str, prompt: &str) -> Value {
    let in_prompt = entity_in_text(entity, prompt);
    let in_concept = entity_in_text(entity, concept);
    let verdict = if prompt.trim().is_empty() {
        // An empty prompt means no comparison ran, which is not a match.
        "no-prompt (no user prompt supplied - the prompt comparison was NOT performed, which is not the same as a match)"
    } else if in_prompt {
        "in-prompt (entity occurs in the user's own prompt words)"
    } else if in_concept {
        "in-concept-only (entity is NOT in the user's prompt; it survived only in the distilled concept)"
    } else {
        "model-invented (entity occurs in NEITHER the user's prompt NOR the distilled concept - the resolver made this name up)"
    };
    json!({
        "in_prompt": if prompt.trim().is_empty() { "not-checked".to_string() } else { in_prompt.to_string() },
        "in_concept": in_concept.to_string(),
        "verdict": verdict,
    })
}

/// `_attested_entity`: the best entity name actually occurring in result titles.
///
/// Contiguous n-grams of the titles are scored by how many titles contain them,
/// then only the ones the word-bounded confirmation accepts are kept.
pub(crate) fn attested_entity(hits: &[SearchHit]) -> String {
    let mut rows: Vec<String> = Vec::new();
    for hit in hits {
        for chunk in hit.title.split('|') {
            let chunk = py_strip(chunk.split(" - ").next().unwrap_or_default());
            if !chunk.is_empty() {
                rows.push(chunk.to_string());
            }
        }
    }
    if rows.is_empty() {
        return String::new();
    }
    let upper = |word: &str| word.chars().next().is_some_and(char::is_uppercase);
    let mut grams: BTreeSet<String> = BTreeSet::new();
    for row in &rows {
        let parts: Vec<&str> = words(row).collect();
        if parts.first().is_none_or(|first| !upper(first)) {
            continue;
        }
        for size in 2..=parts.len().min(6) {
            for window in parts.windows(size) {
                if !upper(window[0]) {
                    continue;
                }
                let gram = window.join(" ");
                if gram.chars().count() <= 60 {
                    grams.insert(gram);
                }
            }
        }
    }
    let mut ordered: Vec<&String> = grams.iter().collect();
    ordered.sort_by(|a, b| {
        b.chars()
            .count()
            .cmp(&a.chars().count())
            .then_with(|| a.cmp(b))
    });
    let (mut best, mut best_hits) = (String::new(), 0);
    for gram in ordered {
        let seen = rows
            .iter()
            .filter(|row| row.contains(gram.as_str()))
            .count();
        // One title is not evidence of an entity.
        if seen < 2 || seen <= best_hits {
            continue;
        }
        if entity_confirmed(gram, hits) {
            best = gram.clone();
            best_hits = seen;
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hit(title: &str, snippet: &str) -> SearchHit {
        SearchHit {
            title: title.into(),
            url: "https://example.org".into(),
            snippet: snippet.into(),
        }
    }

    #[test]
    fn a_generic_word_inside_another_name_does_not_confirm() {
        let hits = [hit("Stadio Olimpico", "AS Roma home ground")];
        assert!(!entity_confirmed("Stadio del Sole", &hits));
        assert!(entity_confirmed("Stadio Olimpico", &hits));
    }

    #[test]
    fn bounded_matching_follows_regex_word_boundaries() {
        assert!(has_bounded("the foro italico.", "italico"));
        assert!(!has_bounded("italicomania", "italico"));
        assert!(has_bounded("o'brien's", "o'brien"));
    }

    #[test]
    fn titles_attest_a_name_that_two_of_them_share() {
        let hits = [
            hit("Stadium of Domitian - Wikipedia", ""),
            hit("Stadium of Domitian | Rome Guide", ""),
            hit("Random Page", ""),
        ];
        assert_eq!(attested_entity(&hits), "Stadium of Domitian");
    }
}
