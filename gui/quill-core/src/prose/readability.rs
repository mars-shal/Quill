//! Flesch readability helpers for prose repair (`components/readability.py`).
//!
//! A single dense paragraph can dominate a document's SlopTotal score. These helpers find
//! those paragraphs without a model, so the repair pass only rewrites what is actually dense.

use std::collections::{BTreeSet, HashMap};

use serde_json::{json, Value};

use super::{
    collapse, marks, sentence_ends, split_after_terminators, split_blocks, split_blocks_keep,
};
use crate::chat::ResolvedProvider;
use crate::style::round_to;
use crate::verify::{is_decimal, is_space, py_strip};

/// The line-editor prompt for paragraphs that are too hard to read, word for word.
pub const REPAIR_PROMPT: &str = r#"You are a line editor repairing paragraphs that are too hard to read.

Rewrite each numbered paragraph so a general reader can follow it on one pass.
Keep every fact, number, citation and claim. Add nothing. Do not summarise and
do not merge paragraphs.

Rules for every paragraph:
- Aim for a Flesch reading ease between 10 and 35; keep most sentences to 8-18
  words.
- Use plain verbs and concrete subjects. Unpack nominalisations: "the
  quantification of" becomes "measure".
- Split long sentences, but keep all of their content and keep every sentence.
- Keep citations, units and figures exactly as written.
- No stock transitions: Furthermore, Moreover, Additionally, Therefore, Thus.
- Do not drop or merge sentences; the rewrite must stay close to the original
  length.

Return only the rewritten paragraphs, each prefixed with the same marker and
nothing else:

[[1]] rewritten paragraph
[[2]] rewritten paragraph
"#;

/// `_WORD`: `[A-Za-z][A-Za-z'’-]*`.
fn word_runs(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start: Option<usize> = None;
    for (i, c) in text.char_indices() {
        match start {
            None if c.is_ascii_alphabetic() => start = Some(i),
            Some(s) if !(c.is_ascii_alphabetic() || matches!(c, '\'' | '’' | '-')) => {
                out.push(&text[s..i]);
                start = None;
            }
            _ => {}
        }
    }
    if let Some(s) = start {
        out.push(&text[s..]);
    }
    out
}

/// `_NUMBER.findall`: `\d+(?:[.,]\d+)*%?`.
fn numbers(text: &str) -> BTreeSet<String> {
    let chars: Vec<char> = text.chars().collect();
    let mut out = BTreeSet::new();
    let mut i = 0;
    while i < chars.len() {
        if !is_decimal(chars[i]) {
            i += 1;
            continue;
        }
        let start = i;
        while chars.get(i).is_some_and(|&c| is_decimal(c)) {
            i += 1;
        }
        while matches!(chars.get(i), Some('.' | ','))
            && chars.get(i + 1).is_some_and(|&c| is_decimal(c))
        {
            i += 1;
            while chars.get(i).is_some_and(|&c| is_decimal(c)) {
                i += 1;
            }
        }
        if chars.get(i) == Some(&'%') {
            i += 1;
        }
        out.insert(chars[start..i].iter().collect());
    }
    out
}

/// A small English syllable estimate; stable enough for relative ranking.
pub fn syllables(word: &str) -> usize {
    let value: String = word
        .to_lowercase()
        .chars()
        .filter(char::is_ascii_lowercase)
        .collect();
    if value.is_empty() {
        return 0;
    }
    let mut groups = 0;
    let mut in_vowels = false;
    for c in value.chars() {
        let vowel = matches!(c, 'a' | 'e' | 'i' | 'o' | 'u' | 'y');
        if vowel && !in_vowels {
            groups += 1;
        }
        in_vowels = vowel;
    }
    if value.ends_with('e') && groups > 1 {
        groups -= 1;
    }
    groups.max(1)
}

/// Flesch Reading Ease, 0-100 (higher is easier). Returns 0 for empty text.
pub fn flesch_reading_ease(text: &str) -> f64 {
    let sentences = split_after_terminators(py_strip(text))
        .into_iter()
        .filter(|s| !py_strip(s).is_empty())
        .count();
    let words = word_runs(text);
    if sentences == 0 || words.is_empty() {
        return 0.0;
    }
    let syllable_total: usize = words.iter().map(|w| syllables(w)).sum();
    206.835
        - 1.015 * (words.len() as f64 / sentences as f64)
        - 84.6 * (syllable_total as f64 / words.len() as f64)
}

