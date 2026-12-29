//! Required-section validation for academic and professional documents
//! (`components/structure.py`).
//!
//! A generated draft can read well and still be unusable because an examiner's checklist
//! expects a named section. This module answers that structural question without a model: it
//! collects the Markdown headings, normalises them (case, leading numbers and inline markup
//! are ignored) and checks each required section against them.

use serde_json::{json, Map, Value};

use super::{alnum_tokens, py_repr_str, py_str_or_empty};
use crate::error::{AppError, AppResult};
use crate::style::{fold_eq, is_letter_ci, matches_ci};
use crate::verify::{is_decimal, is_space, py_strip};

/// Canonical section label and the keyword alternatives that satisfy it, per document type.
/// The first alternative is the label used in `present`/`missing`.
pub const REQUIRED_SECTIONS: &[(&str, &[(&str, &[&str])])] = &[
    (
        "thesis",
        &[
            ("Abstract", &["abstract"]),
            ("Introduction", &["introduction"]),
            ("Literature review", &["literature review", "literature"]),
            ("Methodology", &["methodology", "methods", "method"]),
            ("Results", &["results", "findings"]),
            ("Discussion", &["discussion"]),
            ("Conclusion", &["conclusion", "conclusions"]),
            ("References", &["references", "bibliography", "works cited"]),
        ],
    ),
    (
        "paper",
        &[
            ("Abstract", &["abstract"]),
            ("Introduction", &["introduction"]),
            (
                "Related work",
                &["related work", "related literature", "background"],
            ),
            ("Method", &["method", "methods", "methodology", "approach"]),
            ("Results", &["results", "findings"]),
            ("Discussion", &["discussion"]),
            ("Limitations", &["limitations", "limitation"]),
            ("Conclusion", &["conclusion", "conclusions"]),
            ("References", &["references", "bibliography", "works cited"]),
        ],
    ),
    (
        "report",
        &[
            ("Summary", &["summary", "executive summary"]),
            ("Context", &["context", "background"]),
            ("Findings", &["findings", "results"]),
            ("Recommendations", &["recommendations", "recommendation"]),
            ("Next steps", &["next steps", "next step"]),
            ("References", &["references", "bibliography", "works cited"]),
        ],
    ),
];

/// What a section has to establish, when the plan has to supply one itself.
const SECTION_CLAIMS: &[(&str, &str)] = &[
    (
        "Summary",
        "State what the evidence shows, in order of importance.",
    ),
    ("Context", "Set out the background the findings depend on."),
    ("Findings", "State what the measurements and sources show."),
    (
        "Recommendations",
        "Say what should be done, and what the evidence supports.",
    ),
    ("Next steps", "Say what happens next, and who would do it."),
    (
        "Abstract",
        "Summarise the question, the method and the result.",
    ),
    ("Introduction", "Open the question and say why it matters."),
    (
        "Literature review",
        "Show what the existing work establishes and leaves open.",
    ),
    (
        "Related work",
        "Show what the existing work establishes and leaves open.",
    ),
    (
        "Methodology",
        "Describe how the evidence was gathered and tested.",
    ),
    (
        "Method",
        "Describe how the evidence was gathered and tested.",
    ),
    ("Results", "State what the measurements and sources show."),
    ("Discussion", "Interpret the results and their limits."),
    ("Limitations", "State what the evidence cannot settle."),
    ("Conclusion", "Close with what follows from the findings."),
];

const DEFAULT_CLAIM: &str = "Establish what the evidence shows.";

fn is_blank(c: char) -> bool {
    c == ' ' || c == '\t'
}

/// The `(.+?)` group of `_HEADING` (`^#{1,6}[ \t]*(.+?)[ \t]*#*[ \t]*$`, `re.M`) on one line,
/// resolved the way the backtracking engine does: longest hash prefix and blank run first,
/// then the shortest group the rest of the line allows.
fn heading_group(line: &str) -> Option<String> {
    let chars: Vec<char> = line.chars().collect();
    let hashes = chars.iter().take_while(|&&c| c == '#').count();
    // The shortest group that leaves only `[ \t]*#*[ \t]*` to the end of the line.
    let mut tail = chars.len();
    while tail > 0 && is_blank(chars[tail - 1]) {
        tail -= 1;
    }
    while tail > 0 && chars[tail - 1] == '#' {
        tail -= 1;
    }
    while tail > 0 && is_blank(chars[tail - 1]) {
        tail -= 1;
    }
    for prefix in (1..=hashes.min(6)).rev() {
        let blanks = chars[prefix..].iter().take_while(|&&c| is_blank(c)).count();
        for width in (0..=blanks).rev() {
            let start = prefix + width;
            let end = (start + 1).max(tail);
            if end <= chars.len() {
                return Some(chars[start..end].iter().collect());
            }
        }
    }
    None
}

