//! What a chat turn is asking for, decided without a model: the sidecar's intent predicates
//! (`components/orchestrator.py`), `normalize_task_type`, `_has_substantive_draft`
//! (`api.py`) and the two text clean-ups the formatter uses. The regular expressions are
//! the Python ones, verbatim, read by [`Pattern`].

use std::sync::LazyLock;

use super::pattern::Pattern;

const DOCUMENT_NOUN: &str = r"(?:the|my|this|that|our)\s+(?:document|draft|text|note|notes|section|paragraph|essay|chapter|wording|prose|writing|language|content)";
const BARE_OBJECT: &str =
    r"(?:this|that|it|above)\b(?=\s*(?:[?.!,;:]|$|\b(?:to|for|in|so|and|but|please|now)\b))";
const TRANSFORM_VERB: &str = r"(?:rewrite|reword|rephrase|simplify|paraphrase|shorten|condense|expand|edit|revise|proofread|format|reformat|clean\s*up|tidy|translate|make)";
const EDIT_VERB: &str = r"(?:rewrite|reword|rephrase|simplify|paraphrase|shorten|condense|expand|summari[sz]e|explain|clarify|edit|revise|proofread|format|reformat|clean\s*up|tidy|translate|make)";
/// Words between a verb and its object, none of which may open "a new ..." or "the
/// different ...": that phrase turns an edit into a request for a new work.
const NOT_NEW: &str = r"(?:(?!\b(?:a|an|the)\s+(?:new|different)\b).)";

static FORMAT_INTENT: LazyLock<Pattern> = LazyLock::new(|| {
    Pattern::new(
        r"\b(format|reformat|clean\s*up|cleanup|tidy|typeset|latex|proofread|line[- ]edit|copy[- ]?edit|fix\s+(?:the\s+)?formatting)\b",
        "i",
    )
});
static NEW_WORK_INTENT: LazyLock<Pattern> =
    LazyLock::new(|| Pattern::new(r"\b(write|draft|compose|generate|create|produce)\b", "i"));
static DOCUMENT_EDIT_INTENT: LazyLock<Pattern> = LazyLock::new(|| {
    Pattern::new(
        &format!(
            r"\b{EDIT_VERB}\b{NOT_NEW}{{0,80}}?\b{DOCUMENT_NOUN}\b|\b{TRANSFORM_VERB}\b{NOT_NEW}{{0,40}}?\b{BARE_OBJECT}"
        ),
        "is",
    )
});
static DOCUMENT_STYLE_INTENT: LazyLock<Pattern> = LazyLock::new(|| {
    Pattern::new(
        r"\b(?:rewrite|reword|rephrase|simplify|paraphrase)\b.{0,80}?\b(?:in\s+(?:the\s+)?words\s+of|in\s+(?:simple|plain|everyday))\b",
        "is",
    )
});
static DOCUMENT_TRANSFORM_INTENT: LazyLock<Pattern> = LazyLock::new(|| {
    Pattern::new(
        &format!(r"\b{TRANSFORM_VERB}\b{NOT_NEW}{{0,80}}?\b(?:{DOCUMENT_NOUN}|{BARE_OBJECT})"),
        "is",
    )
});
static QUESTION_START: LazyLock<Pattern> = LazyLock::new(|| {
    Pattern::new(
        r"^\s*(?:did|does|do|is|are|was|were|has|have|had|can|could|would|will|should|where|when|why|how|what|which|who|whose)\b",
        "i",
    )
});
static DOCUMENT_REFERENCE: LazyLock<Pattern> = LazyLock::new(|| {
    Pattern::new(
        r"\b(?:it|this|that|above|the\s+(?:document|draft|text|note|notes|section|paragraph|essay|chapter|outline|run|generation|corpus|evidence|conclusion|introduction|abstract|argument|wording|prose)|my\s+(?:document|draft|text|note|notes|essay|chapter)|you\s+(?:remove|removed|keep|kept|change|changed|delete|deleted|add|added|write|wrote|include|included|use|used|fix|fixed|miss|missed)|in\s+the\s+(?:document|draft|text))\b",
        "i",
    )
});
static NEW_WORK_QUESTION: LazyLock<Pattern> = LazyLock::new(|| {
    Pattern::new(
        r"\b(?:write|draft|compose|generate|create|produce|rewrite|reword|rephrase|simplify|expand|shorten|format|reformat|translate)\b",
        "i",
    )
});
static EXPLAIN_LEAD: LazyLock<Pattern> = LazyLock::new(|| {
    Pattern::new(
        r"^\s*(?:explain|describe|define|summarise|summarize|compare|tell\s+me)\b",
        "i",
    )
});
static DRAFT_REFERENCE: LazyLock<Pattern> = LazyLock::new(|| {
    Pattern::new(
        r"\b(this|the|my)\s+(draft|document|section|essay|text|chapter)\b",
        "",
    )
});
static QUESTION_WORD: LazyLock<Pattern> = LazyLock::new(|| {
    Pattern::new(
        r"\b(what|why|how|when|where|who|which|explain|define)\b",
        "",
    )
});

