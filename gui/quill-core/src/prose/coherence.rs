//! Coherence scoring for generated prose (`utilis/coherence.py`).
//!
//! Small models fail in recognisable ways even when handed real, on-topic research: they
//! refuse outright, repeat a single token, or echo the writing prompt back as if it were
//! content. These signals are structural rather than tied to any one phrasing, so they
//! generalise when the model refuses in different words.
//!
//! Dictionary coverage is deliberately NOT used: UI chrome words like "confirm" and "save" are
//! valid dictionary entries, so it scored a bad document above clean prose.

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use regex::Regex;
use serde_json::{json, Map, Value};

use super::{py_float, py_repr_str};
use crate::style::round_to;
use crate::verify::{is_space, py_strip};

/// Structural refusal markers: first person combined with an apology or a statement of
/// incapability, plus meta-commentary about the assistant's own process. Kept loose.
const REFUSAL_PATTERN: &str = r#"\b(?:i|we)\s*(?:'m|'re|\s+am|\s+are)?\s*(?:so\s+|very\s+)?(?:sorry|afraid|unable|incapable)\b|\bi\s+(?:cannot|can't|can\s+not|am\s+unable\s+to|am\s+not\s+able\s+to)\b|\bas\s+an?\s+(?:ai|llm|language\s+model|assistant|chatbot)\b|\bi\s+(?:do\s+not|don't)\s+have\s+(?:the\s+)?(?:ability|access)\b|\bit'?s\s+(?:not\s+possible|outside\s+my|not\s+within\s+my|beyond\s+my)\b|\bi\s+was\s+(?:trained|designed|programmed)\s+to\b|\bi\s+(?:tried|attempted|struggled|will\s+try)\b|\bi\s+(?:hope|think|believe|guess)\s+(?:this|that|it)\s+(?:helps|is\s+helpful|works|makes\s+sense)\b|\b(?:please\s+)?(?:provide|clarify|specify|supply|share)\s+(?:more|additional|the|a)\s+(?:information|context|details|insight|perspective)\b"#;

/// Web/UI chrome vocabulary. Density-based, not presence-based.
const CHROME_PATTERN: &str = r#"\b(?:confirm|cancel|save|accept|reject|agree|delete|remove|submit|permission|permissions|unsubscribe|sign\s?in|log\s?in|sign\s?out|click|tap|button|dropdown|checkbox|username|password|email\s+address|kindle|preview|download\s+items|requesting|verifying|unconfirmed|bookmark|toolbar|browser|cookie|privacy\s+policy|terms\s+of\s+use|subscribe|subscription|inbox|draft)\b"#;

static REFUSAL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!("(?i){REFUSAL_PATTERN}")).expect("the refusal pattern compiles")
});
static CHROME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!("(?i){CHROME_PATTERN}")).expect("the chrome pattern compiles")
});

/// Thresholds calibrated against clean control prose versus observed bad output.
pub const TTR_FLOOR: f64 = 0.55;
pub const TOP_SHARE_CEILING: f64 = 0.25;
pub const CHROME_DENSITY_CEILING: f64 = 0.05;
pub const ECHO_OVERLAP_CEILING: f64 = 0.60;
pub const MIN_WORDS: usize = 12;
pub const NGRAM: usize = 8;

/// `SEVERITY`: how bad each verdict is.
pub const SEVERITY: &[(&str, u8)] = &[("coherent", 0), ("degraded", 1), ("incoherent", 2)];

/// `_WORD.findall(text)`: `[A-Za-z']+`.
fn word_runs(text: &str) -> Vec<&str> {
    text.split(|c: char| !(c.is_ascii_alphabetic() || c == '\''))
        .filter(|w| !w.is_empty())
        .collect()
}

/// `_WORD.findall(text.lower())`.
fn lower_words(text: &str) -> Vec<String> {
    let lowered = text.to_lowercase();
    word_runs(&lowered)
        .into_iter()
        .map(str::to_string)
        .collect()
}

fn ngrams(words: &[String], size: usize) -> HashSet<&[String]> {
    if words.len() < size {
        return HashSet::new();
    }
    words.windows(size).collect()
}

