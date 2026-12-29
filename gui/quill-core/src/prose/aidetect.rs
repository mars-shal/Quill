//! Layered AI-text risk estimation for assembled prose (`utilis/aidetect.py`).
//!
//! A screening tool, not a verdict. It measures the features that make prose read as
//! machine-written (flat sentence rhythm, repeated openings, stock transitions, no
//! contractions, uniform paragraphs, few concrete numbers) and returns a 0-1 risk plus the
//! paragraphs that carry the most of it, so corrections can be aimed at those paragraphs.

use serde_json::{json, Map, Value};

use super::fsum;
use crate::style::{is_letter_ci, matches_ci, round_to};
use crate::verify::{at_boundary, is_space, is_word, py_strip, splitlines};

/// Model-flavoured transitions and abstractions.
const STOCK: &[&str] = &[
    "furthermore",
    "moreover",
    "in addition",
    "additionally",
    "in conclusion",
    "it is important to note",
    "it is worth noting",
    "plays a crucial role",
    "plays a vital role",
    "in today's world",
    "in the realm of",
    "the landscape of",
    "a testament to",
    "delve into",
    "delves into",
    "multifaceted",
    "underscores the importance",
    "seamless integration",
    "robust framework",
    "pivotal role",
    "therefore",
    "thus",
    "consequently",
];

const FORMULAIC_OPENERS: &[&str] = &[
    "this ",
    "these ",
    "it is ",
    "there is ",
    "there are ",
    "we ",
    "the ",
    "a ",
    "an ",
];

const SUBORDINATORS: &[&str] = &[
    " because ",
    " although ",
    " while ",
    " whereas ",
    " which ",
    " who ",
    " when ",
    " if ",
    " unless ",
    " since ",
    " after ",
    " before ",
    " though ",
];

/// What `detect` says about the whole document, and the same for one block.
pub(crate) const NOTE: &str = "A screening estimate for editing, not an authorship verdict.";

fn clamp(value: f64) -> f64 {
    0.0f64.max(1.0f64.min(value))
}

fn share(part: f64, whole: f64) -> f64 {
    if whole != 0.0 {
        part / whole
    } else {
        0.0
    }
}

/// `_WORD.findall(text)`: `[A-Za-z0-9']+`.
fn word_runs(text: &str) -> Vec<&str> {
    text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '\''))
        .filter(|w| !w.is_empty())
        .collect()
}

/// `_words`: the word runs of the lowercased text.
fn words(text: &str) -> Vec<String> {
    let lowered = text.to_lowercase();
    word_runs(&lowered)
        .into_iter()
        .map(str::to_string)
        .collect()
}

/// A markdown block, with whether prose editing may touch it.
#[derive(Debug, Clone)]
pub(crate) struct Block {
    pub index: usize,
    pub text: String,
    pub editable: bool,
}

fn starts_with_fence(line: &str) -> bool {
    line.trim_start_matches(is_space).starts_with("```")
}

/// `^\s{0,3}#{1,6}\s+`.
fn is_heading(line: &str) -> bool {
    let rest = line.trim_start_matches(is_space);
    if line.chars().count() - rest.chars().count() > 3 {
        return false;
    }
    let hashes = rest.chars().take_while(|&c| c == '#').count();
    (1..=6).contains(&hashes) && rest.chars().nth(hashes).is_some_and(is_space)
}

/// `^\s{0,3}(?:[-*+]|\d+[.)])\s+`.
fn is_list_item(line: &str) -> bool {
    let rest = line.trim_start_matches(is_space);
    if line.chars().count() - rest.chars().count() > 3 {
        return false;
    }
    let chars: Vec<char> = rest.chars().collect();
    let marker_end = if matches!(chars.first(), Some('-' | '*' | '+')) {
        1
    } else {
        let digits = chars
            .iter()
            .take_while(|&&c| crate::verify::is_decimal(c))
            .count();
        if digits > 0 && matches!(chars.get(digits), Some('.' | ')')) {
            digits + 1
        } else {
            return false;
        }
    };
    chars.get(marker_end).is_some_and(|&c| is_space(c))
}