/// A stripped block that is editable prose rather than a heading or list.
fn is_prose(text: &str) -> bool {
    if text.is_empty() {
        return false;
    }
    let hashes = text.chars().take_while(|&c| c == '#').count();
    if (1..=6).contains(&hashes) && text.chars().nth(hashes).is_some_and(is_space) {
        return false;
    }
    if [">", "- ", "* ", "|", "```", "1. ", "2. ", "3. "]
        .iter()
        .any(|p| text.starts_with(p))
    {
        return false;
    }
    word_runs(text).len() >= 12
}

/// Editable prose blocks with their ordinal, excluding headings and lists.
pub fn prose_paragraphs(markdown: &str) -> Vec<(usize, String)> {
    let mut out: Vec<(usize, String)> = Vec::new();
    for block in split_blocks(markdown) {
        let text = py_strip(block);
        if is_prose(text) {
            out.push((out.len(), text.to_string()));
        }
    }
    out
}

/// A prose paragraph whose readability is far from the band.
struct Outlier {
    index: usize,
    words: usize,
    flesch: f64,
    reason: &'static str,
    text: String,
}

fn outlier_rows(markdown: &str, low: f64, high: f64, min_words: usize) -> Vec<Outlier> {
    let mut rows = Vec::new();
    for (index, text) in prose_paragraphs(markdown) {
        let words = word_runs(&text).len();
        if words < min_words {
            continue;
        }
        let score = flesch_reading_ease(&text);
        if score < low || score > high {
            rows.push(Outlier {
                index,
                words,
                flesch: round_to(score, 1),
                reason: if score < low { "dense" } else { "flat" },
                text,
            });
        }
    }
    rows
}

/// Paragraphs whose readability is far from the readable 10-35 band
/// (`low=8.0, high=45.0, min_words=20` in the pipeline).
pub fn outliers(markdown: &str, low: f64, high: f64, min_words: usize) -> Value {
    Value::Array(
        outlier_rows(markdown, low, high, min_words)
            .into_iter()
            .map(|row| {
                json!({
                    "index": row.index,
                    "words": row.words,
                    "flesch": row.flesch,
                    "reason": row.reason,
                    "text": row.text,
                })
            })
            .collect(),
    )
}

fn band_distance(score: f64, low: f64, high: f64) -> f64 {
    if score < low {
        low - score
    } else if score > high {
        score - high
    } else {
        0.0
    }
}

/// Whether a model rewrite may replace the paragraph it came from: close in length, still
/// multi-sentence, every figure intact, and closer to the readable band than the original.
fn keep_rewrite(original: &str, cleaned: &str, low: f64, high: f64) -> bool {
    if cleaned.chars().count() < 40 {
        return false;
    }
    if (cleaned.split_whitespace().count() as f64)
        < 0.8 * original.split_whitespace().count() as f64
    {
        return false;
    }
    if sentence_ends(original) >= 3 && sentence_ends(cleaned) <= 1 {
        return false;
    }
    if !numbers(original).is_subset(&numbers(cleaned)) {
        return false;
    }
    band_distance(flesch_reading_ease(cleaned), low, high)
        < band_distance(flesch_reading_ease(original), low, high)
}

/// Swaps prose blocks by ordinal, leaving headings and separators alone.
fn replace_paragraphs(markdown: &str, replacements: &HashMap<usize, String>) -> String {
    let mut out = String::new();
    let mut ordinal = 0;
    for (position, piece) in split_blocks_keep(markdown).into_iter().enumerate() {
        if position % 2 == 1 {
            out.push_str(piece);
            continue;
        }
        let text = py_strip(piece);
        if is_prose(text) {
            match replacements.get(&ordinal) {
                Some(replacement) => out.push_str(replacement),
                None => out.push_str(piece),
            }
            ordinal += 1;
        } else {
            out.push_str(piece);
        }
    }
    out
}

