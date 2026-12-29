//! The writer's string handling: `WritingEngine`'s `_clean`, `_strip_heading_echo`,
//! `_enforce_length`, `_digest`, `_strip_meta`, `_drop_repeated_sentences` and `_normalise`.
//!
//! The Python patterns that lean on `\s`, `\w`, a backreference or a multiline anchor are
//! matched by hand over `char`s with the helpers `verify.rs` and `style.rs` carry (Python's
//! exact Unicode tables); the meta-commentary alternations have no lookaround and run on the
//! `regex` crate.

use std::collections::HashSet;
use std::sync::LazyLock;

use regex::Regex;

use crate::prose::split_after_terminators;
use crate::style::{fold_eq, matches_ci};
use crate::verify::{is_space, is_word, py_strip, splitlines, words};

/// `_META_PATTERNS`, verbatim.
const META_PATTERNS: [&str; 11] = [
    r"this (?:essay|paper|document|section|narrative|thesis|chapter) (?:will|shall|aims? to|is going to|explores?|discusses?|delves?|examines?)",
    r"in this (?:essay|paper|document|section|chapter)",
    r"we (?:will |shall )?(?:now )?(?:discuss|explore|examine|delve|look at|dive)",
    r"as (?:we|you) (?:have )?(?:seen|discussed|explored)",
    r"let(?:'s| us)? (?:now )?(?:dive|delve|explore|discuss|turn)",
    r"serves? as a call to action",
    r"remember that",
    r"it is important to (?:note|remember|understand) that",
    r"in order to (?:conduct|perform|carry out|begin|proceed)",
    r"we will (?:start|begin) (?:by|with)",
    r"\b(?:dive|dives|diving|delve|delves|delving) deep(?:ly)?\b",
];

/// `_FILLER_TRANSITIONS`.
const FILLER_TRANSITIONS: [&str; 5] = [
    "furthermore",
    "moreover",
    "in addition",
    "additionally",
    "in conclusion",
];

static META: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    META_PATTERNS
        .iter()
        .map(|p| Regex::new(&format!("(?i){p}")).expect("meta pattern"))
        .collect()
});

/// `WritingEngine.meta_hits`: the meta-commentary phrases found in `text`, pattern by pattern.
pub fn meta_hits(text: &str) -> Vec<String> {
    META.iter()
        .flat_map(|re| re.find_iter(text).map(|m| m.as_str().to_string()))
        .collect()
}

/// `WritingEngine.filler_hits`: the filler transitions `text` contains.
pub fn filler_hits(text: &str) -> Vec<String> {
    let low = text.to_lowercase();
    FILLER_TRANSITIONS
        .iter()
        .filter(|phrase| low.contains(**phrase))
        .map(|phrase| phrase.to_string())
        .collect()
}

/// `WritingEngine._normalise`: lowercase, everything outside `[a-z0-9 ]` a space, stripped.
pub(super) fn normalise(text: &str) -> String {
    let mapped: String = text
        .to_lowercase()
        .chars()
        .map(|c| {
            if c.is_ascii_lowercase() || c.is_ascii_digit() || c == ' ' {
                c
            } else {
                ' '
            }
        })
        .collect();
    py_strip(&mapped).to_string()
}

/// The first `n` characters (`text[:n]`).
pub(super) fn head(text: &str, n: usize) -> &str {
    crate::assist::head(text, n)
}

/// The length of `^#{1,6}\s+` at the start of `text`, in bytes.
pub(super) fn heading_prefix(text: &str) -> Option<usize> {
    let hashes = text.chars().take_while(|&c| c == '#').count();
    if !(1..=6).contains(&hashes) {
        return None;
    }
    let rest = &text[hashes..];
    let spaces: usize = rest
        .chars()
        .take_while(|&c| is_space(c))
        .map(char::len_utf8)
        .sum();
    (spaces > 0).then_some(hashes + spaces)
}

fn eq_ci(a: char, b: char) -> bool {
    a == b || a.to_lowercase().eq(b.to_lowercase())
}