/// Splits markdown into blocks, marking the ones prose editing may touch.
///
/// Headings, lists, quotes, tables and fenced code are kept verbatim; their index is
/// preserved so a rewrite can be put back without reflowing the document.
pub(crate) fn blocks(markdown: &str) -> Vec<Block> {
    let mut found: Vec<String> = Vec::new();
    let mut current: Vec<&str> = Vec::new();
    let mut fenced = false;
    for line in splitlines(markdown) {
        if starts_with_fence(line) {
            fenced = !fenced;
            current.push(line);
            continue;
        }
        if fenced {
            current.push(line);
            continue;
        }
        if py_strip(line).is_empty() {
            if !current.is_empty() {
                found.push(current.join("\n"));
                current.clear();
            }
            continue;
        }
        current.push(line);
    }
    if !current.is_empty() {
        found.push(current.join("\n"));
    }

    found
        .into_iter()
        .enumerate()
        .map(|(index, text)| {
            let first = if py_strip(&text).is_empty() {
                ""
            } else {
                splitlines(text.trim_start_matches(is_space))
                    .first()
                    .copied()
                    .unwrap_or("")
            };
            let editable = !(is_heading(first)
                || is_list_item(first)
                || first.starts_with('>')
                || first.starts_with('|')
                || first.starts_with("```"));
            Block {
                index,
                text,
                editable,
            }
        })
        .collect()
}

/// Splits markdown into blocks (`{"index", "text", "editable"}`), marking the ones prose
/// editing may touch.
pub fn split_prose_blocks(markdown: &str) -> Value {
    Value::Array(
        blocks(markdown)
            .into_iter()
            .map(|b| json!({ "index": b.index, "text": b.text, "editable": b.editable }))
            .collect(),
    )
}

/// `_SENTENCE.findall(text)` (`[^.!?]+[.!?]+(?:["'”’)\]]+)?`), stripped, keeping the ones with
/// at least three words.
fn sentences(text: &str) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    let n = chars.len();
    let terminator = |c: char| matches!(c, '.' | '!' | '?');
    let closer = |c: char| matches!(c, '"' | '\'' | '”' | '’' | ')' | ']');
    let mut out = Vec::new();
    let mut i = 0;
    while i < n {
        if terminator(chars[i]) {
            i += 1;
            continue;
        }
        let start = i;
        while i < n && !terminator(chars[i]) {
            i += 1;
        }
        if i >= n {
            break;
        }
        while i < n && terminator(chars[i]) {
            i += 1;
        }
        while i < n && closer(chars[i]) {
            i += 1;
        }
        let sentence: String = chars[start..i].iter().collect();
        if word_runs(&sentence).len() >= 3 {
            out.push(py_strip(&sentence).to_string());
        }
    }
    out
}

/// `statistics.pstdev(values) / statistics.fmean(values)`, 0 when the mean is 0.
fn cv(values: &[usize]) -> f64 {
    if values.len() < 2 {
        return 0.0;
    }
    let n = values.len() as i128;
    let sum: i128 = values.iter().map(|&v| v as i128).sum();
    let squares: i128 = values.iter().map(|&v| (v as i128) * (v as i128)).sum();
    let mean = sum as f64 / n as f64;
    // pstdev = sqrt(n * sum(x^2) - sum(x)^2) / n, from exact integers.
    let deviation = ((n * squares - sum * sum) as f64).sqrt() / n as f64;
    if mean != 0.0 {
        deviation / mean
    } else {
        0.0
    }
}

/// `len(_CONTRACTION.findall(text))`: `\b[A-Za-z]+'(?:t|re|ve|ll|d|s|m)\b`, ignoring case.
fn count_contractions(text: &str) -> usize {
    let chars: Vec<char> = text.chars().collect();
    let at = |start: usize| -> Option<usize> {
        if !at_boundary(&chars, start) || !chars.get(start).is_some_and(|&c| is_letter_ci(c)) {
            return None;
        }
        let mut j = start;
        while chars.get(j).is_some_and(|&c| is_letter_ci(c)) {
            j += 1;
        }
        if chars.get(j) != Some(&'\'') {
            return None;
        }
        ["t", "re", "ve", "ll", "d", "s", "m"]
            .iter()
            .find(|suffix| {
                matches_ci(&chars, j + 1, suffix) && at_boundary(&chars, j + 1 + suffix.len())
            })
            .map(|suffix| j + 1 + suffix.len())
    };
    let mut count = 0;
    let mut i = 0;
    while i < chars.len() {
        match at(i) {
            Some(end) => {
                count += 1;
                i = end;
            }
            None => i += 1,
        }
    }
    count
}

