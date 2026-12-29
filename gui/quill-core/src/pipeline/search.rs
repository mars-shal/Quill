//! Search and structural audit of the open document: `components/documentSearch.py`.
//!
//! Deterministic and cheap. It finds the paragraphs that answer a question about the whole
//! draft and reports the defects that make a generated document unusable (a halt stub,
//! placeholder sections, leaked chat, broken emphasis). The SEARCH task decides whether to
//! answer from this directly or to let the model phrase an answer from the excerpts.

use std::sync::LazyLock;

use super::pattern::Pattern;
use super::text::{collapse, splitlines};

/// Question scaffolding; matching it would make every document relevant to every question.
const STOPWORDS: &str = "a about above after again all also am an and any are as at be because been \
before being below between both but by can could did do does doing done down during each few for \
from further had has have having he her here hers him his how i if in into is it its itself just me \
might more most my no nor not now of off on once only or other our out over own same she should so \
some such than that the their them then there these they this those through to too under until up \
very was we were what when where which while who whom why will with would you your please tell show \
find check see give removed remove eliminate eliminated delete deleted gone still";

static STRUCTURAL: LazyLock<Pattern> = LazyLock::new(|| {
    Pattern::new(
        r"\b(ast|outline|generation|generated|halted|halt|insufficient|corpus|placeholder|structure|structural|headings?|sections?|evidence|quality|relevant\s+pages?|why\s+(?:did|was|is)|what\s+went\s+wrong)\b",
        "i",
    )
});
static YES_NO: LazyLock<Pattern> = LazyLock::new(|| {
    Pattern::new(
        r"^\s*(?:did|does|do|is|are|was|were|has|have|had|can|could|should)\b",
        "i",
    )
});
static HALT: LazyLock<Pattern> = LazyLock::new(|| {
    Pattern::new(
        &format!(
            "Generation Halted\\s*[{}-]\\s*Insufficient Research Evidence",
            '\u{2014}'
        ),
        "i",
    )
});
static NO_CONTENT: LazyLock<Pattern> =
    LazyLock::new(|| Pattern::new(r"THIS RUN PRODUCED NO CONTENT|INSUFFICIENT EVIDENCE", "i"));
static SKIPPED: LazyLock<Pattern> =
    LazyLock::new(|| Pattern::new(r"^\s*##\s+Skipped outline\s*$", "im"));
static LEAK: LazyLock<Pattern> =
    LazyLock::new(|| Pattern::new(r"\b(?:assistant|user)\s*:|New conversation\.|EFFORT:", "i"));
static HEADING: LazyLock<Pattern> = LazyLock::new(|| Pattern::new(r"^(#{1,6})\s+(.+?)\s*$", ""));
static GATE_CORPUS: LazyLock<Pattern> = LazyLock::new(|| {
    Pattern::new(
        r"Corpus size:\s*(?:\*\*)?([\d,]+)\s*chars(?:\*\*)?\s*\(minimum\s*(\d+)\)",
        "i",
    )
});
static GATE_PAGES: LazyLock<Pattern> = LazyLock::new(|| {
    Pattern::new(
        r"Relevant pages:\s*(?:\*\*)?(\d+)(?:\*\*)?\s*\(minimum\s*(\d+)\)",
        "i",
    )
});
static GATE_QUALITY: LazyLock<Pattern> = LazyLock::new(|| {
    Pattern::new(
        r"Research quality:\s*(?:\*\*)?([\d.]+)(?:\*\*)?\s*\(minimum\s*([\d.]+)\)",
        "i",
    )
});
static WORD: LazyLock<Pattern> = LazyLock::new(|| Pattern::new(r"\b[\w'-]+\b", ""));

fn slice(chars: &[char], span: Option<(usize, usize)>) -> String {
    span.map(|(a, b)| chars[a..b].iter().collect())
        .unwrap_or_default()
}

/// A markdown heading line as `(level, title)`: `HEADING.match(line)`.
fn heading_of(line: &str) -> Option<(usize, String)> {
    let chars: Vec<char> = line.chars().collect();
    let m = HEADING.find_at(&chars, 0).filter(|m| m.start == 0)?;
    let level = m.group(1).map_or(0, |(a, b)| b - a);
    Some((level, slice(&chars, m.group(2))))
}