/// `\b(\w+)\s+(and\s+)?\1\b` at `start`, which must begin a word: the end of the first word and
/// the end of the whole match.
fn repeated_word(chars: &[char], start: usize, joiner: Option<&str>) -> Option<(usize, usize)> {
    let n = chars.len();
    let mut word_end = start;
    while word_end < n && is_word(chars[word_end]) {
        word_end += 1;
    }
    let skip_space = |from: usize| {
        let mut p = from;
        while p < n && is_space(chars[p]) {
            p += 1;
        }
        p
    };
    let mut p = skip_space(word_end);
    if p == word_end {
        return None;
    }
    if let Some(joiner) = joiner {
        if !matches_ci(chars, p, joiner) {
            return None;
        }
        let after = p + joiner.chars().count();
        p = skip_space(after);
        if p == after {
            return None;
        }
    }
    let word = &chars[start..word_end];
    let end = p + word.len();
    if end > n || !word.iter().zip(&chars[p..end]).all(|(&a, &b)| eq_ci(a, b)) {
        return None;
    }
    if end < n && is_word(chars[end]) {
        return None;
    }
    Some((word_end, end))
}

/// `re.sub(r"\b(\w+)\s+(?:and\s+)?\1\b", r"\1", text, flags=re.I)`.
fn collapse_repeats(text: &str, joiner: Option<&str>) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < chars.len() {
        let starts_word = is_word(chars[i]) && (i == 0 || !is_word(chars[i - 1]));
        if starts_word {
            if let Some((word_end, end)) = repeated_word(&chars, i, joiner) {
                out.extend(&chars[i..word_end]);
                i = end;
                continue;
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

/// `re.sub(r"^\s*[-*•]\s+", "", text, flags=re.M)`: the bullet and the white space around it,
/// blank lines before it included.
fn strip_bullets(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < chars.len() {
        if i == 0 || chars[i - 1] == '\n' {
            let mut p = i;
            while p < chars.len() && is_space(chars[p]) {
                p += 1;
            }
            if p < chars.len() && matches!(chars[p], '-' | '*' | '•') {
                let mut end = p + 1;
                while end < chars.len() && is_space(chars[end]) {
                    end += 1;
                }
                if end > p + 1 {
                    i = end;
                    continue;
                }
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

/// `WritingEngine._clean`.
pub(super) fn clean(text: &str) -> String {
    let mut squeezed = String::with_capacity(text.len());
    let mut in_blanks = false;
    for c in text.chars() {
        if c == ' ' || c == '\t' {
            if !in_blanks {
                squeezed.push(' ');
            }
            in_blanks = true;
        } else {
            in_blanks = false;
            squeezed.push(c);
        }
    }
    let mut spaced = String::with_capacity(squeezed.len());
    let mut newlines = 0;
    for c in squeezed.chars() {
        if c == '\n' {
            newlines += 1;
            if newlines <= 2 {
                spaced.push(c);
            }
        } else {
            newlines = 0;
            spaced.push(c);
        }
    }
    let text = strip_bullets(&spaced);
    let text = collapse_repeats(&text, Some("and"));
    let text = collapse_repeats(&text, None);
    py_strip(&text).to_string()
}

/// `_HEADING_ECHO.match(line)`: an indent of up to three white-space characters, then `#`s and
/// a space, or a chapter, section, phase or part label followed by a numeral.
fn is_heading_echo(line: &str) -> bool {
    let chars: Vec<char> = line.chars().collect();
    let indent = chars.iter().take_while(|&&c| is_space(c)).count();
    if indent > 3 {
        return false;
    }
    let at = indent;
    let hashes = chars[at..].iter().take_while(|&&c| c == '#').count();
    if (1..=6).contains(&hashes) && chars.get(at + hashes).is_some_and(|&c| is_space(c)) {
        return true;
    }
    ["chapter", "section", "phase", "part"].iter().any(|label| {
        if !matches_ci(&chars, at, label) {
            return false;
        }
        let after = at + label.len();
        let spaces = chars[after..].iter().take_while(|&&c| is_space(c)).count();
        spaces > 0
            && chars.get(after + spaces).is_some_and(|&c| {
                c.is_ascii_digit() || ['i', 'v', 'x'].iter().any(|&l| fold_eq(c, l))
            })
    })
}

/// `re.match(r"^\s*(title|chapter|section|phase)\b", line, re.I)`.
fn starts_with_label(line: &str) -> bool {
    let chars: Vec<char> = line.chars().collect();
    let at = chars.iter().take_while(|&&c| is_space(c)).count();
    ["title", "chapter", "section", "phase"]
        .iter()
        .any(|label| {
            matches_ci(&chars, at, label)
                && !chars.get(at + label.len()).is_some_and(|&c| is_word(c))
        })
}

/// `WritingEngine._strip_heading_echo`: models often re-emit the section title as the first
/// line.
pub(super) fn strip_heading_echo(body: &str) -> String {
    let lines = splitlines(body);
    let mut first = 0;
    while first < lines.len() {
        let line = lines[first];
        if py_strip(line).is_empty() {
            first += 1;
            continue;
        }
        if !is_heading_echo(line) {
            break;
        }
        if heading_prefix(line.trim_start_matches(is_space)).is_some()
            && line.chars().take_while(|&c| is_space(c)).count() <= 3
        {
            first += 1;
            continue;
        }
        if starts_with_label(line) && lines.len() - first > 1 {
            first += 1;
            continue;
        }
        break;
    }
    lines[first..].join("\n")
}

/// `WritingEngine._enforce_length`: at most `ceiling` words, cut back to a sentence end when
/// one falls in the last 40%.
pub(super) fn enforce_length(body: &str, ceiling: usize) -> String {
    let all: Vec<&str> = words(body).collect();
    if all.len() <= ceiling {
        return body.to_string();
    }
    let clipped: Vec<char> = all[..ceiling].join(" ").chars().collect();
    let cut = [". ", "! ", "? "]
        .iter()
        .filter_map(|needle| {
            let needle: Vec<char> = needle.chars().collect();
            (0..clipped.len().saturating_sub(1))
                .rev()
                .find(|&i| clipped[i..].starts_with(&needle))
        })
        .max();
    let end = match cut {
        Some(cut) if cut as f64 > clipped.len() as f64 * 0.6 => cut + 1,
        _ => clipped.len(),
    };
    let text: String = clipped[..end].iter().collect();
    py_strip(&text).to_string()
}

/// `WritingEngine._digest`: the short carry-forward record of what a section said.
pub(super) fn digest(title: &str, claim: &str, body: &str) -> String {
    let lead = words(body).take(45).collect::<Vec<_>>().join(" ");
    let lead = py_strip(&lead);
    let parts: Vec<&str> = [title, claim, lead]
        .into_iter()
        .filter(|p| !p.is_empty())
        .collect();
    head(&parts.join(" — "), 400).to_string()
}

/// `WritingEngine._strip_meta`: drops the sentences that narrate the document instead of
/// arguing it.
pub(super) fn strip_meta(block: &str) -> String {
    let mut kept: Vec<String> = Vec::new();
    for line in block.split('\n') {
        let sentences: Vec<&str> = split_after_terminators(line)
            .into_iter()
            .filter(|s| !META.iter().any(|re| re.is_match(s)))
            .collect();
        if !sentences.is_empty() {
            kept.push(py_strip(&sentences.join(" ")).to_string());
        }
    }
    let joined = kept
        .into_iter()
        .filter(|x| !x.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    py_strip(&joined).to_string()
}

/// `WritingEngine._drop_repeated_sentences`: sentences of five or more words seen before
/// anywhere in the document are dropped; the check is per line so a placeholder's lines stay
/// apart.
pub(super) fn drop_repeated_sentences(block: &str, seen: &mut HashSet<String>) -> String {
    let mut kept: Vec<String> = Vec::new();
    for line in block.split('\n') {
        let mut out: Vec<&str> = Vec::new();
        for sentence in split_after_terminators(line) {
            let key = normalise(sentence);
            if words(&key).count() < 5 {
                out.push(sentence);
                continue;
            }
            if !seen.insert(key) {
                continue;
            }
            out.push(sentence);
        }
        if !out.is_empty() {
            kept.push(py_strip(&out.join(" ")).to_string());
        }
    }
    let joined = kept
        .into_iter()
        .filter(|x| !x.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    py_strip(&joined).to_string()
}
