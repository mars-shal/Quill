//! String helpers the research modules share, with Python's semantics where the
//! Python code leans on them (`str.split()`, `\w`, `round`, `repr`).

use std::collections::BTreeSet;

use serde_json::{Map, Value};

use crate::verify::words;

/// A cached regex, compiled once per call site.
macro_rules! re {
    ($pattern:expr) => {{
        static CELL: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
        CELL.get_or_init(|| regex::Regex::new($pattern).expect("a valid pattern"))
    }};
}
pub(crate) use re;

/// Python's `\s` and `str.strip()`: Unicode white space plus the separators 0x1c to 0x1f.
pub(crate) fn is_py_space(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

/// Python's `\w`.
pub(crate) fn is_word(c: char) -> bool {
    c == '_' || c.is_alphanumeric()
}

/// `" ".join(text.split())`: the single-line form of untrusted text (`_flat`).
pub(crate) fn flat(text: &str) -> String {
    words(text).collect::<Vec<_>>().join(" ")
}

/// The first `n` characters (`text[:n]`).
pub(crate) fn head(text: &str, n: usize) -> String {
    text.chars().take(n).collect()
}

/// `_audit_text`: flattened and capped, with an explicit "...(+N chars)" marker.
pub(crate) fn audit_text(value: &str, cap: usize) -> String {
    let flattened = flat(value);
    let length = flattened.chars().count();
    if length <= cap {
        return flattened;
    }
    format!("{}...(+{} chars)", head(&flattened, cap), length - cap)
}

/// `round(value, 3)`: the nearest double of the correctly rounded decimal, as
/// Python's `round` computes it.
pub(crate) fn round3(value: f64) -> f64 {
    format!("{value:.3}").parse().unwrap_or(value)
}

/// Python's `repr` of a string (`!r`).
pub(crate) fn py_repr(text: &str) -> String {
    let quote = if text.contains('\'') && !text.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut out = String::from(quote);
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c == quote => {
                out.push('\\');
                out.push(c);
            }
            c => out.push(c),
        }
    }
    out.push(quote);
    out
}

/// Python's `casefold` for the characters that differ from lowercase in prose.
pub(crate) fn casefold(text: &str) -> String {
    text.to_lowercase()
        .chars()
        .map(|c| match c {
            '\u{3c2}' => "\u{3c3}".to_string(),
            '\u{17f}' => "s".to_string(),
            '\u{df}' => "ss".to_string(),
            c => c.to_string(),
        })
        .collect()
}

/// Whether `haystack` holds `word` between two non-word characters, as
/// `(?<!\w)word(?!\w)` finds it.
pub(crate) fn contains_bounded(haystack: &str, word: &str) -> bool {
    if word.is_empty() {
        return false;
    }
    let mut from = 0;
    while let Some(at) = haystack[from..].find(word) {
        let start = from + at;
        let end = start + word.len();
        let before = haystack[..start].chars().next_back();
        let after = haystack[end..].chars().next();
        if !before.is_some_and(is_word) && !after.is_some_and(is_word) {
            return true;
        }
        from = start + haystack[start..].chars().next().map_or(1, char::len_utf8);
    }
    false
}

/// `re.split(r"(?<=[<marks>])\s+", text)`: the pieces between white-space runs
/// that follow one of `marks`. A trailing run leaves a final empty piece.
pub(crate) fn split_after(text: &str, marks: &[char]) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    let mut pieces = Vec::new();
    let mut last = 0;
    let mut i = 1;
    while i < chars.len() {
        if is_py_space(chars[i]) && marks.contains(&chars[i - 1]) {
            let mut end = i;
            while end < chars.len() && is_py_space(chars[end]) {
                end += 1;
            }
            pieces.push(chars[last..i].iter().collect());
            last = end;
            i = end;
        } else {
            i += 1;
        }
    }
    pieces.push(chars[last..].iter().collect());
    pieces
}

/// `{t for t in re.findall(r"[a-z0-9]{3,}", text.lower()) if t not in QUERY_STOP}`.
pub(crate) fn content_tokens(text: &str) -> BTreeSet<String> {
    const STOP: &[&str] = &[
        "the", "of", "and", "for", "with", "from", "into", "that", "this", "their", "was", "were",
        "are", "not", "but", "its", "his", "her", "how", "why", "what", "when", "who", "can",
        "may", "did", "does", "new", "old", "top", "di", "dei", "della", "delle", "del", "degli",
        "un", "una", "che", "per",
    ];
    re!(r"[a-z0-9]{3,}")
        .find_iter(&text.to_lowercase())
        .map(|m| m.as_str().to_string())
        .filter(|token| !STOP.contains(&token.as_str()))
        .collect()
}

/// A JSON object in a model reply, as `_parse_json_like` yields it.
pub(crate) fn parse_json_like(reply: &str) -> Option<Map<String, Value>> {
    crate::assist::parse_object(reply)
}

/// A string field of a JSON object, or `None` when absent or not a string.
pub(crate) fn str_of<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_after_matches_python_re_split() {
        assert_eq!(
            split_after("One. Two!  Three? Four", &['.', '!', '?']),
            ["One.", "Two!", "Three?", "Four"]
        );
        assert_eq!(split_after("A. B. ", &['.']), ["A.", "B.", ""]);
        assert_eq!(split_after("a  b. c", &['.']), ["a  b.", "c"]);
        assert_eq!(split_after("", &['.']), [""]);
    }

    #[test]
    fn round3_rounds_like_python() {
        assert_eq!(round3(0.0005), 0.001);
        assert_eq!(round3(2.0005), 2.001);
        assert_eq!(round3(1.0004), 1.0);
        assert_eq!(round3(0.4414), 0.441);
        assert_eq!(round3(1.0), 1.0);
    }

    #[test]
    fn repr_picks_quotes_like_python() {
        assert_eq!(py_repr("lazio"), "'lazio'");
        assert_eq!(py_repr("o'brien"), "\"o'brien\"");
        assert_eq!(py_repr("a\nb"), "'a\\nb'");
    }

    #[test]
    fn bounded_search_respects_word_characters() {
        assert!(contains_bounded("the stadio dei marmi.", "marmi"));
        assert!(!contains_bounded("marmite", "marmi"));
        assert!(contains_bounded("marmite marmi", "marmi"));
    }
}
