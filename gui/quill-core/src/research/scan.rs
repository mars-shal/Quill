//! The text of a claim, indexed by character, and the two patterns the `regex`
//! crate cannot express.
//!
//! Python's `re` has look-arounds; `_NUMERIC` and `_YEAR` use them, so they are
//! matched by hand here, backtracking in the order the Python alternatives are
//! tried. Offsets are in characters, as Python's `str` indexes them.

use super::text::{is_py_space, is_word};
use crate::verify::py_strip;

// ---------------------------------------------------------------------------
// The text, indexed by character
// ---------------------------------------------------------------------------

/// The text as characters, with the byte offset of each, so `regex` byte spans
/// and Python's code-point indexes meet.
pub(super) struct Chars {
    pub(super) chars: Vec<char>,
    pub(super) starts: Vec<usize>,
}

impl Chars {
    pub(super) fn new(text: &str) -> Self {
        Self {
            chars: text.chars().collect(),
            starts: text.char_indices().map(|(at, _)| at).collect(),
        }
    }

    pub(super) fn at(&self, byte: usize) -> usize {
        self.starts.partition_point(|&s| s < byte)
    }

    pub(super) fn slice(&self, from: usize, to: usize) -> String {
        self.chars[from..to].iter().collect()
    }

    /// `_sentence_around`: the sentence containing the span, which a fixed
    /// window would bleed out of into neighbouring (maybe fabricated) sentences.
    pub(super) fn sentence_around(&self, start: usize, end: usize) -> String {
        let width = 160;
        let left = self.chars[..start]
            .iter()
            .rposition(|&c| c == '.')
            .map_or(0, |at| at + 1);
        let mut right = self.chars[end..]
            .iter()
            .position(|&c| c == '.')
            .map_or(self.chars.len(), |at| end + at + 1);
        for boundary in ['\n', ';'] {
            if let Some(at) = self.chars[start..].iter().position(|&c| c == boundary) {
                if start + at < right {
                    right = start + at + 1;
                }
            }
        }
        let sentence = self.slice(left, right);
        let sentence = py_strip(&sentence);
        let sentence: String = sentence.chars().take(width * 3).collect();
        py_strip(&sentence.replace('\n', " ")).to_string()
    }
}

// ---------------------------------------------------------------------------
// The two hand-matched patterns
// ---------------------------------------------------------------------------

/// The unit alternatives of `_NUMERIC`, in the order Python tries them.
const UNITS: &[&str] = &[
    "m\u{b2}", "m2", "km\u{b2}", "km2", "cm\u{b2}", "mm\u{b2}", "m", "km", "cm", "mm", "kg", "g",
    "tonnes", "tonne", "tons", "ton", "%", "\u{20ac}", "$", "\u{a3}", "\u{b0}c", "\u{b0}f", "ad",
    "bc", "bce", "ce",
];

pub(super) fn is_digit(c: Option<&char>) -> bool {
    // Python's `\d` is any Unicode decimal digit, not only 0-9.
    c.is_some_and(|c| crate::verify::is_decimal(*c))
}

pub(super) fn run_of_digits(chars: &[char], from: usize) -> usize {
    chars[from..]
        .iter()
        .take_while(|c| crate::verify::is_decimal(**c))
        .count()
}

/// Ends of `num` at `start`, in the order `\d{1,3}(?:,\d{3})+(?:\.\d+)?|\d+\.\d+|\d+`
/// backtracks through them.
pub(super) fn number_ends(chars: &[char], start: usize) -> Vec<usize> {
    let mut ends = Vec::new();
    let lead = run_of_digits(chars, start);
    // Alternative 1: one to three digits, then comma groups, then decimals.
    if (1..=3).contains(&lead) && chars.get(start + lead) == Some(&',') {
        let mut group_ends = Vec::new();
        let mut at = start + lead;
        while chars.get(at) == Some(&',') && run_of_digits(chars, at + 1) >= 3 {
            at += 4;
            group_ends.push(at);
        }
        for &group_end in group_ends.iter().rev() {
            if chars.get(group_end) == Some(&'.') {
                for digits in (1..=run_of_digits(chars, group_end + 1)).rev() {
                    ends.push(group_end + 1 + digits);
                }
            }
            ends.push(group_end);
        }
    }
    // Alternative 2: digits, a point, digits.
    if lead > 0 && chars.get(start + lead) == Some(&'.') {
        for digits in (1..=run_of_digits(chars, start + lead + 1)).rev() {
            ends.push(start + lead + 1 + digits);
        }
    }
    // Alternative 3: digits.
    ends.extend((1..=lead).rev().map(|digits| start + digits));
    ends
}

/// Whether the unit literal `unit` (lowercase) sits at `at`, ignoring case.
pub(super) fn unit_at(chars: &[char], at: usize, unit: &str) -> Option<usize> {
    let mut end = at;
    for want in unit.chars() {
        let got = chars.get(end)?;
        if got.to_lowercase().next() != Some(want) {
            return None;
        }
        end += 1;
    }
    Some(end)
}

/// A `_NUMERIC` match: where it ends, the digits and the unit as written.
pub(super) struct Numeric {
    pub(super) start: usize,
    pub(super) end: usize,
    pub(super) num: String,
    pub(super) unit: String,
}

