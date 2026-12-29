//! Drift check: has the corpus drifted onto a different period or subject than
//! the request asked for? (`utilis/drift.py`)
//!
//! `assess` cannot see that a corpus is about the wrong decade: a page about a
//! football stadium project is genuinely similar to a request about a stadium
//! demolished in 1968. This deterministic check reads only the corpus it is
//! handed. It is a warning layer, never a block: the caller decides what to do
//! with the verdict.
//!
//! Every threshold is the one the Python measured on its two real runs; the
//! comments in `utilis/drift.py` carry the numbers.

use std::collections::{BTreeMap, HashMap};

use serde_json::{json, Map, Value};

use super::text::{contains_bounded, is_py_space, py_repr, re, round3};

/// Half-width, in years, of the window used to measure year concentration.
pub const WINDOW_YEARS: i64 = 2;
/// Share of all year mentions that must fall inside one window.
pub const MIN_WINDOW_SHARE: f64 = 0.33;
/// Floor on raw mentions inside the window.
pub const MIN_WINDOW_MENTIONS: usize = 30;
/// A named entity must be seen this many times to count as corpus-dominant.
pub const MIN_ENTITY_MENTIONS: usize = 8;
/// How many of the most frequent entities decide the entity verdict.
pub const TOP_ENTITIES: usize = 5;
/// Longest phrase the census treats as one name.
pub const MAX_ENTITY_WORDS: usize = 4;
/// Share of the top entities' mentions that must name something the request never named.
pub const MIN_ALIEN_SHARE: f64 = 0.60;

const CONNECTORS: &[&str] = &[
    "of", "di", "de", "del", "della", "dei", "la", "le", "and", "für", "du",
];

/// Words that are capitalised only because a sentence began there.
const OPENERS: &[&str] = &[
    "the",
    "a",
    "an",
    "this",
    "that",
    "these",
    "those",
    "it",
    "its",
    "in",
    "on",
    "at",
    "of",
    "for",
    "and",
    "but",
    "or",
    "if",
    "as",
    "by",
    "from",
    "with",
    "they",
    "their",
    "there",
    "we",
    "our",
    "you",
    "your",
    "he",
    "his",
    "she",
    "her",
    "was",
    "were",
    "is",
    "are",
    "be",
    "been",
    "being",
    "have",
    "has",
    "had",
    "do",
    "does",
    "did",
    "not",
    "no",
    "yes",
    "when",
    "while",
    "after",
    "before",
    "during",
    "since",
    "until",
    "about",
    "also",
    "more",
    "most",
    "some",
    "such",
    "however",
    "although",
    "meanwhile",
    "furthermore",
    "additionally",
    "many",
    "much",
    "both",
    "each",
    "other",
    "another",
    "over",
    "under",
    "between",
    "within",
    "without",
    "toward",
    "towards",
    "upon",
    "across",
    "through",
    "following",
    "despite",
    "besides",
    "all",
    "any",
    "can",
    "could",
    "would",
    "should",
    "may",
    "might",
    "will",
    "shall",
    "must",
    "than",
    "then",
    "thus",
    "so",
    "because",
    "one",
    "two",
    "three",
    "several",
    "various",
    "different",
    "new",
    "old",
    "first",
    "second",
    "third",
    "next",
    "last",
    "main",
    "major",
    "minor",
    "including",
    "include",
    "includes",
    "based",
    "according",
    "mean",
    "used",
    "using",
    "i",
    "my",
    "me",
    "him",
    "them",
    "per",
    "via",
    "etc",
];

/// Artifacts of the crawl and report pipeline, not of the subject.
const CHROME: &[&str] = &[
    "url",
    "urls",
    "chars",
    "char",
    "snippet",
    "http",
    "https",
    "www",
    "com",
    "org",
    "net",
    "html",
    "htm",
    "pdf",
    "index",
    "page",
    "pages",
    "source",
    "sources",
    "read",
    "more",
    "home",
    "search",
    "news",
    "wikipedia",
    "co",
    "uk",
    "it",
    "de",
    "fr",
    "es",
    "md",
];

