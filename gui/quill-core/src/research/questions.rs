//! The questionnaire guard: which of Scout's questions may reach the reader.
//!
//! A prompt is not a control. Scout is told never to ask for facts a search
//! settles, and a small model asks anyway ("When was it demolished?" on a run
//! that had already retrieved 42 pages). So every question is checked against a
//! table of patterns before it is put to anyone. `USER_ONLY_RULES` is checked
//! FIRST and wins: only the user knows which of several candidates they meant,
//! how deep they want it or who it is for. A question matching neither table is
//! KEPT: losing a good question costs a round trip, keeping a bad one costs the
//! user one "I don't know".

use std::collections::BTreeSet;
use std::sync::OnceLock;

use regex::Regex;

use super::text::{flat, re};

/// `_USER_ONLY_RULES`: questions only the user can answer. Checked first; the third column is the question each rule protects.
const USER_ONLY_RULES: &[(&str, &str, &str)] = &[
    (
        "disambiguation",
        r####"\b(?:referring to|do you mean|which one|or should i)\b"####,
        "Which specific stadium in Rome are you referring to?",
    ),
    (
        "naming",
        r####"\b(?:the name of|what (?:do you|should i|would you) call)\b"####,
        "What is the name of the stadium?",
    ),
    (
        "audience",
        r####"\b(?:audience|reader|readers|readership|intended for|writing for)\b"####,
        "Who is the intended audience for this thesis?",
    ),
    (
        "depth",
        r####"\b(?:detail|granular|granularity|depth)\b"####,
        "How much detail do you want on the demolition?",
    ),
    (
        "length",
        r####"\b(?:word count|page count|essay length|paper length|thesis length)\b|\bhow (?:long|many words|many pages)\b[^?]{0,30}\b(?:should|want|need|prefer)\b"####,
        "How long should the essay be?",
    ),
    (
        "scope",
        r####"\b(?:scope|angle|focus|focused|emphasi\w*|prioriti\w*|which period|what period)\b"####,
        "Should the essay focus on the demolition or the aftermath?",
    ),
    (
        "avoid",
        r####"\b(?:avoid|excluding|exclude|omit|omitting|leave out|keep out|skip|do not include|don't include)\b"####,
        "Is there anything I should avoid including?",
    ),
    (
        "stance",
        r####"\b(?:purpose|goal|argument|thesis statement|tone|perspective|opinion)\b"####,
        "What should the thesis argue about the demolition?",
    ),
    (
        "preference",
        r####"\b(?:how|what|which|who|where)\b[^?]{0,60}\b(?:should|would you like|do you want|do you need|do you prefer|do you expect|do you care|care about|matters? most|is important|are important)\b"####,
        "How should I structure the demolition chapter?",
    ),
];

/// `_RESEARCH_FACT_RULES`: the shapes a search settles by itself; the third column is the question each rule rejects.
const RESEARCH_FACT_RULES: &[(&str, &str, &str)] = &[
    (
        "date/year",
        r####"\b(?:what|which|in what|in which)\s+year\b|\bwhen\b[^?]{0,40}\b(?:was|were|did|had|has|have|built|founded|opened|closed|demolished|destroyed|constructed|completed|created|established|released|published|occurred|happened|take place|date)\b"####,
        "In what year was it demolished?",
    ),
    (
        "reason/cause",
        r####"\b(?:reasons?|causes?|rationale|motivation)\b|\bwhy\b[^?]{0,40}\b(?:was|were|did|had|has|have|built|founded|demolished|occurred|happened|constructed)\b"####,
        "What was the primary reason for its demolition?",
    ),
    (
        "mechanism/process",
        r####"\b(?:mechanism\w*|methodolog\w*)\b|\bhow\b[^?]{0,40}\b(?:work|worked|works|happen|happened|occurred|take place|carried out|conducted|undertook|executed)\b"####,
        "What mechanism was used to demolish it?",
    ),
    (
        "quantity/figure",
        r####"\bhow (?:many|much|long|old|tall|big|large|far|deep|wide|heavy|fast|often)\b|\bwhat (?:percentage|proportion|number|amount)\b"####,
        "How many seats did it have?",
    ),
    (
        "builder/author/owner",
        r####"\bwho\b[^?]{0,40}\b(?:designed|design|architect|built|constructed|commissioned|funded|owner|owned|authored|author|wrote|written by|developed|engineered|purchased|paid for)\b"####,
        "Who designed the stadium?",
    ),
    (
        "location",
        r####"\bwhere\s+(?:is|are|was|were)\s+(?:it|they|this|that)\b|\bwhere\b[^?]{0,40}\b(?:located|situated|built|stands?)\b|\bwhich (?:city|country|region|town|street)\b[^?]{0,40}\b(?:was|were|did|does|is the|are the|hosted|affected|demolished|located|built|stands?)\b"####,
        "Where is it located?",
    ),
];

/// Placeholder refusals that are not answers.
const NON_INFORMATIVE: &[&str] = &[
    "idk",
    "i dont know",
    "idont know",
    "dont know",
    "no idea",
    "not sure",
    "n/a",
    "na",
    "none",
    "nothing",
    "-",
    "--",
    "no",
    "nope",
    "skip",
    "?",
    "unknown",
    "unclear",
    "not known",
    "no comment",
    "tbd",
];