/// Fraction of the text's n-grams that appear in the writing template.
///
/// Catches the model regurgitating the prompt back as content.
pub fn echo_overlap(text: &str, template: &str) -> f64 {
    if template.is_empty() {
        return 0.0;
    }
    let body = lower_words(text);
    let reference = lower_words(template);
    if body.is_empty() || reference.is_empty() {
        return 0.0;
    }
    let grams = ngrams(&body, NGRAM);
    let reference_grams = ngrams(&reference, NGRAM);
    if grams.is_empty() {
        return 0.0;
    }
    round_to(
        grams.intersection(&reference_grams).count() as f64 / grams.len() as f64,
        3,
    )
}

/// Web/UI vocabulary hits per word.
pub fn chrome_density(text: &str) -> f64 {
    let words = word_runs(text);
    if words.is_empty() {
        return 0.0;
    }
    round_to(
        CHROME.find_iter(text).count() as f64 / words.len() as f64,
        4,
    )
}

/// How many pieces `re.split(r"[.!?]+(?:\s|$)", body)` leaves that are not blank.
fn sentence_pieces(body: &str) -> usize {
    let chars: Vec<char> = body.chars().collect();
    let blank = |piece: &[char]| piece.iter().all(|&c| is_space(c));
    let mut pieces = 0;
    let mut start = 0;
    let mut i = 0;
    while i < chars.len() {
        if !matches!(chars[i], '.' | '!' | '?') {
            i += 1;
            continue;
        }
        let run_start = i;
        while i < chars.len() && matches!(chars[i], '.' | '!' | '?') {
            i += 1;
        }
        if i == chars.len() || is_space(chars[i]) {
            if !blank(&chars[start..run_start]) {
                pieces += 1;
            }
            start = (i + 1).min(chars.len());
            i = start;
        }
    }
    if !blank(&chars[start..]) {
        pieces += 1;
    }
    pieces
}

/// Scores one block of prose: the signals plus a verdict.
pub fn score_text(text: &str, template: &str) -> Value {
    let body = py_strip(text);
    let words = lower_words(body);
    let n = words.len();

    if n < MIN_WORDS {
        let reason = if n > 0 {
            "too short to assess"
        } else {
            "empty"
        };
        return json!({
            "words": n,
            "verdict": "incoherent",
            "reasons": [reason],
            "ttr": 0.0,
            "top_share": 0.0,
            "refusal": false,
            "echo": 0.0,
            "chrome": 0.0,
            "symbol_noise": 0,
        });
    }

    // Counter.most_common(1): the highest count, the first seen among ties.
    let mut counts: HashMap<&str, usize> = HashMap::new();
    let mut order: Vec<&str> = Vec::new();
    for word in &words {
        *counts.entry(word).or_insert_with(|| {
            order.push(word);
            0
        }) += 1;
    }
    let top_count = counts.values().copied().max().unwrap_or(0);
    let top_word = order
        .iter()
        .find(|w| counts[*w] == top_count)
        .copied()
        .unwrap_or("");

    let ttr = round_to(counts.len() as f64 / n as f64, 3);
    let top_share = round_to(top_count as f64 / n as f64, 3);

    let refusal = REFUSAL.is_match(body);
    let echo = echo_overlap(body, template);
    let chrome = chrome_density(body);
    let symbol_noise = body
        .chars()
        .filter(|c| matches!(c, '×' | '✕' | '✖' | '✔' | '☑'))
        .count();

    let sentences = sentence_pieces(body);
    let mean_sentence = if sentences > 0 {
        round_to(n as f64 / sentences as f64, 1)
    } else {
        n as f64
    };

    let mut reasons: Vec<String> = Vec::new();
    if refusal {
        reasons.push("refusal or apology language".into());
    }
    if ttr < TTR_FLOOR {
        reasons.push(format!("low lexical diversity (ttr {})", py_float(ttr)));
    }
    if top_share > TOP_SHARE_CEILING {
        reasons.push(format!(
            "single token dominates ({} {}%)",
            py_repr_str(top_word),
            (top_share * 100.0) as i64
        ));
    }
    if chrome > CHROME_DENSITY_CEILING {
        reasons.push(format!("web/UI vocabulary density {:.1}%", chrome * 100.0));
    }
    if echo > ECHO_OVERLAP_CEILING {
        reasons.push(format!(
            "echoes the writing prompt ({}% overlap)",
            (echo * 100.0) as i64
        ));
    }
    if symbol_noise >= 3 {
        reasons.push(format!("symbol noise ({symbol_noise} glyphs)"));
    }

    let verdict = if refusal || reasons.len() >= 2 {
        "incoherent"
    } else if !reasons.is_empty() {
        "degraded"
    } else {
        "coherent"
    };

    let mut out = Map::new();
    out.insert("words".into(), json!(n));
    out.insert("verdict".into(), json!(verdict));
    out.insert("reasons".into(), json!(reasons));
    out.insert("ttr".into(), json!(ttr));
    out.insert("top_share".into(), json!(top_share));
    out.insert("top_word".into(), json!(top_word));
    out.insert("refusal".into(), json!(refusal));
    out.insert("echo".into(), json!(echo));
    out.insert("chrome".into(), json!(chrome));
    out.insert("symbol_noise".into(), json!(symbol_noise));
    out.insert("mean_sentence_words".into(), json!(mean_sentence));
    Value::Object(out)
}