/// `is_new_work_request`: the reader asks for a new piece rather than an edit.
pub fn is_new_work_request(text: &str) -> bool {
    NEW_WORK_INTENT.is_match(text)
}

/// `is_format_request`: the reader asks to tidy an existing document.
pub fn is_format_request(text: &str) -> bool {
    FORMAT_INTENT.is_match(text)
}

/// `is_document_edit_request`: the reader asks to change the open document itself.
pub fn is_document_edit_request(text: &str) -> bool {
    DOCUMENT_EDIT_INTENT.is_match(text) || DOCUMENT_STYLE_INTENT.is_match(text)
}

/// `is_document_transform_request`: a chat turn that should edit the draft rather than
/// answer it.
pub fn is_document_transform_request(text: &str) -> bool {
    (FORMAT_INTENT.is_match(text) && !NEW_WORK_INTENT.is_match(text))
        || DOCUMENT_TRANSFORM_INTENT.is_match(text)
        || DOCUMENT_STYLE_INTENT.is_match(text)
}

/// `looks_like_question`: addressed to the reader's understanding, not a new work.
pub fn looks_like_question(text: &str) -> bool {
    let value = text.trim();
    value.ends_with('?') || QUESTION_START.is_match(value) || EXPLAIN_LEAD.is_match(value)
}

/// `is_document_question`: a question about the open draft rather than a new document.
pub fn is_document_question(text: &str) -> bool {
    QUESTION_START.is_match(text)
        && DOCUMENT_REFERENCE.is_match(text)
        && !NEW_WORK_QUESTION.is_match(text)
}

/// `_TASK_TYPE_GROUPS`: every label the classifier might answer with, by task.
const TASK_GROUPS: [(&str, &[&str]); 7] = [
    (
        "WRITE",
        &[
            "WRITE",
            "WRITING",
            "DRAFT",
            "GENERATE",
            "CREATE",
            "COMPOSE",
            "DEVELOP",
            "DEVELOPMENT",
            "BUILD",
            "IMPLEMENT",
            "IMPLEMENTATION",
            "DESIGN",
            "PLAN",
            "PROPOSAL",
            "DOCUMENT",
            "DOCUMENTATION",
            "REPORT",
            "ESSAY",
            "ARTICLE",
            "THESIS",
            "DISSERTATION",
            "PAPER",
        ],
    ),
    (
        "REWRITE",
        &[
            "REWRITE",
            "EDIT",
            "REVISE",
            "REVISION",
            "IMPROVE",
            "REWORD",
            "PARAPHRASE",
            "SHORTEN",
            "EXPAND",
            "FORMAT",
            "FORMATTING",
        ],
    ),
    (
        "RESEARCH",
        &[
            "RESEARCH",
            "INVESTIGATE",
            "INVESTIGATION",
            "STUDY",
            "SURVEY",
            "GATHER",
            "COLLECT",
        ],
    ),
    (
        "CRITIQUE",
        &[
            "CRITIQUE",
            "ANALYZE",
            "ANALYSIS",
            "ANALYSE",
            "EVALUATE",
            "EVALUATION",
            "REVIEW",
            "ASSESS",
            "ASSESSMENT",
        ],
    ),
    (
        "EXPLAIN",
        &[
            "EXPLAIN",
            "EXPLANATION",
            "TEACH",
            "DEFINE",
            "DEFINITION",
            "DESCRIBE",
            "DESCRIPTION",
            "SUMMARIZE",
            "SUMMARY",
        ],
    ),
    (
        "SMALLTALK",
        &["SMALLTALK", "CHAT", "GREETING", "GREET", "HELLO"],
    ),
    (
        "SEARCH",
        &["SEARCH", "LOOKUP", "FIND", "QUESTION", "ASK", "QA", "QUERY"],
    ),
];