/// `_normalise_word`: a rough stem that handles the forms a reader actually types.
fn normalise_word(word: &str) -> String {
    let word = word.to_lowercase().replace('\u{2019}', "'");
    let word = word.trim_matches('\'');
    if let Some(stem) = word.strip_suffix("'s") {
        stem.to_string()
    } else if word.ends_with('s') && !word.ends_with("ss") && word.chars().count() > 4 {
        word[..word.len() - 1].to_string()
    } else {
        word.to_string()
    }
}

/// `search_terms`: the content words a question is about, in order, deduplicated (at most 8).
pub fn search_terms(question: &str) -> Vec<String> {
    let text: Vec<char> = question
        .to_lowercase()
        .replace('\u{2019}', "'")
        .chars()
        .collect();
    let mut terms: Vec<String> = Vec::new();
    let mut at = 0;
    while at < text.len() {
        if !(text[at].is_ascii_lowercase() || text[at].is_ascii_digit()) {
            at += 1;
            continue;
        }
        let start = at;
        while at < text.len()
            && (text[at].is_ascii_lowercase()
                || text[at].is_ascii_digit()
                || matches!(text[at], '\'' | '_' | '-'))
        {
            at += 1;
        }
        let raw: String = text[start..at].iter().collect();
        let word = normalise_word(&raw);
        if word.chars().count() < 3
            || STOPWORDS.split_whitespace().any(|stop| stop == word)
            || word.chars().all(|c| c.is_ascii_digit())
            || terms.contains(&word)
        {
            continue;
        }
        terms.push(word);
    }
    terms.truncate(8);
    terms
}

/// `is_structural_question`: about the document's shape or a failed run, not a fact in it.
pub fn is_structural_question(question: &str) -> bool {
    STRUCTURAL.is_match(question)
}

/// `is_yes_no_question`: the reader expects a present/absent answer rather than prose.
pub fn is_yes_no_question(question: &str) -> bool {
    YES_NO.is_match(question)
}

/// `_pattern(term)`: "Miller" also finds "Miller's" and "Millers".
fn term_pattern(term: &str) -> Pattern {
    let escaped: String = term
        .chars()
        .flat_map(|c| {
            if c.is_alphanumeric() || c == '_' {
                vec![c]
            } else {
                vec!['\\', c]
            }
        })
        .collect();
    Pattern::new(&format!(r"\b{escaped}(?:'s|s|es)?\b"), "i")
}

struct Block {
    heading: String,
    line: usize,
    text: String,
}

/// `_blocks`: paragraphs with the heading and line they belong to.
fn blocks(markdown: &str) -> Vec<Block> {
    fn flush(current: &[&str], heading: &str, start: usize, blocks: &mut Vec<Block>) {
        let text = current.join("\n").trim().to_string();
        if !current.is_empty() && !text.is_empty() {
            blocks.push(Block {
                heading: heading.to_string(),
                line: start,
                text,
            });
        }
    }
    let mut blocks = Vec::new();
    let mut heading = String::new();
    let mut start = 1;
    let mut current: Vec<&str> = Vec::new();
    for (index, line) in splitlines(markdown).into_iter().enumerate() {
        let number = index + 1;
        if let Some((_, title)) = heading_of(line) {
            flush(&current, &heading, start, &mut blocks);
            current.clear();
            heading = title.trim().to_string();
            start = number + 1;
        } else if line.trim().is_empty() {
            flush(&current, &heading, start, &mut blocks);
            current.clear();
            start = number + 1;
        } else {
            if current.is_empty() {
                start = number;
            }
            current.push(line);
        }
    }
    flush(&current, &heading, start, &mut blocks);
    blocks
}

/// `_snippet`: the most relevant window of a paragraph, not its first 520 characters.
fn snippet(text: &str, terms: &[String], limit: usize) -> String {
    let lowered: Vec<char> = text.to_lowercase().chars().collect();
    let at = terms
        .iter()
        .filter_map(|term| {
            let needle: Vec<char> = term.chars().collect();
            (0..lowered.len().saturating_sub(needle.len().saturating_sub(1)))
                .find(|&i| lowered[i..].starts_with(&needle))
        })
        .min();
    let chars: Vec<char> = text.chars().collect();
    let cut = |from: usize, to: usize| collapse(&chars[from..to].iter().collect::<String>());
    let Some(at) = at.filter(|_| chars.len() > limit) else {
        return cut(0, chars.len()).chars().take(limit).collect();
    };
    // `at` indexes the lowercased text, which can be longer than the original.
    let start = at.saturating_sub(limit / 3).min(chars.len());
    let end = chars.len().min(start + limit);
    format!(
        "{}{}{}",
        if start > 0 { "\u{2026}" } else { "" },
        cut(start, end),
        if end < chars.len() { "\u{2026}" } else { "" }
    )
}

