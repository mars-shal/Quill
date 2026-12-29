//! Prose analysis and repair: the Python writing pipeline's text-quality modules, ported.
//!
//! One submodule per Python module, with the same public functions and the same results:
//!
//! | here          | Python                      |
//! |---------------|-----------------------------|
//! | [`readability`] | `components/readability.py` |
//! | [`structure`]   | `components/structure.py`   |
//! | [`references`]  | `components/references.py`  |
//! | [`coherence`]   | `utilis/coherence.py`       |
//! | [`aidetect`]    | `utilis/aidetect.py`        |
//! | [`humanizer`]   | `components/humanizer.py`   |
//!
//! Python regexes are matched by hand wherever the pattern has a lookaround or leans on
//! `\w`, `\s`, `\d` or `\b` (the helpers in `verify.rs` and `style.rs` carry Python's exact
//! Unicode tables); the two large alternations in `coherence` use the `regex` crate.
//! Dicts and lists of dicts are `serde_json::Value`, built with the same keys and rounding.
//! The model calls (`readability::repair_paragraphs`, `humanizer::Humanizer`) go through
//! [`crate::llm::complete`] with the system prompt `Agent.Quill` sends.

pub mod aidetect;
pub mod coherence;
pub mod humanizer;
pub mod readability;
pub mod references;
pub mod structure;

#[cfg(test)]
mod parity;

use serde_json::Value;

use crate::chat::ResolvedProvider;
use crate::error::AppResult;
use crate::llm::{self, Call};
use crate::verify::{decimal_value, is_space};

/// `Agent.Quill`'s system prompt (its `skill` is empty), word for word.
pub(crate) const QUILL_SYSTEM: &str = r#"You are a writing agent. Your job is to produce high-quality, effective writing
        even when running on a low-tier model.

        
        "#;

/// `Agent.Quill(prompt, temperature=...)`: one call on the writing slot's model (the
/// provider's default model when the slot is empty).
pub(crate) async fn quill(
    provider: &ResolvedProvider,
    prompt: &str,
    temperature: f32,
) -> AppResult<String> {
    llm::complete(
        provider,
        Call {
            prompt,
            system: QUILL_SYSTEM,
            model: Some(&provider.writing_model),
            temperature: Some(temperature),
            max_tokens: None,
        },
    )
    .await
}

/// `" ".join(text.split())`.
pub(crate) fn collapse(text: &str) -> String {
    crate::verify::words(text).collect::<Vec<_>>().join(" ")
}

