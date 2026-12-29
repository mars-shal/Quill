//! A writing-style profile measured from samples, on this machine and without AI.
//!
//! [`analyze`] counts how the samples are written (sentence length, contractions, person,
//! adverbs, passive voice, dashes, vocabulary) and turns the counts into the profile shape
//! `workspace::style_instructions` reads: `{"voice", "rules", "avoid", "traits"}`, plus the
//! measurements under `stats`. The same samples always give the same profile.

#[cfg(test)]
mod tests;
mod text;

use crate::error::{AppError, AppResult};
use serde_json::{json, Value};
use std::collections::HashMap;
use text::{is_adverb, is_contraction, tally, FIRST, HEDGES, SECOND};

fn mean(values: &[usize]) -> f64 {
    values.iter().sum::<usize>() as f64 / values.len().max(1) as f64
}

fn spread(values: &[usize]) -> f64 {
    let m = mean(values);
    (values.iter().map(|&v| (v as f64 - m).powi(2)).sum::<f64>() / values.len().max(1) as f64)
        .sqrt()
}

/// Maps `x` from `lo..hi` onto `0..1`.
fn scale(x: f64, lo: f64, hi: f64) -> f64 {
    ((x - lo) / (hi - lo)).clamp(0.0, 1.0)
}

fn round2(x: f64) -> f64 {
    (x * 100.0).round() / 100.0
}

fn average(parts: &[f64]) -> f64 {
    parts.iter().sum::<f64>() / parts.len() as f64
}