async fn repair_batch(
    batch: &[Outlier],
    provider: &ResolvedProvider,
    low: f64,
    high: f64,
    temperature: f32,
) -> HashMap<usize, String> {
    let numbered = batch
        .iter()
        .enumerate()
        .map(|(position, row)| format!("[[{}]] {}", position + 1, row.text))
        .collect::<Vec<_>>()
        .join("\n\n");
    let reply = match super::quill(
        provider,
        &format!("{REPAIR_PROMPT}\n{numbered}"),
        temperature,
    )
    .await
    {
        Ok(reply) => reply,
        Err(error) => {
            // A failed batch must not fail the run.
            tracing::warn!("readability: batch failed: {error}");
            return HashMap::new();
        }
    };

    let mut parsed = HashMap::new();
    for (number, body) in marks(&reply) {
        let Some(row) = number
            .checked_sub(1)
            .and_then(|position| batch.get(usize::try_from(position).ok()?))
        else {
            continue;
        };
        let cleaned = collapse(&body);
        if keep_rewrite(&row.text, &cleaned, low, high) {
            parsed.insert(row.index, cleaned);
        } else {
            tracing::info!(
                "readability: rejected rewrite ({} -> {} words)",
                row.text.split_whitespace().count(),
                cleaned.split_whitespace().count()
            );
        }
    }
    parsed
}

/// Keyword arguments of [`repair_paragraphs`], defaulting to the pipeline's values.
#[derive(Debug, Clone, Copy)]
pub struct RepairOptions {
    pub low: f64,
    pub high: f64,
    pub min_words: usize,
    pub max_paragraphs: usize,
    pub temperature: f32,
}

impl Default for RepairOptions {
    fn default() -> Self {
        Self {
            low: 8.0,
            high: 45.0,
            min_words: 20,
            max_paragraphs: 8,
            temperature: 0.4,
        }
    }
}