/// `" ".join(re.sub(r"[^a-z0-9]+", " ", text.lower()).split())`: the lowercase `[a-z0-9]`
/// runs of `text`, space separated.
pub(crate) fn alnum_tokens(text: &str) -> String {
    text.to_lowercase()
        .split(|c: char| !(c.is_ascii_lowercase() || c.is_ascii_digit()))
        .filter(|t| !t.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// How many matches `re.findall(r"[.!?](?:\s|$)", text)` finds: terminators followed by
/// white space or the end. A match consumes only white space, so none overlap.
pub(crate) fn sentence_ends(text: &str) -> usize {
    let chars: Vec<char> = text.chars().collect();
    (0..chars.len())
        .filter(|&i| {
            matches!(chars[i], '.' | '!' | '?') && chars.get(i + 1).is_none_or(|&c| is_space(c))
        })
        .count()
}

/// `re.split(r"(?<=[.!?])\s+", text)`.
pub(crate) fn split_after_terminators(text: &str) -> Vec<&str> {
    let mut pieces = Vec::new();
    let mut start = 0;
    let mut prev: Option<char> = None;
    let mut iter = text.char_indices().peekable();
    while let Some((i, c)) = iter.next() {
        if is_space(c) && matches!(prev, Some('.' | '!' | '?')) {
            let mut end = i + c.len_utf8();
            while let Some(&(j, d)) = iter.peek() {
                if !is_space(d) {
                    break;
                }
                end = j + d.len_utf8();
                iter.next();
            }
            pieces.push(&text[start..i]);
            start = end;
            prev = None;
        } else {
            prev = Some(c);
        }
    }
    pieces.push(&text[start..]);
    pieces
}

/// `re.split(r"(\n\s*\n)", text)`: the pieces alternate with the separators that split them
/// (even indices are blocks, odd ones the blank-line runs), as Python's capturing split does.
pub(crate) fn split_blocks_keep(text: &str) -> Vec<&str> {
    let mut pieces = Vec::new();
    let mut start = 0;
    let mut at = 0;
    while let Some(offset) = text[at..].find('\n') {
        let first = at + offset;
        let mut last_newline = None;
        let mut j = first + 1;
        for c in text[first + 1..].chars() {
            if !is_space(c) {
                break;
            }
            if c == '\n' {
                last_newline = Some(j);
            }
            j += c.len_utf8();
        }
        match last_newline {
            Some(last) => {
                pieces.push(&text[start..first]);
                pieces.push(&text[first..=last]);
                start = last + 1;
                at = last + 1;
            }
            None => at = first + 1,
        }
    }
    pieces.push(&text[start..]);
    pieces
}

/// `re.split(r"\n\s*\n", text)`.
pub(crate) fn split_blocks(text: &str) -> Vec<&str> {
    split_blocks_keep(text).into_iter().step_by(2).collect()
}

/// `[[n]]` at `at`: the number and the index after the closing brackets.
fn mark_header(chars: &[char], at: usize) -> Option<(u64, usize)> {
    if chars.get(at) != Some(&'[') || chars.get(at + 1) != Some(&'[') {
        return None;
    }
    let mut j = at + 2;
    let mut number: u64 = 0;
    while let Some(digit) = chars.get(j).and_then(|&c| decimal_value(c)) {
        number = number.saturating_mul(10).saturating_add(u64::from(digit));
        j += 1;
    }
    (j > at + 2 && chars.get(j) == Some(&']') && chars.get(j + 1) == Some(&']'))
        .then_some((number, j + 2))
}

/// `re.findall(r"\[\[(\d+)\]\]\s*(.*?)(?=\n\s*\[\[\d+\]\]|\Z)", reply, re.S)`: each marker's
/// number and the text up to the next marker on its own line (or the end).
pub(crate) fn marks(reply: &str) -> Vec<(u64, String)> {
    let chars: Vec<char> = reply.chars().collect();
    let n = chars.len();
    let next_marker_follows = |k: usize| -> bool {
        if chars[k] != '\n' {
            return false;
        }
        let mut p = k + 1;
        while p < n && is_space(chars[p]) {
            p += 1;
        }
        mark_header(&chars, p).is_some()
    };
    let mut out = Vec::new();
    let mut pos = 0;
    while let Some(start) = (pos..n).find(|&i| mark_header(&chars, i).is_some()) {
        let Some((number, mut k)) = mark_header(&chars, start) else {
            break;
        };
        while k < n && is_space(chars[k]) {
            k += 1;
        }
        let body_start = k;
        while k < n && !next_marker_follows(k) {
            k += 1;
        }
        out.push((number, chars[body_start..k].iter().collect()));
        pos = k;
    }
    out
}

/// `str(value or "")`.
pub(crate) fn py_str_or_empty(value: Option<&Value>) -> String {
    match value {
        Some(v) if crate::verify::truthy(v) => py_str(v),
        _ => String::new(),
    }
}

/// `str(value)` for JSON-shaped values.
pub(crate) fn py_str(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        other => py_repr(other),
    }
}

/// `repr(value)` for JSON-shaped values.
pub(crate) fn py_repr(value: &Value) -> String {
    match value {
        Value::Null => "None".into(),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        Value::Number(n) if n.is_f64() => py_float(n.as_f64().unwrap_or(0.0)),
        Value::Number(n) => n.to_string(),
        Value::String(s) => py_repr_str(s),
        Value::Array(items) => {
            let inner: Vec<String> = items.iter().map(py_repr).collect();
            format!("[{}]", inner.join(", "))
        }
        Value::Object(map) => {
            let inner: Vec<String> = map
                .iter()
                .map(|(k, v)| format!("{}: {}", py_repr_str(k), py_repr(v)))
                .collect();
            format!("{{{}}}", inner.join(", "))
        }
    }
}

/// `repr(s)` for a string: single quotes unless the text has a `'` and no `"`.
pub(crate) fn py_repr_str(s: &str) -> String {
    let quote = if s.contains('\'') && !s.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut out = String::with_capacity(s.len() + 2);
    out.push(quote);
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c == quote => {
                out.push('\\');
                out.push(c);
            }
            c if c.is_control() => {
                let cp = c as u32;
                if cp <= 0xff {
                    out.push_str(&format!("\\x{cp:02x}"));
                } else {
                    out.push_str(&format!("\\u{cp:04x}"));
                }
            }
            c => out.push(c),
        }
    }
    out.push(quote);
    out
}