fn level(x: f64, low: &'static str, middle: &'static str, high: &'static str) -> &'static str {
    if x < 0.4 {
        low
    } else if x > 0.6 {
        high
    } else {
        middle
    }
}

/// A style profile found from `samples`: measured `stats`, `traits` from 0 to 1 (formality,
/// warmth, density, directness) and a suggested `voice`, `rules` and `avoid`. Samples with
/// no words give an empty profile.
pub fn analyze(samples: &[String]) -> Value {
    let t = tally(samples);
    let total = t.words.len() as f64;
    if total == 0.0 {
        return json!({ "voice": "", "rules": [], "avoid": [], "traits": {}, "stats": { "words": 0 } });
    }
    let sentences = t.sentence_words.len() as f64;
    let per100 = |n: usize| n as f64 * 100.0 / total;
    // "I'd" and "you'll" count by the word before the apostrophe.
    let count = |list: &[&str]| {
        t.words
            .iter()
            .filter(|w| list.contains(&w.split('\'').next().unwrap_or_default()))
            .count()
    };
    let (sentence_mean, sentence_sd) = (mean(&t.sentence_words), spread(&t.sentence_words));
    let word_length = t.words.iter().map(|w| w.chars().count()).sum::<usize>() as f64 / total;
    let contractions = per100(t.words.iter().filter(|w| is_contraction(w)).count());
    let person = per100(count(&FIRST) + count(&SECOND));
    let you = per100(count(&SECOND));
    let adverbs = per100(t.words.iter().filter(|w| is_adverb(w)).count());
    let hedges = per100(count(&HEDGES));
    let (questions, exclamations, passive) = (
        t.questions as f64 / sentences,
        t.exclamations as f64 / sentences,
        t.passive as f64 / sentences,
    );
    let unique = t
        .words
        .iter()
        .collect::<std::collections::BTreeSet<_>>()
        .len() as f64;
    let richness = unique / total.sqrt();

    let formality = average(&[
        1.0 - scale(contractions, 0.0, 4.0),
        1.0 - scale(person, 0.0, 8.0),
        scale(word_length, 4.0, 5.2),
        scale(sentence_mean, 10.0, 24.0),
        1.0 - scale(questions, 0.0, 0.3),
    ]);
    let warmth = average(&[
        scale(person, 0.0, 10.0),
        scale(contractions, 0.0, 4.0),
        scale(exclamations, 0.0, 0.2),
        scale(questions, 0.0, 0.3),
    ]);
    let density = average(&[
        scale(sentence_mean, 8.0, 28.0),
        scale(word_length, 4.0, 5.4),
        scale(richness, 5.0, 11.0),
    ]);
    let directness = average(&[
        1.0 - scale(passive, 0.0, 0.35),
        1.0 - scale(adverbs, 0.0, 6.0),
        1.0 - scale(sentence_mean, 10.0, 30.0),
        1.0 - scale(hedges, 0.0, 3.0),
    ]);

    let voice = format!(
        "A {}, {} voice with {} sentences, written {}.",
        level(formality, "conversational", "balanced", "formal"),
        level(warmth, "reserved", "measured", "warm"),
        level(density, "short, plain", "medium-length", "long, dense"),
        level(
            directness,
            "with care and qualification",
            "plainly",
            "directly"
        ),
    );
    let mut rules = vec![
        format!(
            "Keep sentences around {:.0} words, between about {:.0} and {:.0}.",
            sentence_mean,
            (sentence_mean - sentence_sd).max(3.0),
            sentence_mean + sentence_sd
        ),
        format!(
            "Keep paragraphs near {:.0} words.",
            mean(&t.paragraph_words)
        ),
        if contractions >= 1.5 {
            "Use contractions freely."
        } else {
            "Write out contractions in full."
        }
        .to_string(),
    ];
    if you >= 1.0 {
        rules.push("Speak to the reader as \"you\".".into());
    }
    if questions >= 0.05 {
        rules.push("Ask the reader a question now and then.".into());
    }
    let mut avoid = Vec::new();
    if passive < 0.1 {
        avoid.push("Passive voice.".to_string());
    }
    if adverbs < 1.5 {
        avoid.push("Adverbs ending in -ly.".into());
    }
    if hedges < 0.5 {
        avoid.push("Hedging words such as maybe, perhaps and somewhat.".into());
    }
    if t.semicolons == 0 {
        avoid.push("Semicolons.".into());
    }
    if t.dashes == 0 {
        avoid.push("Em and en dashes.".into());
    }
    avoid.push(format!(
        "Sentences longer than {:.0} words.",
        sentence_mean + 2.0 * sentence_sd
    ));

    json!({
        "voice": voice,
        "rules": rules,
        "avoid": avoid,
        "traits": {
            "formality": round2(formality),
            "warmth": round2(warmth),
            "density": round2(density),
            "directness": round2(directness),
        },
        "stats": {
            "samples": samples.len(),
            "words": t.words.len(),
            "sentences": t.sentence_words.len(),
            "paragraphs": t.paragraph_words.len(),
            "sentence_length_mean": round2(sentence_mean),
            "sentence_length_spread": round2(sentence_sd),
            "words_per_paragraph": round2(mean(&t.paragraph_words)),
            "average_word_length": round2(word_length),
            "contractions_per_100_words": round2(contractions),
            "question_share": round2(questions),
            "first_and_second_person_per_100_words": round2(person),
            "adverbs_per_100_words": round2(adverbs),
            "passive_share": round2(passive),
            "dashes_per_1000_words": round2(t.dashes as f64 * 1000.0 / total),
            "semicolons_per_1000_words": round2(t.semicolons as f64 * 1000.0 / total),
            "vocabulary_richness": round2(richness),
        },
    })
}

// --- Writing profile ---------------------------------------------------------------------
// A port of `profile` and `profile_prompt` in utilis/style.py (and the `/profile` route that
// calls them), kept byte-for-byte compatible with the sidecar: the same measurements, the
// same rounding, the same prompt text. Python's `re` is matched by hand below, so the
// helpers work on `char`s (Python indexes by code point) and follow the regexes they replace.

/// Stock transitions and model-flavoured phrases (`_STOCK`).
const STOCK: [&str; 21] = [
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
    "navigate the",
    "multifaceted",
    "underscores the importance",
    "seamless integration",
    "robust framework",
    "pivotal role",
];

/// Words that are not worth reporting as an opening or a favourite (`_STOP`).
const STOP: &[&str] = &[
    "the", "a", "an", "and", "or", "but", "if", "then", "than", "that", "this", "these", "those",
    "is", "are", "was", "were", "be", "been", "being", "to", "of", "in", "on", "for", "with", "as",
    "at", "by", "from", "it", "its", "we", "our", "you", "your", "i", "my", "me", "they", "their",
    "he", "she", "his", "her", "not", "no", "do", "does", "did", "have", "has", "had",
];

/// Python's `\s` and `str.strip()`: Unicode white space plus the separators 0x1c to 0x1f.
fn is_py_space(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

/// Python's `\w` (and so `\b`). Rust also counts a few thousand combining marks as
/// alphanumeric that Python does not; that only moves a `\b` next to such a mark.
fn is_py_word(c: char) -> bool {
    c == '_' || c.is_alphanumeric()
}

fn word_boundary(chars: &[char], at: usize) -> bool {
    let before = at > 0 && is_py_word(chars[at - 1]);
    let after = chars.get(at).is_some_and(|&c| is_py_word(c));
    before != after
}

/// `c` matches the lowercase ASCII `letter` under `re.IGNORECASE`, which also folds
/// \u{17f} to s, \u{130} and \u{131} to i, and the Kelvin sign to k.
pub(crate) fn fold_eq(c: char, letter: char) -> bool {
    c.eq_ignore_ascii_case(&letter)
        || match letter {
            's' => c == '\u{17f}',
            'i' => matches!(c, '\u{130}' | '\u{131}'),
            'k' => c == '\u{212a}',
            _ => false,
        }
}

/// `[A-Za-z]` under `re.IGNORECASE`.
pub(crate) fn is_letter_ci(c: char) -> bool {
    c.is_ascii_alphabetic() || matches!(c, '\u{130}' | '\u{131}' | '\u{17f}' | '\u{212a}')
}

/// `literal` (lowercase) occurs at `at`, ignoring case the way `re.IGNORECASE` does.
pub(crate) fn matches_ci(chars: &[char], at: usize, literal: &str) -> bool {
    literal
        .chars()
        .enumerate()
        .all(|(i, l)| chars.get(at + i).is_some_and(|&c| fold_eq(c, l)))
}

/// Python's `round(x, digits)`: the correctly rounded decimal, ties to even.
pub(crate) fn round_to(x: f64, digits: usize) -> f64 {
    format!("{x:.digits$}").parse().unwrap_or(x)
}

/// `re.sub("open.*?close", " ", text, flags=S|I)` for each `(open, close)` pair, tried in order
/// at every position.
fn replace_spans(chars: &[char], pairs: &[(&str, &str)]) -> Vec<char> {
    let mut out = Vec::with_capacity(chars.len());
    let mut i = 0;
    'scan: while i < chars.len() {
        for (open, close) in pairs {
            let from = i + open.chars().count();
            if !matches_ci(chars, i, open) {
                continue;
            }
            if let Some(at) = (from..chars.len()).find(|&j| matches_ci(chars, j, close)) {
                out.push(' ');
                i = at + close.chars().count();
                continue 'scan;
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

/// `re.sub(r"<[^>]+>", " ", text)`.
fn replace_tags(chars: &[char]) -> Vec<char> {
    let mut out = Vec::with_capacity(chars.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '<' {
            if let Some(len) = chars[i + 1..]
                .iter()
                .position(|&c| c == '>')
                .filter(|&n| n > 0)
            {
                out.push(' ');
                i += len + 2;
                continue;
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

/// `re.sub(r"^#{1,6}\s+.*$", "", text, flags=re.M)`: a heading line, and any blank lines the
/// `\s+` swallows before the text that the `.*` then takes.
fn drop_headings(chars: &[char]) -> Vec<char> {
    let mut out = Vec::with_capacity(chars.len());
    let mut i = 0;
    while i < chars.len() {
        if i == 0 || chars[i - 1] == '\n' {
            let hashes = chars[i..].iter().take_while(|&&c| c == '#').count();
            if (1..=6).contains(&hashes) && chars.get(i + hashes).is_some_and(|&c| is_py_space(c)) {
                let mut end = i + hashes;
                while end < chars.len() && is_py_space(chars[end]) {
                    end += 1;
                }
                while end < chars.len() && chars[end] != '\n' {
                    end += 1;
                }
                i = end;
                continue;
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

/// Strips HTML and code fences before measuring prose (`_plain`).
fn plain(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let chars = replace_spans(&chars, &[("<script", "</script>"), ("<style", "</style>")]);
    let chars = replace_spans(&replace_tags(&chars), &[("```", "```")]);
    let text: String = chars.into_iter().collect();
    text.split(is_py_space)
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// `re.findall(r"[A-Za-z0-9']+", text)`.
fn word_runs(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '\''))
        .filter(|run| !run.is_empty())
}

/// `_words`: the lowercased word runs of `text`.
fn prose_words(text: &str) -> Vec<String> {
    word_runs(&text.to_lowercase()).map(String::from).collect()
}

/// `_sentences`: runs ending in `.`, `!` or `?` (and closing quotes) with at least three
/// words, outside code and heading lines.
fn prose_sentences(text: &str) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    let chars = replace_spans(&chars, &[("```", "```")]);
    let chars = drop_headings(&replace_spans(&chars, &[("`", "`")]));
    let is_end = |c: char| matches!(c, '.' | '!' | '?');
    let is_close = |c: char| matches!(c, '"' | '\'' | '\u{201d}' | '\u{2019}' | ')' | ']');
    let (mut out, mut i) = (Vec::new(), 0);
    while i < chars.len() {
        if is_end(chars[i]) {
            i += 1;
            continue;
        }
        let mut end = i;
        while end < chars.len() && !is_end(chars[end]) {
            end += 1;
        }
        if end == chars.len() {
            break;
        }
        while end < chars.len() && is_end(chars[end]) {
            end += 1;
        }
        while end < chars.len() && is_close(chars[end]) {
            end += 1;
        }
        let sentence: String = chars[i..end].iter().collect();
        if word_runs(&sentence).count() >= 3 {
            out.push(sentence.trim_matches(is_py_space).to_string());
        }
        i = end;
    }
    out
}

/// `_paragraphs`: blocks split at blank lines (`\n\s*\n`), without headings and quotes.
fn prose_paragraphs(text: &str) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    let (mut blocks, mut start, mut i) = (Vec::new(), 0, 0);
    while i < chars.len() {
        if chars[i] == '\n' {
            let mut run = i + 1;
            while run < chars.len() && is_py_space(chars[run]) {
                run += 1;
            }
            if let Some(last) = (i + 1..run).rev().find(|&k| chars[k] == '\n') {
                blocks.push(chars[start..i].iter().collect::<String>());
                (start, i) = (last + 1, last + 1);
                continue;
            }
        }
        i += 1;
    }
    blocks.push(chars[start..].iter().collect());
    blocks
        .into_iter()
        .map(|block| block.trim_matches(is_py_space).to_string())
        .filter(|block| {
            let hashes = block.chars().take_while(|&c| c == '#').count();
            let heading =
                (1..=6).contains(&hashes) && block.chars().nth(hashes).is_some_and(is_py_space);
            !block.is_empty() && !heading && !block.starts_with('>')
        })
        .collect()
}

/// `_coefficient_of_variation`: population standard deviation over the mean. The deviation
/// comes from exact integer sums, as `statistics.pstdev` computes it.
fn variation(values: &[usize]) -> f64 {
    if values.len() < 2 {
        return 0.0;
    }
    let n = values.len() as u128;
    let sum: u128 = values.iter().map(|&v| v as u128).sum();
    let squares: u128 = values.iter().map(|&v| (v as u128).pow(2)).sum();
    let mean = sum as f64 / n as f64;
    if mean <= 0.0 {
        return 0.0;
    }
    ((n * squares - sum * sum) as f64).sqrt() / n as f64 / mean
}

/// Items counted in first-seen order, then ranked by count (stable), at most `limit` of them.
fn ranked(items: impl Iterator<Item = String>, limit: usize) -> Vec<(String, usize)> {
    let mut index: HashMap<String, usize> = HashMap::new();
    let mut counts: Vec<(String, usize)> = Vec::new();
    for item in items {
        if let Some(&at) = index.get(&item) {
            counts[at].1 += 1;
        } else {
            index.insert(item.clone(), counts.len());
            counts.push((item, 1));
        }
    }
    counts.sort_by(|a, b| b.1.cmp(&a.1));
    counts.truncate(limit);
    counts
}

/// The score and verdict of `analyse` in utilis/style.py for `text`, which has `sentences`,
/// `paragraphs`, `word_count` words and `stock` stock phrases.
///
/// Python raises a `TypeError` (`len(long)` on an int) in the branch that finds most
/// sentences long, so the sidecar answers such text with a 502. The port applies the
/// penalty that branch was written for and carries on.
fn natural_voice(
    sentences: &[String],
    lengths: &[usize],
    paragraphs: &[String],
    word_count: usize,
    stock: usize,
) -> (i32, &'static str) {
    let total = sentences.len().max(1) as f64;
    let openings = sentences
        .iter()
        .filter_map(|s| prose_words(s).into_iter().next());
    let top_share = ranked(openings, usize::MAX)
        .into_iter()
        .filter(|(_, n)| *n >= 3 && *n as f64 / total >= 0.2)
        .min_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)))
        .map(|(_, n)| round_to(n as f64 / total, 3));
    let paragraph_lengths: Vec<usize> = paragraphs.iter().map(|p| prose_words(p).len()).collect();

    let mut score = 100;
    let sentence_cv = variation(lengths);
    if lengths.len() >= 8 {
        if sentence_cv < 0.25 {
            score -= 20;
        } else if sentence_cv < 0.38 {
            score -= 8;
        }
    }
    if variation(&paragraph_lengths) < 0.22 && paragraph_lengths.len() >= 4 {
        score -= 10;
    }
    if let Some(share) = top_share {
        score -= if share >= 0.35 { 20 } else { 10 };
    }
    if stock > 0 {
        score -= (5 * stock as i32).min(30);
    }
    let long = lengths.iter().filter(|&&n| n >= 35).count();
    if word_count > 0 && long as f64 / total >= 0.55 {
        score -= 8;
    }
    if stock >= 4 {
        score = score.min(55);
    } else if stock >= 2 {
        score = score.min(75);
    }
    if top_share.is_some_and(|share| share >= 0.35) {
        score = score.min(70);
    }
    let score = score.clamp(0, 100);
    let verdict = match score {
        80.. => "natural",
        60.. => "mixed",
        _ => "robotic",
    };
    (score, verdict)
}

/// Counts `\b[A-Za-z]+'(?:t|s|re|ve|ll|d|m)\b` matches, ignoring case.
fn count_contractions(chars: &[char]) -> usize {
    let (mut count, mut i) = (0, 0);
    while i < chars.len() {
        if word_boundary(chars, i) && is_letter_ci(chars[i]) {
            let mut stem = i;
            while stem < chars.len() && is_letter_ci(chars[stem]) {
                stem += 1;
            }
            if chars.get(stem) == Some(&'\'') {
                let end = ["t", "s", "re", "ve", "ll", "d", "m"]
                    .iter()
                    .find_map(|suffix| {
                        let end = stem + 1 + suffix.len();
                        (matches_ci(chars, stem + 1, suffix) && word_boundary(chars, end))
                            .then_some(end)
                    });
                if let Some(end) = end {
                    count += 1;
                    i = end;
                    continue;
                }
            }
        }
        i += 1;
    }
    count
}

/// Counts `\b(?:I|we|our|my|us)\b` matches, ignoring case.
fn count_first_person(chars: &[char]) -> usize {
    let (mut count, mut i) = (0, 0);
    while i < chars.len() {
        let end = if word_boundary(chars, i) {
            ["i", "we", "our", "my", "us"].iter().find_map(|word| {
                let end = i + word.len();
                (matches_ci(chars, i, word) && word_boundary(chars, end)).then_some(end)
            })
        } else {
            None
        };
        if let Some(end) = end {
            count += 1;
            i = end;
        } else {
            i += 1;
        }
    }
    count
}

/// A local writing profile built from the reader's own documents: rhythm, register,
/// punctuation and a handful of repeated openings and words. This is `profile` in
/// utilis/style.py, with the same keys, value types and rounding; the `/profile` route
/// serves it with [`profile_prompt`] (see [`profile_response`]).
pub fn profile(texts: &[String]) -> Value {
    let cleaned: Vec<String> = texts
        .iter()
        .map(|text| plain(text))
        .filter(|text| !text.is_empty())
        .collect();
    let combined = cleaned.join("\n\n");
    let sentences = prose_sentences(&combined);
    let paragraphs = prose_paragraphs(&combined);
    let words = prose_words(&combined);
    let lengths: Vec<usize> = sentences.iter().map(|s| prose_words(s).len()).collect();
    let total_words = words.len().max(1);

    let chars: Vec<char> = combined.chars().collect();
    let count = |targets: &[char]| chars.iter().filter(|c| targets.contains(c)).count();
    let per_1000 = |n: usize| round_to(n as f64 * 1000.0 / total_words as f64, 2);
    let share = |n: usize| round_to(n as f64 / lengths.len().max(1) as f64, 3);

    let openings = sentences
        .iter()
        .filter_map(|s| prose_words(s).into_iter().next())
        .filter(|first| !STOP.contains(&first.as_str()));
    let vocabulary = words
        .iter()
        .filter(|word| word.len() >= 5 && !STOP.contains(&word.as_str()))
        .cloned();
    let pairs = |ranked: Vec<(String, usize)>| -> Vec<Value> {
        ranked
            .into_iter()
            .map(|(word, count)| json!({ "word": word, "count": count }))
            .collect()
    };

    let lower = combined.to_lowercase();
    let stock: Vec<&str> = STOCK
        .iter()
        .copied()
        .filter(|p| lower.contains(p))
        .collect();
    let (score, verdict) =
        natural_voice(&sentences, &lengths, &paragraphs, words.len(), stock.len());
    json!({
        "documents": cleaned.len(),
        "words": total_words,
        "sentences": sentences.len(),
        "paragraphs": paragraphs.len(),
        "mean_sentence_words": if lengths.is_empty() { json!(0) } else { json!(round_to(mean(&lengths), 1)) },
        "sentence_length_cv": round_to(variation(&lengths), 3),
        "short_sentence_share": share(lengths.iter().filter(|&&n| n <= 10).count()),
        "long_sentence_share": share(lengths.iter().filter(|&&n| n >= 35).count()),
        "contractions_per_1000_words": per_1000(count_contractions(&chars)),
        "first_person_per_1000_words": per_1000(count_first_person(&chars)),
        "semicolons_per_1000_words": per_1000(count(&[';'])),
        "dashes_per_1000_words": per_1000(count(&['\u{2014}', '\u{2013}'])),
        "parentheses_per_1000_words": per_1000(count(&['('])),
        "favourite_openings": pairs(ranked(openings, 6)),
        "frequent_words": pairs(ranked(vocabulary, 12)),
        "stock_phrases": stock,
        "natural_voice_score": score,
        "natural_voice_verdict": verdict,
    })
}

/// `bool(value)` in Python, for the JSON a profile arrives as.
fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64() != Some(0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

/// A compact style instruction derived from a saved [`profile`]; empty for an empty profile
/// (`profile_prompt` in utilis/style.py).
pub fn profile_prompt(data: &Value) -> String {
    if !data.get("words").is_some_and(truthy) {
        return String::new();
    }
    let number = |key: &str| data.get(key).and_then(Value::as_f64).unwrap_or(0.0);
    let list = |key: &str, field: &str, limit: usize| -> Vec<String> {
        data.get(key)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .take(limit)
            .map(|entry| {
                entry
                    .get(field)
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string()
            })
            .collect()
    };
    let mut bits = vec![
        "Match the writer's own style profile:".to_string(),
        format!(
            "average sentence length about {:.0} words; {:.0}% short sentences; {:.0}% long sentences.",
            number("mean_sentence_words"),
            number("short_sentence_share") * 100.0,
            number("long_sentence_share") * 100.0,
        ),
        format!(
            "Contractions {:.1} per 1,000 words; first person {:.1} per 1,000 words.",
            number("contractions_per_1000_words"),
            number("first_person_per_1000_words"),
        ),
    ];
    let openings = list("favourite_openings", "word", 4);
    if !openings.is_empty() {
        bits.push(format!("They often open with: {}.", openings.join(", ")));
    }
    let words = list("frequent_words", "word", 6);
    if !words.is_empty() {
        bits.push(format!("Words they use often: {}.", words.join(", ")));
    }
    let stock: Vec<&str> = data
        .get("stock_phrases")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .take(5)
        .collect();
    if !stock.is_empty() {
        bits.push(format!(
            "They avoid stock transitions: {}.",
            stock.join(", ")
        ));
    }
    bits.push("Do not invent facts or citations to imitate the style.".to_string());
    bits.join(" ")
}

/// What the sidecar's `/profile` route answers: `{"profile", "prompt"}` for the reader's
/// documents. Blank texts are dropped, then at most 50 texts of 20,000 characters each are
/// measured, enough for a useful profile without a long scan of a huge library.
pub fn profile_response(texts: &[String]) -> AppResult<Value> {
    if texts.is_empty() {
        return Err(AppError::Validation(
            "texts must be a non-empty list".into(),
        ));
    }
    let sample: Vec<String> = texts
        .iter()
        .filter(|text| !text.trim_matches(is_py_space).is_empty())
        .take(50)
        .map(|text| text.chars().take(20_000).collect())
        .collect();
    if sample.is_empty() {
        return Err(AppError::Validation("texts contained no content".into()));
    }
    let data = profile(&sample);
    let prompt = profile_prompt(&data);
    Ok(json!({ "profile": data, "prompt": prompt }))
}

#[cfg(test)]
mod profile_parity {
    use super::*;

    /// Inputs and the exact output of the real Python (`utilis.style`, and the `/profile`
    /// route's cleaning and sampling) for each of them.
    const CASES: &str = include_str!("../tests/fixtures/style_profile_cases.json");

    fn assert_same(path: &str, got: &Value, want: &Value) {
        match (got, want) {
            (Value::Number(g), Value::Number(w)) if w.is_f64() => {
                assert!(g.is_f64(), "{path}: Python has a float, got {g}");
                let (g, w) = (g.as_f64().unwrap(), w.as_f64().unwrap());
                assert!((g - w).abs() < 1e-9, "{path}: got {g}, Python {w}");
            }
            (Value::Array(g), Value::Array(w)) => {
                assert_eq!(
                    g.len(),
                    w.len(),
                    "{path}: length\n got {got}\n Python {want}"
                );
                for (i, (g, w)) in g.iter().zip(w).enumerate() {
                    assert_same(&format!("{path}[{i}]"), g, w);
                }
            }
            (Value::Object(g), Value::Object(w)) => {
                assert!(
                    g.keys().eq(w.keys()),
                    "{path}: keys\n got {got}\n Python {want}"
                );
                for (key, w) in w {
                    assert_same(&format!("{path}.{key}"), &g[key], w);
                }
            }
            _ => assert_eq!(got, want, "{path}"),
        }
    }

    fn fixture() -> Value {
        serde_json::from_str(CASES).expect("fixture is JSON")
    }

    fn texts_of(case: &Value) -> Vec<String> {
        case["texts"]
            .as_array()
            .expect("texts")
            .iter()
            .map(|t| t.as_str().expect("text").to_string())
            .collect()
    }

    #[test]
    fn profile_matches_python() {
        let fixture = fixture();
        let cases = fixture["profiles"].as_array().expect("profiles");
        assert!(cases.len() >= 8);
        for case in cases {
            let name = case["name"].as_str().expect("name");
            assert_same(name, &profile(&texts_of(case)), &case["profile"]);
        }
    }

    #[test]
    fn profile_prompt_matches_python() {
        let fixture = fixture();
        for case in fixture["profiles"].as_array().expect("profiles") {
            let name = case["name"].as_str().expect("name");
            let want = case["prompt"].as_str().expect("prompt");
            assert_eq!(profile_prompt(&case["profile"]), want, "{name}");
        }
        for case in fixture["prompts"].as_array().expect("prompts") {
            let want = case["prompt"].as_str().expect("prompt");
            assert_eq!(profile_prompt(&case["data"]), want, "{}", case["data"]);
        }
    }

    #[test]
    fn profile_response_matches_the_python_route() {
        let fixture = fixture();
        let cases = fixture["responses"].as_array().expect("responses");
        assert!(!cases.is_empty());
        for case in cases {
            let name = case["name"].as_str().expect("name");
            let got = profile_response(&texts_of(case)).expect(name);
            assert_same(name, &got, &case["response"]);
        }
    }

    #[test]
    fn profile_response_rejects_missing_and_blank_texts() {
        let message = |texts: &[String]| match profile_response(texts) {
            Err(AppError::Validation(message)) => message,
            other => panic!("expected a validation error, got {other:?}"),
        };
        assert_eq!(message(&[]), "texts must be a non-empty list");
        let blank = [" ".to_string(), "\n\t\u{a0}".to_string(), String::new()];
        assert_eq!(message(&blank), "texts contained no content");
    }

    #[test]
    fn mostly_long_sentences_cost_eight_points_where_python_raises() {
        let sentence = format!("{}.", ["word"; 40].join(" "));
        let data = profile(&[format!("{sentence} {sentence}")]);
        assert_eq!(data["long_sentence_share"], json!(1.0));
        assert_eq!(data["natural_voice_score"], json!(92));
        assert_eq!(data["natural_voice_verdict"], json!("natural"));
    }
}