/// ATX headings in document order, without their `#` markers.
pub fn headings(markdown: &str) -> Vec<String> {
    markdown
        .split('\n')
        .filter_map(heading_group)
        .map(|group| py_strip(&group).to_string())
        .collect()
}

/// Length of the numbering `_LEADING_NUMBER` matches at the start of `chars` (after its own
/// leading white space), or `None`. Alternatives are tried in the pattern's order.
fn leading_number(chars: &[char]) -> Option<usize> {
    let skip = |mut at: usize| {
        while chars.get(at).is_some_and(|&c| is_space(c)) {
            at += 1;
        }
        at
    };
    let digits = |at: usize| {
        let mut end = at;
        while chars.get(end).is_some_and(|&c| is_decimal(c)) {
            end += 1;
        }
        end
    };
    let start = skip(0);

    // (?:chapter|section|part)\s+\d+[.:]?\s*
    for word in ["chapter", "section", "part"] {
        if !matches_ci(chars, start, word) {
            continue;
        }
        let after_word = start + word.len();
        let spaces = skip(after_word);
        if spaces == after_word {
            continue;
        }
        let number = digits(spaces);
        if number == spaces {
            continue;
        }
        let mut end = number;
        if matches!(chars.get(end), Some('.' | ':')) {
            end += 1;
        }
        return Some(skip(end));
    }

    // \d+(?:\.\d+)*[.)]?\s+
    let mut end = digits(start);
    if end > start {
        while chars.get(end) == Some(&'.') && chars.get(end + 1).is_some_and(|&c| is_decimal(c)) {
            end = digits(end + 1);
        }
        if matches!(chars.get(end), Some('.' | ')')) {
            end += 1;
        }
        let after = skip(end);
        if after > end {
            return Some(after);
        }
    }

    // \(\d+\)\s*
    if chars.get(start) == Some(&'(') {
        let number = digits(start + 1);
        if number > start + 1 && chars.get(number) == Some(&')') {
            return Some(skip(number + 1));
        }
    }

    // \d+\)\s*
    let number = digits(start);
    if number > start && chars.get(number) == Some(&')') {
        return Some(skip(number + 1));
    }

    // [ivxlcdm]+[.)]\s+
    let mut end = start;
    while chars
        .get(end)
        .is_some_and(|&c| "ivxlcdm".chars().any(|l| fold_eq(c, l)))
    {
        end += 1;
    }
    if end > start && matches!(chars.get(end), Some('.' | ')')) {
        let after = skip(end + 1);
        if after > end + 1 {
            return Some(after);
        }
    }

    // [a-z][.)]\s+
    if chars.get(start).is_some_and(|&c| is_letter_ci(c))
        && matches!(chars.get(start + 1), Some('.' | ')'))
    {
        let after = skip(start + 2);
        if after > start + 2 {
            return Some(after);
        }
    }
    None
}

/// Lowercases a heading and strips numbering, emphasis and punctuation.
fn normalise(text: &str) -> String {
    let unmarked: String = text
        .chars()
        .filter(|c| !matches!(c, '*' | '_' | '`' | '~'))
        .collect();
    let chars: Vec<char> = py_strip(&unmarked).chars().collect();
    let rest: String = match leading_number(&chars) {
        Some(end) => chars[end..].iter().collect(),
        None => chars.iter().collect(),
    };
    alnum_tokens(&rest)
}

/// `(document_type or "").strip().lower().replace("-", "_").replace(" ", "_")`.
fn type_key(document_type: &str) -> String {
    py_strip(document_type)
        .to_lowercase()
        .replace('-', "_")
        .replace(' ', "_")
}

fn required_for(key: &str) -> Option<&'static [(&'static str, &'static [&'static str])]> {
    REQUIRED_SECTIONS
        .iter()
        .find(|(kind, _)| *kind == key)
        .map(|(_, sections)| *sections)
}

/// Checks a Markdown draft against the required sections of its type.
///
/// Returns `{"document_type", "present", "missing", "ok"}`; a section is present when any
/// heading contains one of its keyword alternatives. An unknown type is a validation error.
pub fn validate(markdown: &str, document_type: &str) -> AppResult<Value> {
    let key = type_key(document_type);
    let Some(required) = required_for(&key) else {
        let mut kinds: Vec<&str> = REQUIRED_SECTIONS.iter().map(|(kind, _)| *kind).collect();
        kinds.sort_unstable();
        let kinds: Vec<String> = kinds.into_iter().map(py_repr_str).collect();
        return Err(AppError::Validation(format!(
            "unknown document type {}; expected one of [{}]",
            py_repr_str(document_type),
            kinds.join(", ")
        )));
    };

    let normalised: Vec<String> = headings(markdown).iter().map(|h| normalise(h)).collect();
    let mut present = Vec::new();
    let mut missing = Vec::new();
    for (label, alternatives) in required {
        let found = normalised
            .iter()
            .any(|heading| alternatives.iter().any(|alt| heading.contains(alt)));
        if found {
            present.push(*label);
        } else {
            missing.push(*label);
        }
    }
    Ok(json!({
        "document_type": key,
        "present": present,
        "missing": missing,
        "ok": missing.is_empty(),
    }))
}