/// `_text`: anything at all as a string; null is empty.
fn text_of(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(other) => other.to_string(),
    }
}

fn years(text: &str) -> Vec<i64> {
    re!(r"\b(1[0-9]{3}|20[0-9]{2})\b")
        .find_iter(text)
        .filter_map(|m| m.as_str().parse().ok())
        .collect()
}

/// One census token: the word and its character offsets.
struct Token {
    word: String,
    start: usize,
    end: usize,
}

fn is_upper(word: &str) -> bool {
    word.chars().next().is_some_and(char::is_uppercase)
}

fn clen(text: &str) -> usize {
    text.chars().count()
}

/// `_SENTENCE_END.search(previous)`: a sentence-ending mark followed only by white space.
fn after_sentence_end(previous: &[char]) -> bool {
    previous.iter().enumerate().any(|(at, c)| {
        matches!(
            c,
            '.' | '!' | '?' | '\n' | '\r' | ':' | ';' | ')' | ']' | '"' | '\u{201c}' | '\u{201d}'
        ) && previous[at + 1..].iter().all(|c| is_py_space(*c))
    })
}

/// `_entity_census`: mid-sentence capitalised phrases, longest match winning.
fn entity_census(corpus: &str) -> BTreeMap<String, usize> {
    let chars: Vec<char> = corpus.chars().collect();
    let starts: Vec<usize> = corpus.char_indices().map(|(at, _)| at).collect();
    let to_char = |byte: usize| starts.partition_point(|&s| s < byte);
    let tokens: Vec<Token> = re!(r"[A-Za-z\x{00C0}-\x{024F}][A-Za-z\x{00C0}-\x{024F}'\x{2019}-]*")
        .find_iter(corpus)
        .map(|m| Token {
            word: m.as_str().to_string(),
            start: to_char(m.start()),
            end: to_char(m.end()),
        })
        .collect();
    let mut counts = BTreeMap::new();
    let mut index = 0;
    while index < tokens.len() {
        let Token { word, start, .. } = &tokens[index];
        if !is_upper(word) || clen(word) < 3 {
            index += 1;
            continue;
        }
        if *start == 0 || after_sentence_end(&chars[start.saturating_sub(2)..*start]) {
            index += 1;
            continue;
        }
        let lowered = word.to_lowercase();
        if OPENERS.contains(&lowered.as_str()) || CHROME.contains(&lowered.as_str()) {
            index += 1;
            continue;
        }
        let mut phrase = vec![word.clone()];
        let mut cursor = index + 1;
        while cursor < tokens.len() && phrase.len() < MAX_ENTITY_WORDS {
            let next = &tokens[cursor];
            // A phrase cannot span a gap: "Rome.In 1928" is two tokens, not one.
            if next.start != tokens[cursor - 1].end && next.start - tokens[cursor - 1].end > 1 {
                break;
            }
            let lowered = next.word.to_lowercase();
            if is_upper(&next.word)
                && clen(&next.word) >= 3
                && !CONNECTORS.contains(&lowered.as_str())
            {
                if cursor == index + 1 && OPENERS.contains(&lowered.as_str()) {
                    break;
                }
                phrase.push(next.word.clone());
                cursor += 1;
            } else if CONNECTORS.contains(&lowered.as_str()) && cursor + 1 < tokens.len() {
                let follower = &tokens[cursor + 1].word;
                if is_upper(follower) && clen(follower) >= 3 {
                    phrase.push(next.word.clone());
                    cursor += 1;
                } else {
                    break;
                }
            } else {
                break;
            }
        }
        // "Lazio's" is "Lazio".
        if let Some(last) = phrase.last_mut() {
            if let Some(stem) = last
                .strip_suffix("'s")
                .or_else(|| last.strip_suffix("\u{2019}s"))
            {
                *last = stem.to_string();
            }
        }
        let key = phrase.join(" ").to_lowercase();
        if !CHROME.contains(&key.as_str()) {
            *counts.entry(key).or_insert(0) += 1;
        }
        index = cursor.max(index + 1);
    }
    counts
}