/// `len(_TRIAD.findall(text))`: `\b[\w-]+,\s+[\w-]+,\s+(?:and|or)\s+[\w-]+\b`, ignoring case.
fn count_triads(text: &str) -> usize {
    let chars: Vec<char> = text.chars().collect();
    let n = chars.len();
    let in_word = |c: char| is_word(c) || c == '-';
    let run_end = |from: usize| {
        let mut j = from;
        while j < n && in_word(chars[j]) {
            j += 1;
        }
        j
    };
    let skip_space = |from: usize| {
        let mut j = from;
        while j < n && is_space(chars[j]) {
            j += 1;
        }
        j
    };
    let triad_at = |start: usize| -> Option<usize> {
        if !at_boundary(&chars, start) || start >= n || !in_word(chars[start]) {
            return None;
        }
        let first = run_end(start);
        if chars.get(first) != Some(&',') {
            return None;
        }
        let second_start = skip_space(first + 1);
        if second_start == first + 1 {
            return None;
        }
        let second = run_end(second_start);
        if second == second_start || chars.get(second) != Some(&',') {
            return None;
        }
        let conjunction = skip_space(second + 1);
        if conjunction == second + 1 {
            return None;
        }
        let word_end = if matches_ci(&chars, conjunction, "and") {
            conjunction + 3
        } else if matches_ci(&chars, conjunction, "or") {
            conjunction + 2
        } else {
            return None;
        };
        let third_start = skip_space(word_end);
        if third_start == word_end {
            return None;
        }
        let third = run_end(third_start);
        // `[\w-]+\b` backtracks to the longest run that ends on a word boundary.
        (third_start + 1..=third)
            .rev()
            .find(|&end| at_boundary(&chars, end))
    };
    let mut count = 0;
    let mut i = 0;
    while i < n {
        match triad_at(i) {
            Some(end) => {
                count += 1;
                i = end;
            }
            None => i += 1,
        }
    }
    count
}

/// `len(_WE.findall(text))`: `\b[Ww]e\b`.
fn count_we(text: &str) -> usize {
    let chars: Vec<char> = text.chars().collect();
    (0..chars.len())
        .filter(|&i| {
            matches!(chars[i], 'W' | 'w')
                && chars.get(i + 1) == Some(&'e')
                && at_boundary(&chars, i)
                && at_boundary(&chars, i + 2)
        })
        .count()
}

/// The measured features of one block of text.
#[derive(Debug, Clone)]
pub(crate) struct Signals {
    sentence_length_cv: f64,
    mean_sentence_words: f64,
    top_opening: String,
    top_opening_share: f64,
    formulaic_opening_share: f64,
    stock_phrases: usize,
    contractions_per_1000: f64,
    triads: usize,
    we_per_100_words: f64,
    numeric_word_share: f64,
    subordinate_sentence_share: f64,
    punctuation_marks: usize,
}

impl Signals {
    fn to_value(&self) -> Value {
        json!({
            "sentence_length_cv": self.sentence_length_cv,
            "mean_sentence_words": self.mean_sentence_words,
            "top_opening": self.top_opening,
            "top_opening_share": self.top_opening_share,
            "formulaic_opening_share": self.formulaic_opening_share,
            "stock_phrases": self.stock_phrases,
            "contractions_per_1000": self.contractions_per_1000,
            "triads": self.triads,
            "we_per_100_words": self.we_per_100_words,
            "numeric_word_share": self.numeric_word_share,
            "subordinate_sentence_share": self.subordinate_sentence_share,
            "punctuation_marks": self.punctuation_marks,
        })
    }
}