/// Rewrites the least readable prose blocks and reports what changed.
///
/// Only paragraphs flagged by [`outliers`] are sent to the model, in batches of four with
/// `[[i]]` markers. Every rewrite must stay within 80% of the original word count, keep its
/// sentences and figures, and move closer to the readable band; a rejected rewrite leaves the
/// original paragraph untouched. Without a `provider` nothing is rewritten.
pub async fn repair_paragraphs(
    markdown: &str,
    provider: Option<&ResolvedProvider>,
    options: RepairOptions,
) -> (String, Value) {
    let RepairOptions {
        low,
        high,
        min_words,
        max_paragraphs,
        temperature,
    } = options;
    let mut flagged = outlier_rows(markdown, low, high, min_words);
    flagged.truncate(max_paragraphs);
    let Some(provider) = provider.filter(|_| !flagged.is_empty()) else {
        let report = json!({ "flagged": flagged.len(), "rewritten": 0, "skipped": flagged.len() });
        return (markdown.to_string(), report);
    };

    let mut replacements: HashMap<usize, String> = HashMap::new();
    for batch in flagged.chunks(4) {
        replacements.extend(repair_batch(batch, provider, low, high, temperature).await);
    }

    let text = if replacements.is_empty() {
        markdown.to_string()
    } else {
        replace_paragraphs(markdown, &replacements)
    };
    let report = json!({
        "flagged": flagged.len(),
        "rewritten": replacements.len(),
        "skipped": flagged.len() - replacements.len(),
    });
    tracing::info!("readability: {report}");
    (text, report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::tests::{provider, provider_server};
    use crate::prose::parity::{assert_same, cases, Trace};

    fn texts(case: &Value) -> Vec<String> {
        case["args"]
            .as_array()
            .expect("args")
            .iter()
            .map(|a| a.as_str().expect("text").to_string())
            .collect()
    }

    #[test]
    fn syllables_match_python() {
        for case in cases("readability", "syllables") {
            let word = case["args"][0].as_str().unwrap();
            assert_eq!(
                syllables(word) as u64,
                case["out"].as_u64().unwrap(),
                "{word}"
            );
        }
    }

    #[test]
    fn flesch_reading_ease_matches_python() {
        let all = cases("readability", "flesch_reading_ease");
        assert!(all.len() >= 40);
        for case in all {
            let text = &texts(&case)[0];
            assert_same(text, &json!(flesch_reading_ease(text)), &case["out"]);
        }
    }

    #[test]
    fn prose_paragraphs_match_python() {
        let all = cases("readability", "prose_paragraphs");
        assert!(all.len() >= 20);
        for case in all {
            let text = &texts(&case)[0];
            let got: Vec<Value> = prose_paragraphs(text)
                .into_iter()
                .map(|(i, t)| json!([i, t]))
                .collect();
            assert_same(text, &Value::Array(got), &case["out"]);
        }
    }

    #[test]
    fn is_prose_matches_python() {
        for case in cases("readability", "_is_prose") {
            let text = &texts(&case)[0];
            assert_eq!(is_prose(text), case["out"].as_bool().unwrap(), "{text:?}");
        }
    }

    #[test]
    fn outliers_match_python() {
        let all = cases("readability", "outliers");
        assert!(all.len() >= 20);
        for case in all {
            let args = case["args"].as_array().unwrap();
            let got = outliers(
                args[0].as_str().unwrap(),
                args[1].as_f64().unwrap(),
                args[2].as_f64().unwrap(),
                args[3].as_u64().unwrap() as usize,
            );
            assert_same(args[0].as_str().unwrap(), &got, &case["out"]);
        }
    }

    #[test]
    fn keep_rewrite_matches_python() {
        let all = cases("readability", "_keep_rewrite");
        assert!(all.len() >= 20);
        for case in all {
            let args = case["args"].as_array().unwrap();
            let got = keep_rewrite(
                args[0].as_str().unwrap(),
                args[1].as_str().unwrap(),
                args[2].as_f64().unwrap(),
                args[3].as_f64().unwrap(),
            );
            assert_eq!(got, case["out"].as_bool().unwrap(), "{args:?}");
        }
    }

    #[test]
    fn numbers_match_python() {
        for case in cases("readability", "_NUMBER") {
            let text = case["args"][0].as_str().unwrap();
            let got: BTreeSet<String> = numbers(text);
            let want: BTreeSet<String> = case["out"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_str().unwrap().to_string())
                .collect();
            assert_eq!(got, want, "{text:?}");
        }
    }

    #[test]
    fn replace_paragraphs_matches_python() {
        let all = cases("readability", "_replace_paragraphs");
        assert!(all.len() >= 8);
        for case in all {
            let args = case["args"].as_array().unwrap();
            let replacements: HashMap<usize, String> = args[1]
                .as_object()
                .unwrap()
                .iter()
                .map(|(k, v)| (k.parse().unwrap(), v.as_str().unwrap().to_string()))
                .collect();
            let got = replace_paragraphs(args[0].as_str().unwrap(), &replacements);
            assert_eq!(got, case["out"].as_str().unwrap(), "{args:?}");
        }
    }

    #[test]
    fn marks_match_python() {
        let all = cases("readability", "_MARK");
        assert!(all.len() >= 10);
        for case in all {
            let reply = case["args"][0].as_str().unwrap();
            let got: Vec<Value> = marks(reply)
                .into_iter()
                .map(|(n, body)| json!([n, body]))
                .collect();
            assert_same(reply, &Value::Array(got), &case["out"]);
        }
    }

    /// `repair_paragraphs` against the real Python with a scripted agent: the prompts it
    /// sends, what it keeps, and the report, for each recorded scenario.
    #[tokio::test]
    async fn repair_paragraphs_matches_python_end_to_end() {
        let all = cases("readability", "repair_paragraphs");
        assert!(all.len() >= 5);
        for case in all {
            let name = case["name"].as_str().unwrap();
            let trace = Trace::of(&case);
            let (base, seen) = provider_server(trace.replies());
            let mut p = provider(&base, "openai_chat");
            p.writing_model = "writer-model".into();
            let args = &case["args"];
            let options = RepairOptions {
                low: args["low"].as_f64().unwrap(),
                high: args["high"].as_f64().unwrap(),
                min_words: args["min_words"].as_u64().unwrap() as usize,
                max_paragraphs: args["max_paragraphs"].as_u64().unwrap() as usize,
                temperature: args["temperature"].as_f64().unwrap() as f32,
            };
            let with_agent = if args["agent"].as_bool().unwrap() {
                Some(&p)
            } else {
                None
            };
            let (text, report) =
                repair_paragraphs(args["markdown"].as_str().unwrap(), with_agent, options).await;
            assert_eq!(text, case["out"]["text"].as_str().unwrap(), "{name}: text");
            assert_same(name, &report, &case["out"]["report"]);
            trace.check(name, &seen, "writer-model", super::super::QUILL_SYSTEM);
        }
    }
}