/// `_named_by_request`: the whole phrase, or any word of it of four characters or more.
fn named_by_request(entity: &str, request: &str) -> bool {
    request.contains(entity)
        || entity
            .split_whitespace()
            .filter(|word| clen(word) >= 4)
            .any(|word| contains_bounded(request, word))
}

/// `_page_coverage`: how many pages mention each name. Report-only; `{}` when no
/// page list was given.
fn page_coverage(pages: Option<&[Value]>, names: &[String]) -> Value {
    let Some(pages) = pages else {
        return json!({});
    };
    let mut hits: Map<String, Value> = Map::new();
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for page in pages.iter().filter(|page| page.is_object()) {
        let blob = format!(
            "{} {} {}",
            text_of(page.get("title")),
            text_of(page.get("text")),
            text_of(page.get("snippet"))
        )
        .to_lowercase();
        if blob.trim().is_empty() {
            continue;
        }
        for name in names {
            if blob.contains(&name.to_lowercase()) {
                *counts.entry(name).or_insert(0) += 1;
            }
        }
    }
    for name in names {
        hits.insert(
            name.clone(),
            json!(counts.get(name.as_str()).copied().unwrap_or(0)),
        );
    }
    Value::Object(hits)
}

/// Python's `repr` of a list of ints.
fn int_list(items: &[i64]) -> String {
    format!(
        "[{}]",
        items
            .iter()
            .map(i64::to_string)
            .collect::<Vec<_>>()
            .join(", ")
    )
}

/// `_temporal`: the dominant-period check.
fn temporal(concept: &str, prompt: &str, corpus: &str) -> Value {
    let mut request_years = years(&format!("{concept} {prompt}"));
    request_years.sort_unstable();
    request_years.dedup();
    let mut report = json!({
        "checked": false,
        "fired": false,
        "reason": "",
        "total_year_mentions": 0,
        "distinct_years": 0,
        "request_years": request_years,
        "window_years": [],
        "window_start": 0,
        "window_end": 0,
        "window_mentions": 0,
        "window_share": 0.0,
        "thresholds": {
            "window_years": WINDOW_YEARS,
            "min_window_share": MIN_WINDOW_SHARE,
            "min_window_mentions": MIN_WINDOW_MENTIONS,
        },
    });
    let mentions = years(corpus);
    let total = mentions.len();
    let set = |report: &mut Value, key: &str, value: Value| report[key] = value;
    if total == 0 {
        set(&mut report, "reason", json!("no year mentions in corpus"));
        return report;
    }
    let mut tally: BTreeMap<i64, usize> = BTreeMap::new();
    for year in mentions {
        *tally.entry(year).or_insert(0) += 1;
    }
    set(&mut report, "checked", json!(true));
    set(&mut report, "total_year_mentions", json!(total));
    set(&mut report, "distinct_years", json!(tally.len()));

    // The best window; ties go to the earliest centre.
    let mut best: Option<(usize, Vec<i64>)> = None;
    for centre in tally.keys() {
        let members: Vec<i64> = tally
            .keys()
            .copied()
            .filter(|y| (y - centre).abs() <= WINDOW_YEARS)
            .collect();
        let count: usize = members.iter().map(|y| tally[y]).sum();
        if best.as_ref().is_none_or(|(top, _)| count > *top) {
            best = Some((count, members));
        }
    }
    let (count, members) = best.expect("a year was counted");
    let share = count as f64 / total as f64;
    let (start, end) = (members[0], members[members.len() - 1]);
    set(&mut report, "window_start", json!(start));
    set(&mut report, "window_end", json!(end));
    set(&mut report, "window_years", json!(members));
    set(&mut report, "window_mentions", json!(count));
    set(&mut report, "window_share", json!(round3(share)));

    if count < MIN_WINDOW_MENTIONS {
        set(
            &mut report,
            "reason",
            json!(format!("only {count} year mentions in the dominant window")),
        );
        return report;
    }
    if share < MIN_WINDOW_SHARE {
        set(
            &mut report,
            "reason",
            json!(format!(
                "no dominant period: best window {start}-{end} holds only {:.1}% of year mentions",
                share * 100.0
            )),
        );
        return report;
    }
    let overlap: Vec<i64> = members
        .iter()
        .copied()
        .filter(|y| {
            report["request_years"]
                .as_array()
                .is_some_and(|r| r.contains(&json!(y)))
        })
        .collect();
    if !overlap.is_empty() {
        set(
            &mut report,
            "reason",
            json!(format!(
                "dominant window {start}-{end} includes year(s) {} named by the request",
                int_list(&overlap)
            )),
        );
        return report;
    }
    set(&mut report, "fired", json!(true));
    set(
        &mut report,
        "reason",
        json!(format!(
            "{:.1}% of {total} year mentions fall in {start}-{end} ({count} mentions), and the \
             request named no year in that period",
            share * 100.0
        )),
    );
    report
}