fn claim_for(label: &str, topic: &str) -> String {
    let claim = SECTION_CLAIMS
        .iter()
        .find(|(name, _)| *name == label)
        .map_or(DEFAULT_CLAIM, |(_, claim)| claim);
    if topic.is_empty() {
        claim.to_string()
    } else {
        format!("{claim} Keep it on {topic}.")
    }
}

fn supplied_section(label: &str, topic: &str) -> Value {
    json!({ "title": label, "claim": claim_for(label, topic), "chapters": [] })
}

/// The required sections of a document type, and nothing else.
fn required_only(required: &[(&str, &[&str])], topic: &str) -> Vec<Value> {
    required
        .iter()
        .filter(|(label, _)| *label != "References")
        .map(|(label, _)| supplied_section(label, topic))
        .collect()
}

/// Makes the plan carry every section the genre requires.
///
/// A section the planner produced is kept as it is and one it did not produce is supplied.
/// Sections the planner produced that match no requirement keep their place at the end. A
/// plan without a readable `sections` list gets the required sections outright. A document
/// type with no requirements returns the plan unchanged. (A number or boolean `sections`,
/// which Python cannot iterate, counts as absent.)
pub fn ensure_sections(plan: &Value, document_type: &str, topic: &str) -> Value {
    let Some(required) = required_for(&type_key(document_type)) else {
        return plan.clone();
    };
    let mut repaired: Map<String, Value> = plan.as_object().cloned().unwrap_or_default();
    // `list(plan.get("sections") or [])`: a string iterates as its characters and an object
    // as its keys (in sorted order here, since JSON objects are not insertion ordered).
    let sections: Vec<Value> = match plan.get("sections") {
        Some(Value::Array(items)) => items.clone(),
        Some(Value::String(text)) => text.chars().map(|c| json!(c.to_string())).collect(),
        Some(Value::Object(map)) => map.keys().map(|key| json!(key)).collect(),
        _ => Vec::new(),
    };
    if sections.is_empty() {
        repaired.insert(
            "sections".into(),
            Value::Array(required_only(required, topic)),
        );
        return Value::Object(repaired);
    }

    let mut ordered: Vec<Value> = Vec::new();
    let mut used = vec![false; sections.len()];
    for (label, alternatives) in required {
        if *label == "References" {
            continue;
        }
        let matched = sections.iter().enumerate().position(|(index, section)| {
            if used[index] || !section.is_object() {
                return false;
            }
            let title = normalise(&py_str_or_empty(section.get("title")));
            alternatives.iter().any(|alt| title.contains(alt))
        });
        match matched {
            None => ordered.push(supplied_section(label, topic)),
            Some(index) => {
                used[index] = true;
                ordered.push(sections[index].clone());
            }
        }
    }
    for (index, section) in sections.iter().enumerate() {
        if !used[index] {
            ordered.push(section.clone());
        }
    }
    repaired.insert("sections".into(), Value::Array(ordered));
    Value::Object(repaired)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::prose::parity::{assert_same, cases};

    #[test]
    fn headings_match_python() {
        let all = cases("structure", "headings");
        assert!(all.len() >= 30);
        for case in all {
            let text = case["args"][0].as_str().unwrap();
            assert_same(text, &json!(headings(text)), &case["out"]);
        }
    }

    #[test]
    fn normalise_matches_python() {
        let all = cases("structure", "_normalise");
        assert!(all.len() >= 40);
        for case in all {
            let text = case["args"][0].as_str().unwrap();
            assert_eq!(normalise(text), case["out"].as_str().unwrap(), "{text:?}");
        }
    }

    #[test]
    fn validate_matches_python() {
        let all = cases("structure", "validate");
        assert!(all.len() >= 30);
        for case in all {
            let args = case["args"].as_array().unwrap();
            let got = validate(args[0].as_str().unwrap(), args[1].as_str().unwrap());
            match case["out"].get("error") {
                Some(message) => {
                    let Err(AppError::Validation(got)) = got else {
                        panic!("{args:?}: expected a validation error");
                    };
                    assert_eq!(got, message.as_str().unwrap());
                }
                None => assert_same(&args[1].to_string(), &got.unwrap(), &case["out"]),
            }
        }
    }

    #[test]
    fn ensure_sections_matches_python() {
        let all = cases("structure", "ensure_sections");
        assert!(all.len() >= 25);
        for case in all {
            let args = case["args"].as_array().unwrap();
            let got = ensure_sections(
                &args[0],
                args[1].as_str().unwrap(),
                args[2].as_str().unwrap(),
            );
            assert_same(&args[1].to_string(), &got, &case["out"]);
        }
    }
}