/// The most severe of `verdicts` (the first of equals); `"coherent"` for none.
pub fn worst<S: AsRef<str>>(verdicts: &[S]) -> String {
    let severity = |verdict: &str| {
        SEVERITY
            .iter()
            .find(|(name, _)| *name == verdict)
            .map_or(0, |(_, level)| *level)
    };
    let mut best: Option<&str> = None;
    for verdict in verdicts {
        let verdict = verdict.as_ref();
        if best.is_none_or(|b| severity(verdict) > severity(b)) {
            best = Some(verdict);
        }
    }
    best.unwrap_or("coherent").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::prose::parity::{assert_same, cases};

    #[test]
    fn score_text_matches_python() {
        let all = cases("coherence", "score_text");
        assert!(all.len() >= 80);
        for case in all {
            let args = case["args"].as_array().unwrap();
            let got = score_text(args[0].as_str().unwrap(), args[1].as_str().unwrap());
            assert_same(&args[0].to_string(), &got, &case["out"]);
        }
    }

    #[test]
    fn echo_overlap_and_chrome_density_match_python() {
        let echoes = cases("coherence", "echo_overlap");
        let chromes = cases("coherence", "chrome_density");
        assert!(echoes.len() >= 15 && chromes.len() >= 20);
        for case in echoes {
            let args = case["args"].as_array().unwrap();
            let got = echo_overlap(args[0].as_str().unwrap(), args[1].as_str().unwrap());
            assert_same("echo_overlap", &json!(got), &case["out"]);
        }
        for case in chromes {
            let text = case["args"][0].as_str().unwrap();
            assert_same(text, &json!(chrome_density(text)), &case["out"]);
        }
    }

    #[test]
    fn sentence_pieces_match_python() {
        for case in cases("coherence", "_SENTENCE") {
            let text = case["args"][0].as_str().unwrap();
            assert_eq!(
                sentence_pieces(text) as u64,
                case["out"].as_u64().unwrap(),
                "{text:?}"
            );
        }
    }

    #[test]
    fn refusal_pattern_matches_python() {
        let all = cases("coherence", "_REFUSAL");
        assert!(all.len() >= 40);
        for case in all {
            let text = case["args"][0].as_str().unwrap();
            assert_eq!(
                REFUSAL.is_match(text),
                case["out"].as_bool().unwrap(),
                "{text:?}"
            );
        }
    }

    #[test]
    fn worst_matches_python() {
        let all = cases("coherence", "worst");
        assert!(all.len() >= 10);
        for case in all {
            let verdicts: Vec<String> = case["args"][0]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_str().unwrap().to_string())
                .collect();
            assert_eq!(
                worst(&verdicts),
                case["out"].as_str().unwrap(),
                "{verdicts:?}"
            );
        }
    }
}