fn alias(token: &str) -> Option<&'static str> {
    TASK_GROUPS
        .iter()
        .find(|(_, aliases)| aliases.contains(&token))
        .map(|(task, _)| *task)
}

/// `re.sub(r"[^A-Z0-9]+", "_", value.strip().upper()).strip("_")`.
fn label_token(value: &str) -> String {
    let mut token = String::new();
    for c in value.trim().to_uppercase().chars() {
        if c.is_ascii_uppercase() || c.is_ascii_digit() {
            token.push(c);
        } else if !token.ends_with('_') {
            token.push('_');
        }
    }
    token.trim_matches('_').to_string()
}

/// `normalize_task_type`: the classifier's answer resolved to a task the dispatcher can
/// run, falling back on what the request itself says.
pub fn normalize_task_type(
    value: &str,
    task: &str,
    has_draft: bool,
    allow_search: bool,
) -> &'static str {
    let token = label_token(value);
    let mut resolved = alias(&token).or_else(|| {
        if token.is_empty() {
            None
        } else {
            alias(token.split('_').next().unwrap_or(""))
        }
    });
    if resolved.is_none() {
        let text = task.trim();
        let lower = text.to_lowercase();
        resolved = Some(if has_draft && DRAFT_REFERENCE.is_match(&lower) {
            "REWRITE"
        } else if QUESTION_WORD.is_match(&lower) || text.trim_end().ends_with('?') {
            "EXPLAIN"
        } else {
            "WRITE"
        });
        tracing::warn!("task router: {value:?} is not a task label; using {resolved:?}");
    }
    let resolved = resolved.unwrap_or("WRITE");
    if resolved == "SEARCH" && !allow_search {
        return "RESEARCH";
    }
    if matches!(resolved, "EXPLAIN" | "CRITIQUE" | "REWRITE")
        && !has_draft
        && !looks_like_question(task)
    {
        tracing::warn!("task router: {resolved} needs a draft; using WRITE");
        return "WRITE";
    }
    resolved
}

static HEADING_BLOCK: LazyLock<Pattern> =
    LazyLock::new(|| Pattern::new(r"<h[1-6][^>]*>.*?</h[1-6]>", "is"));
static ANY_TAG: LazyLock<Pattern> = LazyLock::new(|| Pattern::new(r"<[^>]+>", ""));
static MARKDOWN_HEADING: LazyLock<Pattern> =
    LazyLock::new(|| Pattern::new(r"^\s{0,3}#{1,6}\s+.*$", "m"));
static EMPTY_MARKER: LazyLock<Pattern> =
    LazyLock::new(|| Pattern::new(r"^\s*(?:[-*+]|\d+[.)])\s*$", "m"));