/// `_entity`: the unrelated-subject check. Deliberately quiet: a false positive
/// would train the reader to ignore the warning.
fn entity(concept: &str, prompt: &str, corpus: &str, pages: Option<&[Value]>) -> Value {
    let mut report = json!({
        "checked": false,
        "fired": false,
        "reason": "",
        "top_present": [],
        "top_absent": [],
        "alien_share": 0.0,
        "head_advantage": null,
        "thresholds": {
            "min_entity_mentions": MIN_ENTITY_MENTIONS,
            "top_entities": TOP_ENTITIES,
            "min_alien_share": MIN_ALIEN_SHARE,
        },
    });
    let set = |report: &mut Value, key: &str, value: Value| report[key] = value;
    let mut eligible: Vec<(String, usize)> = entity_census(corpus)
        .into_iter()
        .filter(|(_, count)| *count >= MIN_ENTITY_MENTIONS)
        .collect();
    eligible.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    if eligible.is_empty() {
        set(
            &mut report,
            "reason",
            json!("no named entity repeated often enough to judge"),
        );
        return report;
    }
    set(&mut report, "checked", json!(true));

    let request = format!("{concept} {prompt}").to_lowercase();
    let ranked: Vec<&(String, usize)> = eligible.iter().take(TOP_ENTITIES).collect();
    let (present, absent): (Vec<&(String, usize)>, Vec<&(String, usize)>) = eligible
        .iter()
        .partition(|(name, _)| named_by_request(name, &request));
    let row = |(name, count): &(String, usize)| json!({"entity": name, "mentions": count});
    let top_absent: Vec<&(String, usize)> = absent
        .iter()
        .copied()
        .filter(|(name, _)| ranked.iter().any(|(top, _)| top == name))
        .collect();
    set(
        &mut report,
        "top_absent",
        json!(top_absent.iter().map(|e| row(e)).collect::<Vec<_>>()),
    );
    set(
        &mut report,
        "top_present",
        json!(present
            .iter()
            .take(TOP_ENTITIES)
            .map(|e| row(e))
            .collect::<Vec<_>>()),
    );
    if !top_absent.is_empty() {
        let names: Vec<String> = top_absent.iter().map(|(name, _)| name.clone()).collect();
        set(
            &mut report,
            "top_absent_pages",
            page_coverage(pages, &names),
        );
    }

    let considered: usize = ranked.iter().map(|(_, count)| count).sum();
    if considered == 0 {
        set(&mut report, "reason", json!("no entity mass to judge"));
        return report;
    }
    let head_absent = absent.iter().map(|(_, c)| *c).max().unwrap_or(0);
    let alien_mass: usize = ranked
        .iter()
        .filter(|(name, _)| !named_by_request(name, &request))
        .map(|(_, count)| count)
        .sum();
    let alien_share = round3(alien_mass as f64 / considered as f64);
    set(&mut report, "alien_share", json!(alien_share));

    if present.is_empty() {
        // The request named no entity at all: a weak anchor, not proven drift.
        set(
            &mut report,
            "reason",
            json!("request names no entity, so no alien subject can be shown"),
        );
        return report;
    }
    let head_present = present.iter().map(|(_, c)| *c).max().unwrap_or(0);
    if head_absent > 0 {
        set(
            &mut report,
            "head_advantage",
            json!(round3(head_present as f64 / head_absent as f64)),
        );
    }
    if head_absent == 0 {
        set(
            &mut report,
            "reason",
            json!("every frequent entity is named by the request"),
        );
        return report;
    }
    if alien_share < MIN_ALIEN_SHARE {
        set(
            &mut report,
            "reason",
            json!(format!(
                "off-request entity share {:.1}% is below {:.0}%",
                alien_share * 100.0,
                MIN_ALIEN_SHARE * 100.0
            )),
        );
        return report;
    }
    if head_present >= head_absent {
        set(
            &mut report,
            "reason",
            json!(format!(
                "the request's own entity is not outranked ({head_present} vs {head_absent} mentions)"
            )),
        );
        return report;
    }
    set(&mut report, "fired", json!(true));
    set(
        &mut report,
        "reason",
        json!(format!(
            "{:.1}% of headline entity mass names something the request never mentioned, and {} \
             ({head_absent}) outranks the request's own entity ({head_present})",
            alien_share * 100.0,
            py_repr(&absent[0].0)
        )),
    );
    report
}