/// `_score_text`'s result; `signals` is empty for text too short to judge.
#[derive(Debug, Clone)]
pub(crate) struct Scored {
    pub risk: f64,
    pub words: usize,
    pub sentences: usize,
    pub signals: Option<Signals>,
}

impl Scored {
    #[cfg(test)]
    fn to_value(&self) -> Value {
        json!({
            "risk": self.risk,
            "words": self.words,
            "sentences": self.sentences,
            "signals": self.signals.as_ref().map_or_else(|| json!({}), Signals::to_value),
        })
    }
}

pub(crate) fn score_text(text: &str) -> Scored {
    let word_list = words(text);
    let sentence_list = sentences(text);
    let lengths: Vec<usize> = sentence_list.iter().map(|s| words(s).len()).collect();
    let word_count = word_list.len();
    let low = text.to_lowercase();

    if sentence_list.len() < 3 || word_count < 30 {
        return Scored {
            risk: 0.0,
            words: word_count,
            sentences: sentence_list.len(),
            signals: None,
        };
    }
    let sentence_count = sentence_list.len();

    let sentence_cv = cv(&lengths);
    let mean_length =
        fsum(&lengths.iter().map(|&l| l as f64).collect::<Vec<_>>()) / lengths.len() as f64;

    // The most common first word, the first seen among ties.
    let mut openings: Vec<(String, usize)> = Vec::new();
    for sentence in &sentence_list {
        let first = words(sentence).into_iter().next().unwrap_or_default();
        match openings.iter_mut().find(|(word, _)| *word == first) {
            Some((_, count)) => *count += 1,
            None => openings.push((first, 1)),
        }
    }
    let mut top = &openings[0];
    for candidate in &openings {
        if candidate.1 > top.1 {
            top = candidate;
        }
    }
    let (top_opening, top_count) = (top.0.clone(), top.1);
    let opener_share = share(top_count as f64, sentence_count as f64);

    let formulaic = sentence_list
        .iter()
        .filter(|s| {
            let lowered = s.to_lowercase();
            FORMULAIC_OPENERS.iter().any(|p| lowered.starts_with(p))
        })
        .count();
    let stock = STOCK.iter().filter(|phrase| low.contains(*phrase)).count();
    let contractions = count_contractions(text);
    let triads = count_triads(text);
    let we_share = share(count_we(text) as f64, 1.0f64.max(word_count as f64 / 100.0));
    let digits = share(
        word_list
            .iter()
            .filter(|w| w.chars().any(|c| c.is_ascii_digit()))
            .count() as f64,
        word_count as f64,
    );
    let subordinators = sentence_list
        .iter()
        .filter(|sentence| {
            let padded = format!(" {} ", sentence.to_lowercase());
            SUBORDINATORS.iter().any(|marker| padded.contains(marker))
        })
        .count();
    let punctuation = text
        .chars()
        .filter(|c| matches!(c, ';' | ':' | '—' | '–' | '(' | ')' | '?' | '!'))
        .count();

    let mut risk = 0.10;
    if sentence_cv < 0.24 {
        risk += 0.22;
    } else if sentence_cv < 0.32 {
        risk += 0.12;
    } else if sentence_cv > 0.55 {
        risk -= 0.08;
    }
    if (12.0..=22.0).contains(&mean_length) {
        risk += 0.06;
    }
    if opener_share >= 0.35 {
        risk += 0.18;
    } else if opener_share >= 0.24 {
        risk += 0.09;
    }
    if share(formulaic as f64, sentence_count as f64) >= 0.45 {
        risk += 0.12;
    }
    risk += 0.18f64.min(0.03 * stock as f64);
    if contractions == 0 && word_count >= 150 {
        risk += 0.08;
    } else if share(contractions as f64, word_count as f64) >= 0.004 {
        risk -= 0.05;
    }
    if triads > 0 && word_count >= 150 {
        risk += 0.10f64.min(0.03 * triads as f64);
    }
    if we_share >= 1.6 {
        risk += 0.07;
    }
    if digits == 0.0 && word_count >= 200 {
        risk += 0.05;
    } else if digits >= 0.015 {
        risk -= 0.05;
    }
    if word_count >= 100 {
        // Formal academic prose can be plain, but a whole passage with no semicolon, dash,
        // bracket, question or exclamation is a machine's punctuation palette.
        if punctuation == 0 {
            risk += 0.15;
        } else if share(punctuation as f64, word_count as f64 / 100.0) >= 0.3 {
            risk -= 0.04;
        }
        let subordinate_share = share(subordinators as f64, sentence_count as f64);
        if subordinate_share < 0.25 {
            risk += 0.12;
        } else if subordinate_share < 0.4 {
            risk += 0.06;
        }
    }

    Scored {
        risk: round_to(clamp(risk), 3),
        words: word_count,
        sentences: sentence_count,
        signals: Some(Signals {
            sentence_length_cv: round_to(sentence_cv, 3),
            mean_sentence_words: round_to(mean_length, 1),
            top_opening,
            top_opening_share: round_to(opener_share, 3),
            formulaic_opening_share: round_to(share(formulaic as f64, sentence_count as f64), 3),
            stock_phrases: stock,
            contractions_per_1000: round_to(
                share(contractions as f64, word_count as f64) * 1000.0,
                2,
            ),
            triads,
            we_per_100_words: round_to(we_share, 2),
            numeric_word_share: round_to(digits, 3),
            subordinate_sentence_share: round_to(
                share(subordinators as f64, sentence_count as f64),
                3,
            ),
            punctuation_marks: punctuation,
        }),
    }
}