/// `repr(x)` for a float: the shortest round-trip digits, in Python's fixed/exponent split.
pub(crate) fn py_float(x: f64) -> String {
    if x.is_nan() {
        return "nan".into();
    }
    if x.is_infinite() {
        return if x < 0.0 { "-inf" } else { "inf" }.into();
    }
    let sign = if x.is_sign_negative() { "-" } else { "" };
    if x == 0.0 {
        return format!("{sign}0.0");
    }
    let sci = format!("{:e}", x.abs());
    let (mantissa, exponent) = sci.split_once('e').unwrap_or((&sci, "0"));
    let exponent: i32 = exponent.parse().unwrap_or(0);
    let digits: String = mantissa.chars().filter(|c| *c != '.').collect();
    let point = exponent + 1;
    let body = if -4 < point && point <= 16 {
        if point <= 0 {
            format!("0.{}{digits}", "0".repeat((-point) as usize))
        } else if point as usize >= digits.len() {
            format!("{digits}{}.0", "0".repeat(point as usize - digits.len()))
        } else {
            format!(
                "{}.{}",
                &digits[..point as usize],
                &digits[point as usize..]
            )
        }
    } else {
        let lead = if digits.len() == 1 {
            digits.clone()
        } else {
            format!("{}.{}", &digits[..1], &digits[1..])
        };
        format!(
            "{lead}e{}{:02}",
            if exponent < 0 { '-' } else { '+' },
            exponent.abs()
        )
    };
    format!("{sign}{body}")
}

/// `math.fsum`: the exactly rounded sum.
pub(crate) fn fsum(values: &[f64]) -> f64 {
    let mut partials: Vec<f64> = Vec::new();
    for &value in values {
        let mut x = value;
        let mut kept = 0;
        for j in 0..partials.len() {
            let mut y = partials[j];
            if x.abs() < y.abs() {
                std::mem::swap(&mut x, &mut y);
            }
            let hi = x + y;
            let lo = y - (hi - x);
            if lo != 0.0 {
                partials[kept] = lo;
                kept += 1;
            }
            x = hi;
        }
        partials.truncate(kept);
        partials.push(x);
    }
    let Some(mut n) = partials.len().checked_sub(1) else {
        return 0.0;
    };
    let mut hi = partials[n];
    let mut lo = 0.0;
    while n > 0 {
        n -= 1;
        let x = hi;
        let y = partials[n];
        hi = x + y;
        lo = y - (hi - x);
        if lo != 0.0 {
            break;
        }
    }
    if n > 0 && ((lo < 0.0 && partials[n - 1] < 0.0) || (lo > 0.0 && partials[n - 1] > 0.0)) {
        let y = lo * 2.0;
        let x = hi + y;
        if y == x - hi {
            hi = x;
        }
    }
    hi
}