/// One matching paragraph.
#[derive(Debug, Clone, PartialEq)]
pub struct Hit {
    pub heading: String,
    pub line: usize,
    pub score: usize,
    pub terms: Vec<String>,
    pub text: String,
}

/// `search_document`'s result.
#[derive(Debug, Clone, PartialEq)]
pub struct Found {
    pub terms: Vec<String>,
    pub counts: Vec<(String, usize)>,
    pub missing: Vec<String>,
    pub matches: usize,
    pub hits: Vec<Hit>,
    pub has_evidence: bool,
}

/// `search_document`: the passages that answer a question about the whole draft.
pub fn search_document(markdown: &str, question: &str, limit: usize) -> Found {
    let terms = search_terms(question);
    let patterns: Vec<Pattern> = terms.iter().map(|t| term_pattern(t)).collect();
    let mut counts: Vec<(String, usize)> = terms.iter().map(|t| (t.clone(), 0)).collect();
    let mut hits: Vec<Hit> = Vec::new();
    for block in blocks(markdown) {
        let chars: Vec<char> = block.text.chars().collect();
        let mut score = 0;
        let mut matched = Vec::new();
        for (index, term) in terms.iter().enumerate() {
            let found = patterns[index].find_all(&chars).len();
            if found > 0 {
                counts[index].1 += found;
                score += found;
                matched.push(term.clone());
            }
        }
        if score > 0 {
            hits.push(Hit {
                heading: block.heading,
                line: block.line,
                score,
                text: snippet(&block.text, &matched, 520),
                terms: matched,
            });
        }
    }
    hits.sort_by(|a, b| b.score.cmp(&a.score).then(a.line.cmp(&b.line)));
    let has_evidence = !hits.is_empty();
    hits.truncate(limit);
    Found {
        missing: counts
            .iter()
            .filter(|(_, n)| *n == 0)
            .map(|(t, _)| t.clone())
            .collect(),
        matches: counts.iter().map(|(_, n)| n).sum(),
        terms,
        counts,
        hits,
        has_evidence,
    }
}

/// One heading in the audited document.
#[derive(Debug, Clone, PartialEq)]
pub struct HeadingRow {
    pub line: usize,
    pub level: usize,
    pub title: String,
}

/// One defect the audit found.
#[derive(Debug, Clone, PartialEq)]
pub struct Issue {
    pub line: usize,
    pub kind: &'static str,
    pub detail: String,
}

/// The run-gate figures a halt stub quotes.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Gate {
    pub corpus: u64,
    pub corpus_min: u64,
    pub pages: u64,
    pub pages_min: u64,
    pub quality: f64,
    pub quality_min: f64,
}

/// `audit_document`'s result.
#[derive(Debug, Clone, PartialEq)]
pub struct Audit {
    pub words: usize,
    pub headings: Vec<HeadingRow>,
    pub issues: Vec<Issue>,
    pub gate: Option<Gate>,
    pub skipped_outline: bool,
    pub duplicate_headings: Vec<String>,
    pub halted: bool,
}

fn capture(pattern: &Pattern, chars: &[char], group: usize) -> Option<String> {
    let found = pattern.find_at(chars, 0)?;
    found
        .group(group)
        .map(|span| chars[span.0..span.1].iter().collect())
}