/// One editable block of a document, with its risk and the reasons behind it.
#[derive(Debug, Clone)]
pub(crate) struct Paragraph {
    pub index: usize,
    pub text: String,
    pub risk: f64,
    pub words: usize,
    pub reasons: Vec<String>,
}

/// The document risk and a per-paragraph triage list.
#[derive(Debug, Clone)]
pub(crate) struct Detection {
    pub risk: f64,
    pub verdict: &'static str,
    signals: Option<Signals>,
    words: usize,
    sentences: usize,
    pub paragraphs: Vec<Paragraph>,
}

impl Detection {
    fn to_value(&self) -> Value {
        let paragraphs: Vec<Value> = self
            .paragraphs
            .iter()
            .map(|p| {
                json!({
                    "index": p.index,
                    "text": p.text,
                    "risk": p.risk,
                    "words": p.words,
                    "reasons": p.reasons,
                })
            })
            .collect();
        let mut out = Map::new();
        out.insert("risk".into(), json!(self.risk));
        out.insert("verdict".into(), json!(self.verdict));
        out.insert(
            "signals".into(),
            self.signals
                .as_ref()
                .map_or_else(|| json!({}), Signals::to_value),
        );
        out.insert("words".into(), json!(self.words));
        out.insert("sentences".into(), json!(self.sentences));
        out.insert("paragraphs".into(), Value::Array(paragraphs));
        out.insert("note".into(), json!(NOTE));
        Value::Object(out)
    }
}

/// Why a block was picked, from its own signals (a block too short to measure has none, so
/// "no contractions" is all it can say).
fn reasons_for(signals: Option<&Signals>) -> Vec<String> {
    let mut reasons = Vec::new();
    if signals.is_some_and(|s| s.sentence_length_cv < 0.28) {
        reasons.push("even sentence lengths".to_string());
    }
    if let Some(s) = signals.filter(|s| s.top_opening_share >= 0.3) {
        reasons.push(format!("repeated opening “{}”", s.top_opening));
    }
    if let Some(s) = signals.filter(|s| s.stock_phrases > 0) {
        reasons.push(format!("{} stock phrase(s)", s.stock_phrases));
    }
    if signals.is_none_or(|s| s.contractions_per_1000 == 0.0) {
        reasons.push("no contractions".to_string());
    }
    if let Some(s) = signals.filter(|s| s.triads > 0) {
        reasons.push(format!("{} triad(s)", s.triads));
    }
    reasons
}