fn compiled(
    table: &'static [(&'static str, &'static str, &'static str)],
) -> Vec<(&'static str, Regex)> {
    table
        .iter()
        .map(|(name, pattern, _)| {
            (
                *name,
                Regex::new(&format!("(?i){pattern}")).expect("a valid question rule"),
            )
        })
        .collect()
}

/// The example question each rule stores, for the table's own self-check.
#[cfg(test)]
fn rule_examples() -> Vec<(&'static str, bool, &'static str)> {
    USER_ONLY_RULES
        .iter()
        .map(|(name, _, example)| (*name, true, *example))
        .chain(
            RESEARCH_FACT_RULES
                .iter()
                .map(|(name, _, example)| (*name, false, *example)),
        )
        .collect()
}

/// `_is_research_fact_question`: the name of the rule that makes `question` a
/// fact only search can answer, or `None` when the question is the user's.
pub(crate) fn research_fact_rule(question: &str) -> Option<&'static str> {
    static USER: OnceLock<Vec<(&'static str, Regex)>> = OnceLock::new();
    static FACT: OnceLock<Vec<(&'static str, Regex)>> = OnceLock::new();
    let text = question.to_lowercase();
    if USER
        .get_or_init(|| compiled(USER_ONLY_RULES))
        .iter()
        .any(|(_, pattern)| pattern.is_match(&text))
    {
        return None;
    }
    FACT.get_or_init(|| compiled(RESEARCH_FACT_RULES))
        .iter()
        .find(|(_, pattern)| pattern.is_match(&text))
        .map(|(name, _)| *name)
}

/// `_is_informative`: false for blanks and placeholder refusals like "idk".
pub(crate) fn is_informative(value: &str) -> bool {
    let lowered = value.to_lowercase();
    let kept = re!(r"[^a-z0-9/ ]+").replace_all(&lowered, "");
    let text = crate::verify::py_strip(&kept);
    text.chars().count() >= 2 && !NON_INFORMATIVE.contains(&text)
}

/// `_first_question`: only the first question when an item packs several into one string.
pub(crate) fn first_question(text: &str) -> String {
    let parts: Vec<String> = super::text::split_after(text, &['?'])
        .into_iter()
        .map(|part| crate::verify::py_strip(&part).to_string())
        .filter(|part| !part.is_empty())
        .collect();
    parts
        .iter()
        .find(|part| part.ends_with('?'))
        .or_else(|| parts.first())
        .cloned()
        .unwrap_or_else(|| text.to_string())
}

/// `_question_key`: a comparison key that ignores wording noise and shared boilerplate.
pub(crate) fn question_key(question: &str) -> String {
    const STOP: &[&str] = &[
        "can",
        "you",
        "could",
        "would",
        "please",
        "provide",
        "share",
        "more",
        "specific",
        "details",
        "about",
        "the",
        "a",
        "an",
        "of",
        "on",
        "for",
        "and",
        "or",
        "in",
        "to",
        "what",
        "which",
        "how",
        "give",
        "is",
        "are",
        "be",
        "any",
        "that",
        "this",
        "with",
        "from",
        "it",
        "its",
        "we",
        "i",
        "your",
        "our",
        "us",
        "me",
        "considering",
        "important",
        "importance",
    ];
    re!(r"[a-z0-9]+")
        .find_iter(&question.to_lowercase())
        .map(|m| m.as_str())
        .filter(|word| !STOP.contains(word))
        .collect::<Vec<_>>()
        .join(" ")
}

pub(crate) fn question_tokens(question: &str) -> BTreeSet<String> {
    question_key(question)
        .split(' ')
        .filter(|word| !word.is_empty())
        .map(str::to_string)
        .collect()
}

/// `_clean_questions`: drops truncated items, near-duplicates and
/// search-answerable questions.
pub(crate) fn clean_questions(questionnaire: &[String], limit: usize) -> Vec<String> {
    let mut cleaned = Vec::new();
    let mut seen = BTreeSet::new();
    for raw in questionnaire {
        let mut question = flat(raw);
        if question.contains('?') {
            question = first_question(&question);
        }
        let length = question.chars().count();
        if !(12..=160).contains(&length) {
            continue;
        }
        if !question.ends_with(['?', '.']) {
            continue;
        }
        if let Some(rule) = research_fact_rule(&question) {
            tracing::info!(
                "questionnaire dropped: rule={rule} question={:?} (search answers this, not the user)",
                question.chars().take(120).collect::<String>()
            );
            continue;
        }
        if !seen.insert(question_key(&question)) {
            continue;
        }
        cleaned.push(question);
        if cleaned.len() >= limit {
            break;
        }
    }
    cleaned
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every rule stores the question it exists to reject (or protect), so the
    /// table checks itself: a pattern and its example cannot drift apart.
    #[test]
    fn each_rule_matches_its_own_example() {
        for (name, user_only, example) in rule_examples() {
            let rule = research_fact_rule(example);
            if user_only {
                assert_eq!(rule, None, "{name}: {example}");
            } else {
                assert_eq!(rule, Some(name), "{name}: {example}");
            }
        }
    }

    #[test]
    fn placeholder_answers_are_not_informative() {
        assert!(!is_informative("idk"));
        assert!(!is_informative(" N/A "));
        assert!(!is_informative("?"));
        assert!(is_informative("the 1968 one"));
    }
}