/// `audit_document`: the document's shape and the defects a reader would have to fix.
pub fn audit_document(markdown: &str) -> Audit {
    let chars: Vec<char> = markdown.chars().collect();
    let lines = splitlines(markdown);
    let headings: Vec<HeadingRow> = lines
        .iter()
        .enumerate()
        .filter_map(|(index, line)| {
            heading_of(line).map(|(level, title)| HeadingRow {
                line: index + 1,
                level,
                title: title.trim().to_string(),
            })
        })
        .collect();

    let corpus = capture(&GATE_CORPUS, &chars, 1);
    let halted = HALT.is_match(markdown);
    let gate = (halted || corpus.is_some()).then(|| {
        let number = |text: Option<String>| text.and_then(|t| t.replace(',', "").parse().ok());
        Gate {
            corpus: number(corpus).unwrap_or(0),
            corpus_min: number(capture(&GATE_CORPUS, &chars, 2)).unwrap_or(0),
            pages: number(capture(&GATE_PAGES, &chars, 1)).unwrap_or(0),
            pages_min: number(capture(&GATE_PAGES, &chars, 2)).unwrap_or(0),
            quality: capture(&GATE_QUALITY, &chars, 1)
                .and_then(|t| t.parse().ok())
                .unwrap_or(0.0),
            quality_min: capture(&GATE_QUALITY, &chars, 2)
                .and_then(|t| t.parse().ok())
                .unwrap_or(0.0),
        }
    });

    let mut issues = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        let number = index + 1;
        let stripped = line.trim();
        if NO_CONTENT.is_match(stripped) {
            issues.push(Issue {
                line: number,
                kind: "placeholder",
                detail: "This is a generation stub, not document content.".into(),
            });
        }
        if LEAK.is_match(stripped) {
            issues.push(Issue {
                line: number,
                kind: "leaked-chat",
                detail: "Chat transcript text leaked into the outline.".into(),
            });
        }
        if stripped.starts_with("*-") || stripped.starts_with("*+") {
            issues.push(Issue {
                line: number,
                kind: "broken-markdown",
                detail: "A list marker starts with an unmatched emphasis asterisk.".into(),
            });
        } else if stripped.starts_with('*') && stripped.matches('*').count() % 2 == 1 {
            issues.push(Issue {
                line: number,
                kind: "broken-markdown",
                detail: "An italic span is never closed on this line.".into(),
            });
        }
    }

    // An empty section is worse than a missing one: the heading promises content and the
    // reader finds nothing under it.
    for (index, heading) in headings.iter().enumerate() {
        let end = headings
            .get(index + 1)
            .map_or(lines.len() + 1, |next| next.line);
        let from = heading.line.min(lines.len());
        let body = lines[from..(end - 1).clamp(from, lines.len())].join(" ");
        if body.trim().is_empty() {
            issues.push(Issue {
                line: heading.line,
                kind: "empty-section",
                detail: format!("\u{201c}{}\u{201d} has no content.", heading.title),
            });
        }
    }

    let mut duplicates: Vec<String> = headings
        .iter()
        .map(|h| h.title.clone())
        .filter(|title| headings.iter().filter(|h| &h.title == title).count() > 1)
        .collect();
    duplicates.sort();
    duplicates.dedup();

    Audit {
        words: WORD.find_all(&chars).len(),
        headings,
        issues,
        gate,
        skipped_outline: SKIPPED.is_match(markdown),
        duplicate_headings: duplicates,
        halted,
    }
}