/// `_has_substantive_draft`: whether the open document has words, not just a placeholder
/// heading, empty list markers and markup.
pub fn has_substantive_draft(draft: &str) -> bool {
    let text = HEADING_BLOCK.replace_all(draft, " ");
    let text = ANY_TAG.replace_all(&text, " ");
    let text = MARKDOWN_HEADING.replace_all(&text, " ");
    let text = EMPTY_MARKER.replace_all(&text, " ");
    text.chars().any(char::is_alphanumeric)
}

static LEAKED_CHAT: LazyLock<Pattern> = LazyLock::new(|| {
    Pattern::new(
        r"\b(?:assistant:\s*New conversation|user:\s*(?:can|could|please|rewrite|write))\b",
        "i",
    )
});
static BLANK_RUN: LazyLock<Pattern> = LazyLock::new(|| Pattern::new(r"\n{2,}", ""));
static BROKEN_BULLET: LazyLock<Pattern> = LazyLock::new(|| Pattern::new(r"^[ \t]*\*-[ \t]+", "m"));
static BLANK_TRIPLE: LazyLock<Pattern> = LazyLock::new(|| Pattern::new(r"\n{3,}", ""));

/// `_strip_generated_noise`: chat text and broken bullets a failed plan wrote into the draft.
pub fn strip_generated_noise(text: &str) -> String {
    let kept: Vec<String> = BLANK_RUN
        .split(text)
        .into_iter()
        .filter(|block| !LEAKED_CHAT.is_match(block))
        .collect();
    BROKEN_BULLET
        .replace_all(&kept.join("\n\n"), "- ")
        .trim()
        .to_string()
}

/// `_format_chunks`: a long document split at headings, then paragraphs, so one model call
/// fits the budget.
pub fn format_chunks(text: &str, limit: usize) -> Vec<String> {
    let text = BLANK_TRIPLE.replace_all(text, "\n\n").trim().to_string();
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= limit {
        return if text.is_empty() { vec![] } else { vec![text] };
    }
    let mut chunks: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut current_len = 0usize;
    for section in split_at_headings(&chars) {
        if section.is_empty() {
            continue;
        }
        if current_len > 0 && current_len + section.len() > limit {
            chunks.push(std::mem::take(&mut current));
            current_len = 0;
        }
        if section.len() > limit {
            for paragraph in split_after_blank_lines(&section) {
                if current_len > 0 && current_len + paragraph.len() > limit {
                    chunks.push(std::mem::take(&mut current));
                    current_len = 0;
                }
                current.extend(&paragraph);
                current_len += paragraph.len();
            }
            continue;
        }
        current.extend(&section);
        current_len += section.len();
    }
    if current_len > 0 {
        chunks.push(current);
    }
    chunks
        .into_iter()
        .map(|chunk| chunk.chars().take(limit).collect::<String>())
        .filter(|chunk| !chunk.trim().is_empty())
        .collect()
}

/// `re.split(r"(?=^#{1,3} )", text, flags=re.M)`.
fn split_at_headings(chars: &[char]) -> Vec<Vec<char>> {
    let mut sections = Vec::new();
    let mut start = 0;
    for at in 1..chars.len() {
        if chars[at - 1] != '\n' {
            continue;
        }
        let hashes = chars[at..].iter().take_while(|&&c| c == '#').count();
        if (1..=3).contains(&hashes) && chars.get(at + hashes) == Some(&' ') {
            sections.push(chars[start..at].to_vec());
            start = at;
        }
    }
    sections.push(chars[start..].to_vec());
    sections
}

/// `re.split(r"(?<=\n\n)", section)`, without the empty piece a trailing blank line leaves.
fn split_after_blank_lines(section: &[char]) -> Vec<Vec<char>> {
    let mut parts = Vec::new();
    let mut start = 0;
    for at in 2..=section.len() {
        if section[at - 2] == '\n' && section[at - 1] == '\n' {
            parts.push(section[start..at].to_vec());
            start = at;
        }
    }
    if start < section.len() {
        parts.push(section[start..].to_vec());
    }
    parts
}