/// The no-signal verdict: what an unevaluated check looks like.
fn blank() -> Value {
    json!({
        "drift_detected": false,
        "signal": null,
        "summary": "no signal",
        "corpus_chars": 0,
        "temporal": {
            "checked": false,
            "fired": false,
            "reason": "not evaluated",
            "total_year_mentions": 0,
            "request_years": [],
            "window_years": [],
            "window_mentions": 0,
            "window_share": 0.0,
        },
        "entity": {
            "checked": false,
            "fired": false,
            "reason": "not evaluated",
            "top_present": [],
            "top_absent": [],
            "alien_share": 0.0,
            "head_advantage": null,
        },
    })
}

/// `detect_drift`: whether `corpus` has drifted off the request's period or subject.
///
/// `concept` and `prompt` together are what the user asked for; `pages` only
/// adds per-entity page counts to the report. The verdict carries
/// `drift_detected`, `signal` (`temporal`, `entity` or null) and the full
/// reasoning under `temporal` and `entity`. Reads only what it is passed.
pub fn detect_drift(concept: &str, prompt: &str, corpus: &str, pages: Option<&[Value]>) -> Value {
    let mut result = blank();
    result["corpus_chars"] = json!(clen(corpus));
    if corpus.trim().is_empty() {
        result["summary"] = json!("empty corpus");
        return result;
    }
    let temporal = temporal(concept, prompt, corpus);
    let entity = entity(concept, prompt, corpus, pages);
    let reason = |report: &Value| report["reason"].as_str().unwrap_or_default().to_string();
    if temporal["fired"] == json!(true) {
        result["drift_detected"] = json!(true);
        result["signal"] = json!("temporal");
        result["summary"] = json!(reason(&temporal));
    } else if entity["fired"] == json!(true) {
        result["drift_detected"] = json!(true);
        result["signal"] = json!("entity");
        result["summary"] = json!(reason(&entity));
    } else {
        let summary = [reason(&temporal), reason(&entity)]
            .into_iter()
            .find(|s| !s.is_empty())
            .unwrap_or_else(|| "no signal".into());
        result["summary"] = json!(summary);
    }
    result["temporal"] = temporal;
    result["entity"] = entity;
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dominant_recent_window_fires_unless_the_request_names_it() {
        let corpus = "Stadium news. ".to_string() + &"2024 2025 2025 ".repeat(15);
        let verdict = detect_drift("the demolition of a stadium", "", &corpus, None);
        assert_eq!(verdict["signal"], "temporal");
        let named = detect_drift("the stadium in 2025", "", &corpus, None);
        assert_eq!(named["drift_detected"], false);
    }

    #[test]
    fn an_empty_corpus_is_no_signal() {
        let verdict = detect_drift("x", "y", "  ", None);
        assert_eq!(verdict["summary"], "empty corpus");
        assert_eq!(verdict["drift_detected"], false);
    }
}