/// `{n:,}`: thousands separators.
fn grouped(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index) % 3 == 0 {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

fn gate_lines(gate: &Gate) -> Vec<String> {
    let corpus_ok = gate.corpus >= gate.corpus_min;
    let pages_ok = gate.pages >= gate.pages_min;
    let quality_ok = gate.quality >= gate.quality_min;
    let verdict = |ok: bool| if ok { "pass" } else { "fail" };
    let mut lines = vec![
        "**Why the run halted**".to_string(),
        String::new(),
        "| Gate | Value | Minimum | Result |".into(),
        "| --- | ---: | ---: | --- |".into(),
        format!(
            "| Corpus size | {} chars | {} | {} |",
            grouped(gate.corpus),
            grouped(gate.corpus_min),
            verdict(corpus_ok)
        ),
        format!(
            "| Relevant pages | {} | {} | {} |",
            gate.pages,
            gate.pages_min,
            verdict(pages_ok)
        ),
        format!(
            "| Research quality | {:.3} | {:.2} | {} |",
            gate.quality,
            gate.quality_min,
            verdict(quality_ok)
        ),
        String::new(),
    ];
    if corpus_ok && !(pages_ok && quality_ok) {
        lines.push(
            "The corpus is large enough, but no page in it was judged relevant to the subject. \
Size alone does not satisfy this gate."
                .into(),
        );
    }
    lines
}

/// The matching passages as bullet lines.
pub fn hit_lines(found: &Found) -> Vec<String> {
    found
        .hits
        .iter()
        .map(|hit| {
            let place = if hit.heading.is_empty() {
                "top of document"
            } else {
                &hit.heading
            };
            format!("- **{place}** (line {}): {}", hit.line, hit.text)
        })
        .collect()
}

/// `render_audit`: a deterministic answer for a structural question or a failed run.
pub fn render_audit(audit: &Audit, found: Option<&Found>) -> String {
    let mut lines: Vec<String> = Vec::new();
    if let Some(gate) = &audit.gate {
        lines.extend(gate_lines(gate));
    }
    if audit.halted {
        lines.extend(
            [
                "**What happened**",
                "",
                "The writer refused to publish sections because it judged the research too thin \
or off-topic. The text above is an outline, not a document; it should not be treated as written \
content.",
                "",
                "**How to recover**",
                "",
                "1. A rewrite or reformat of an existing document does not need web research. The \
document is its own evidence, so run it as an edit (Format) rather than a fresh write.",
                "2. For a fresh subject, rerun research against the actual topic and check that at \
least one returned page passes the relevance gate.",
                "3. If those pages are unrelated, narrow the prompt: the subject, the reader and the \
angle are what the researcher searches for.",
            ]
            .map(String::from),
        );
    }
    if !audit.issues.is_empty() {
        lines.extend(["".into(), "**Document problems found**".into(), "".into()]);
        let mut kinds: Vec<&'static str> = Vec::new();
        for issue in &audit.issues {
            if !kinds.contains(&issue.kind) {
                kinds.push(issue.kind);
            }
        }
        for kind in kinds {
            let entries: Vec<&Issue> = audit.issues.iter().filter(|i| i.kind == kind).collect();
            let sample = entries
                .iter()
                .take(4)
                .map(|e| format!("line {} \u{2014} {}", e.line, e.detail))
                .collect::<Vec<_>>()
                .join("; ");
            let more = if entries.len() > 4 {
                format!(" (and {} more)", entries.len() - 4)
            } else {
                String::new()
            };
            let label = match kind {
                "placeholder" => "Placeholder content",
                "leaked-chat" => "Chat history leaked into the document",
                "broken-markdown" => "Broken Markdown emphasis",
                "empty-section" => "Empty sections",
                other => other,
            };
            lines.push(format!("- **{label}:** {sample}{more}"));
        }
    }
    if !audit.duplicate_headings.is_empty() {
        lines.push(format!(
            "- **Duplicate headings:** {}",
            audit
                .duplicate_headings
                .iter()
                .map(|t| format!("\u{201c}{t}\u{201d}"))
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    if audit.issues.is_empty() && !audit.halted && audit.gate.is_none() {
        lines.push(format!(
            "The document is {} words with {} heading(s). No halt stub, placeholder section, leaked \
transcript or broken emphasis was found.",
            grouped(audit.words as u64),
            audit.headings.len()
        ));
        if !audit.headings.is_empty() {
            lines.extend(["".into(), "**Outline**".into(), "".into()]);
            for heading in audit.headings.iter().take(20) {
                lines.push(format!(
                    "- {}{}",
                    "  ".repeat(heading.level - 1),
                    heading.title
                ));
            }
        }
    }
    if let Some(found) = found.filter(|f| !f.hits.is_empty()) {
        lines.extend(["".into(), "**Matching passages**".into(), "".into()]);
        lines.extend(hit_lines(found));
    }
    lines.join("\n").trim().to_string()
}

/// `render_presence`: which query terms exist in the draft, stated plainly.
pub fn render_presence(found: &Found) -> String {
    if found.terms.is_empty() {
        return String::new();
    }
    let quote = |terms: Vec<&String>| {
        terms
            .iter()
            .map(|t| format!("\u{201c}{t}\u{201d}"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let present: Vec<&String> = found
        .counts
        .iter()
        .filter(|(_, n)| *n > 0)
        .map(|(t, _)| t)
        .collect();
    let mut parts = Vec::new();
    if !present.is_empty() {
        parts.push(format!("found {}", quote(present)));
    }
    if !found.missing.is_empty() {
        parts.push(format!(
            "not found {}",
            quote(found.missing.iter().collect())
        ));
    }
    format!("**In this draft:** {}.", parts.join("; "))
}

/// `render_no_hits`: the answer when nothing in the draft matches.
pub fn render_no_hits(found: &Found, audit: &Audit) -> String {
    if found.terms.is_empty() {
        return "Give me a word or phrase to look for in the draft.".into();
    }
    let quoted = found
        .terms
        .iter()
        .map(|t| format!("\u{201c}{t}\u{201d}"))
        .collect::<Vec<_>>()
        .join(", ");
    let mut lines = vec![
        format!("No occurrence of {quoted} was found in the open draft."),
        String::new(),
        format!(
            "The draft is {} words across {} heading(s).",
            grouped(audit.words as u64),
            audit.headings.len()
        ),
    ];
    if !audit.headings.is_empty() {
        lines.extend([
            "".into(),
            "Headings currently in the document:".into(),
            "".into(),
        ]);
        for heading in audit.headings.iter().take(12) {
            lines.push(format!("- {}", heading.title));
        }
    }
    lines.join("\n")
}