pub(crate) fn analyse(markdown: &str) -> Detection {
    let document = score_text(markdown);
    let mut paragraphs = Vec::new();
    for block in blocks(markdown) {
        if !block.editable {
            continue;
        }
        let local = score_text(&block.text);
        if local.sentences < 3 {
            continue;
        }
        // Short paragraphs are noisy on their own; lean on the document when a block is too
        // small to judge.
        let weight = 1.0f64.min(local.words as f64 / 120.0);
        let risk =
            clamp(local.risk * (0.55 + 0.45 * weight) + document.risk * (0.45 - 0.45 * weight));
        paragraphs.push(Paragraph {
            index: block.index,
            reasons: reasons_for(local.signals.as_ref()),
            text: block.text,
            risk: round_to(risk, 3),
            words: local.words,
        });
    }
    paragraphs.sort_by(|a, b| b.risk.total_cmp(&a.risk));

    let mut risk = document.risk;
    if !paragraphs.is_empty() {
        // The document average hides one or two very mechanical paragraphs; weight the worst
        // quartile so triage has something to act on.
        let take = (paragraphs.len() / 4).max(1);
        let worst_risks: Vec<f64> = paragraphs[..take].iter().map(|p| p.risk).collect();
        let worst = fsum(&worst_risks) / take as f64;
        risk = round_to(clamp(0.65 * risk + 0.35 * worst), 3);
    }

    Detection {
        risk,
        verdict: verdict(risk),
        signals: document.signals,
        words: document.words,
        sentences: document.sentences,
        paragraphs,
    }
}

/// The document risk (0-1), verdict, signals and a per-paragraph triage list.
///
/// Paragraph entries carry the reasons that raised them, so a correction pass (or a reader)
/// can see why a block was chosen.
pub fn detect(markdown: &str) -> Value {
    analyse(markdown).to_value()
}

fn verdict(risk: f64) -> &'static str {
    if risk >= 0.75 {
        "high"
    } else if risk >= 0.55 {
        "elevated"
    } else if risk >= 0.35 {
        "mixed"
    } else {
        "low"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::prose::parity::{assert_same, cases};

    #[test]
    fn split_prose_blocks_match_python() {
        let all = cases("aidetect", "split_prose_blocks");
        assert!(all.len() >= 40);
        for case in all {
            let text = case["args"][0].as_str().unwrap();
            assert_same(text, &split_prose_blocks(text), &case["out"]);
        }
    }

    #[test]
    fn sentences_and_words_match_python() {
        let all = cases("aidetect", "_sentences");
        assert!(all.len() >= 30);
        for case in all {
            let text = case["args"][0].as_str().unwrap();
            assert_same(text, &json!(sentences(text)), &case["out"]["sentences"]);
            assert_same(text, &json!(words(text)), &case["out"]["words"]);
        }
    }

    #[test]
    fn pattern_counts_match_python() {
        let all = cases("aidetect", "_counts");
        assert!(all.len() >= 60);
        for case in all {
            let text = case["args"][0].as_str().unwrap();
            let want = &case["out"];
            assert_eq!(
                count_contractions(text) as u64,
                want["contractions"].as_u64().unwrap(),
                "{text:?}"
            );
            assert_eq!(
                count_triads(text) as u64,
                want["triads"].as_u64().unwrap(),
                "{text:?}"
            );
            assert_eq!(
                count_we(text) as u64,
                want["we"].as_u64().unwrap(),
                "{text:?}"
            );
        }
    }

    #[test]
    fn score_text_matches_python() {
        let all = cases("aidetect", "_score_text");
        assert!(all.len() >= 70);
        for case in all {
            let text = case["args"][0].as_str().unwrap();
            assert_same(text, &score_text(text).to_value(), &case["out"]);
        }
    }

    #[test]
    fn detect_matches_python() {
        let all = cases("aidetect", "detect");
        assert!(all.len() >= 60);
        for case in all {
            let text = case["args"][0].as_str().unwrap();
            assert_same(text, &detect(text), &case["out"]);
        }
    }

    #[test]
    fn verdict_matches_python() {
        for case in cases("aidetect", "_verdict") {
            let risk = case["args"][0].as_f64().unwrap();
            assert_eq!(verdict(risk), case["out"].as_str().unwrap(), "{risk}");
        }
    }
}