/// `_NUMERIC.finditer`: a number with an optional unit or currency.
pub(super) fn numerics(chars: &[char]) -> Vec<Numeric> {
    let mut found = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let free_before = i == 0 || !(is_word(chars[i - 1]) || chars[i - 1] == '.');
        let matched = free_before.then(|| numeric_at(chars, i)).flatten();
        match matched {
            Some(m) => {
                i = m.end.max(i + 1);
                found.push(m);
            }
            None => i += 1,
        }
    }
    found
}

pub(super) fn numeric_at(chars: &[char], start: usize) -> Option<Numeric> {
    for num_end in number_ends(chars, start) {
        let blanks = chars[num_end..]
            .iter()
            .take_while(|c| is_py_space(**c))
            .count();
        for gap in (0..=blanks).rev() {
            let at = num_end + gap;
            let unit_end = UNITS
                .iter()
                .filter_map(|unit| unit_at(chars, at, unit))
                .find(|&end| !chars.get(end).is_some_and(|c| is_word(*c)));
            let (end, unit) = match unit_end {
                Some(end) => (end, chars[at..end].iter().collect::<String>()),
                None if !chars.get(at).is_some_and(|c| is_word(*c)) => (at, String::new()),
                None => continue,
            };
            return Some(Numeric {
                start,
                end,
                num: chars[start..num_end].iter().collect(),
                unit,
            });
        }
    }
    None
}

/// A `_YEAR` match: the span and the year's digits.
pub(super) struct Year {
    pub(super) start: usize,
    pub(super) end: usize,
    pub(super) year: String,
}

/// Ends of the year at `at`, in the order `1[0-9]{3}|20[0-9]{2}|[1-9][0-9]{2}` tries them.
pub(super) fn year_ends(chars: &[char], at: usize) -> Vec<usize> {
    // `_YEAR` spells its digits `[0-9]`: ASCII only, unlike the `\d` around it.
    let digits = |from: usize, n: usize| {
        (from..from + n).all(|k| chars.get(k).is_some_and(char::is_ascii_digit))
    };
    let mut ends = Vec::new();
    if chars.get(at) == Some(&'1') && digits(at + 1, 3) {
        ends.push(at + 4);
    }
    if chars.get(at) == Some(&'2') && chars.get(at + 1) == Some(&'0') && digits(at + 2, 2) {
        ends.push(at + 4);
    }
    if chars.get(at).is_some_and(|c| ('1'..='9').contains(c)) && digits(at + 1, 2) {
        ends.push(at + 3);
    }
    ends
}

pub(super) fn year_at(chars: &[char], start: usize) -> Option<Year> {
    // `(?:AD\s*)?` is tried first, with its white space backed off one at a time.
    let mut starts = Vec::new();
    if chars.get(start) == Some(&'A') && chars.get(start + 1) == Some(&'D') {
        let blanks = chars[start + 2..]
            .iter()
            .take_while(|c| is_py_space(**c))
            .count();
        starts.extend((0..=blanks).rev().map(|gap| start + 2 + gap));
    }
    starts.push(start);
    for at in starts {
        for year_end in year_ends(chars, at) {
            let blanks = chars[year_end..]
                .iter()
                .take_while(|c| is_py_space(**c))
                .count();
            for gap in (0..=blanks).rev() {
                let p = year_end + gap;
                let suffix = (chars.get(p) == Some(&'A') && chars.get(p + 1) == Some(&'D'))
                    || (chars.get(p) == Some(&'C') && chars.get(p + 1) == Some(&'E'));
                let ends = suffix.then_some(p + 2).into_iter().chain([p]);
                for end in ends {
                    if !is_digit(chars.get(end)) {
                        return Some(Year {
                            start,
                            end,
                            year: chars[at..year_end].iter().collect(),
                        });
                    }
                }
            }
        }
    }
    None
}

/// `_YEAR.finditer`.
pub(super) fn years(chars: &[char]) -> Vec<Year> {
    let mut found = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let free_before =
            i == 0 || !(crate::verify::is_decimal(chars[i - 1]) || chars[i - 1] == '.');
        match free_before.then(|| year_at(chars, i)).flatten() {
            Some(m) => {
                i = m.end.max(i + 1);
                found.push(m);
            }
            None => i += 1,
        }
    }
    found
}

#[cfg(test)]
mod unicode_digit_tests {
    use crate::research::grounding::{extract_claims, Profile};

    /// Python's `\d` matches every Unicode decimal digit, so Arabic-Indic and Devanagari
    /// figures are claims too, while `_YEAR`'s own `[0-9]` stays ASCII.
    #[test]
    fn claims_with_non_ascii_digits_match_the_python() {
        let raw = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/research/unicode_digit_claims.json"
        ))
        .unwrap();
        let cases: Vec<serde_json::Value> = serde_json::from_str(&raw).unwrap();
        for case in cases {
            let text = case["text"].as_str().unwrap();
            let got: Vec<serde_json::Value> = extract_claims(text, &Profile::default())
                .into_iter()
                .map(|c| serde_json::json!({"text": c.text, "kind": c.kind, "value": c.value, "unit": c.unit,
                    "signal": c.signal, "precision_signal": c.precision_signal, "detail": c.detail}))
                .collect();
            assert_eq!(serde_json::Value::from(got), case["claims"], "{text}");
        }
    }
}
