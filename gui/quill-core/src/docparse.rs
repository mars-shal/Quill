//! A draft's markdown as the section tree the long-form engines read: the part of
//! `utilis/documentparser.py` that `api.py`'s `_chat_dispatch` uses,
//! `DocumentParser(provider=...).parse_text(draft[:20000], name="chat-draft.md", persist=False)`.
//!
//! | here                        | Python                                              |
//! |-----------------------------|-----------------------------------------------------|
//! | [`parse_text`]              | `DocumentParser.parse_text` (`persist=False`)        |
//! | [`parse_text_deterministic`]| the same with `llm_restructuring=False`              |
//!
//! The parse is deterministic first: the markdown is normalised (converter escapes undone,
//! fence-less code wrapped in a fence, repeated paragraphs dropped), each line is classified,
//! and a walker with a stack builds the heading tree and pairs every heading with the blocks
//! under it. Then a cleanup pass sends each flat, prose-heavy section to the model, which only
//! groups its blocks by index and names the groups: the text itself never comes back from the
//! model, so it cannot drift.
//!
//! The result is the dict the Python returns (`unique_id`, `title`, `markdown`, `sections`,
//! `heading_candidates`), as a `serde_json::Value`, so it feeds
//! [`crate::writing::write_document`], [`crate::concepts::ConceptEngine`] and
//! [`crate::writing::plan::source_plan`] as it is. Nothing is stored: `persist=False` is the
//! only mode a chat turn uses.
//!
//! What differs from the Python, none of it in the tree a reply gives:
//! * Only conservative heading detection exists (`CONSERVATIVE_HEADINGS = True`, the default
//!   the chat path never overrides): bold and ALLCAPS lines stay body text and are counted as
//!   `heading_candidates`.
//! * The calls run one after another where the Python ran two at a time, and there is no
//!   token-per-minute pacing: the provider call retries and recovers on its own
//!   ([`crate::llm::complete`]).
//! * [`crate::llm::Call`] carries one prompt, so a retry after an unparseable reply puts the
//!   previous reply and the correction in the prompt instead of in extra chat messages.
//! * A failed call keeps the section's flat blocks, as every failure of the Python does; the
//!   rate-limit sleep of 15 seconds before a third try is left to the provider layer.

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;

use serde_json::{json, Map, Value};

use crate::chat::ResolvedProvider;
use crate::error::AppResult;
use crate::llm::{complete, Call};
use crate::research::text::re;
use crate::verify::{py_strip, splitlines};

/// `_FLAT_BLOCK_THRESHOLD`: this many blocks with no children make a section a candidate.
const FLAT_BLOCK_THRESHOLD: usize = 6;
/// `_MIN_CHARS_FOR_LLM`: smaller sections are not worth a call.
const MIN_CHARS_FOR_LLM: usize = 400;
/// `_MAX_BLOCKS_FOR_LLM` and `_MAX_CHARS_FOR_LLM`: the per-call caps (the prompt carries stems).
const MAX_BLOCKS_FOR_LLM: usize = 120;
const MAX_CHARS_FOR_LLM: usize = 22000;
/// `_MAX_ATTEMPTS`: one try and up to two with feedback.
const MAX_ATTEMPTS: usize = 3;
/// `_COMPACT_STEM`: characters of each block the prompt shows.
const COMPACT_STEM: usize = 160;
/// What the chat path parses of a draft (`draft[:20000]`).
pub const CHAT_DRAFT_CHARS: usize = 20000;

const SYSTEM_PROMPT: &str = "You are a structural document reconstruction agent. Rebuild the internal hierarchy (blocks and subsections) of unformatted or partially formatted document fragments. Preserve all text VERBATIM: never paraphrase, summarize, or omit any content, including code, tables, and paragraphs. Reply with ONLY a valid JSON object matching the requested schema - no markdown code fences, no prose, no schema echo.";

const JSON_NUDGE: &str = "Your previous response was not valid JSON. Return ONLY the JSON object matching the schema {\"children\": [{\"title\": \"...\", \"block_indices\": [0, 2]}]} - no prose, no fences.";

/// One content block (`ContentBlock`).
#[derive(Debug, Clone)]
struct Block {
    kind: &'static str,
    content: String,
    metadata: Value,
}

impl Block {
    fn new(kind: &'static str, content: String) -> Self {
        Self {
            kind,
            content,
            metadata: json!({}),
        }
    }

    fn with(kind: &'static str, content: String, metadata: Value) -> Self {
        Self {
            kind,
            content,
            metadata,
        }
    }

    fn to_value(&self) -> Value {
        json!({"type": self.kind, "content": self.content, "metadata": self.metadata})
    }

    fn chars(&self) -> usize {
        self.content.chars().count()
    }
}

/// One section of the tree (`DocumentSection`).
#[derive(Debug, Clone)]
struct Section {
    level: i64,
    no: Option<String>,
    title: String,
    blocks: Vec<Block>,
    children: Vec<Section>,
}

impl Section {
    fn to_value(&self) -> Value {
        json!({
            "level": self.level,
            "no": self.no,
            "title": self.title,
            "blocks": self.blocks.iter().map(Block::to_value).collect::<Vec<_>>(),
            "children": self.children.iter().map(Section::to_value).collect::<Vec<_>>(),
        })
    }
}

// ---------------------------------------------------------------------------
// Normalising
// ---------------------------------------------------------------------------

fn is_code_line(line: &str, active: bool) -> bool {
    let s = py_strip(line);
    if s.is_empty() {
        return false;
    }
    if s.starts_with("//")
        || re!(r"(?i)^#\s*(?:define|include|if|ifdef|ifndef|elif|else|endif|pragma|undef)\b")
            .is_match(s)
        || re!(r"(?i)^(?:int|void|char|float|double|unsigned|long|short|const|static|enum|struct|typedef|bool|byte|word)\b").is_match(s)
        || re!(r#"(?i)^define\s+(?:[A-Z][A-Z0-9_]*|\w+\s*\()|^include\s*[<"']"#).is_match(s)
        || re!(r"^\s*(?:Serial\.|pinMode|digitalRead|digitalWrite|analogRead|analogWrite|millis\(|delay\(|sizeof\(|return|break|continue)\b").is_match(s)
        || re!(r"[{}]\s*$").is_match(s)
    {
        return true;
    }
    active
        && (s.contains(';')
            || (s.contains('(') && s.contains(')'))
            || re!(r"^[A-Z][A-Z0-9_]*,?\s*$").is_match(s)
            || s.contains(" = ")
            || s.contains("->")
            || s.contains("::"))
}

/// `_wrap_code_islands`: fence-less code runs become one ```cpp block, so they parse as a
/// verbatim code block and not as fake headings. Existing fences are barriers.
fn wrap_code_islands(lines: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let (mut i, n) = (0, lines.len());
    let mut in_fence = false;
    while i < n {
        let s = py_strip(&lines[i]);
        if s.starts_with("```") {
            out.push(lines[i].clone());
            in_fence = !in_fence;
            i += 1;
            continue;
        }
        if in_fence || !is_code_line(&lines[i], false) {
            out.push(lines[i].clone());
            i += 1;
            continue;
        }
        let mut island = vec![lines[i].clone()];
        let mut j = i + 1;
        let mut pending_blank: Vec<String> = Vec::new();
        while j < n {
            let lj = &lines[j];
            let ls = py_strip(lj);
            if ls.is_empty() {
                pending_blank.push(lj.clone());
                j += 1;
                continue;
            }
            if ls.starts_with("```") {
                break;
            }
            if is_code_line(lj, true) {
                island.append(&mut pending_blank);
                island.push(lj.clone());
                j += 1;
                continue;
            }
            break;
        }
        let code_count = island
            .iter()
            .filter(|x| !py_strip(x).is_empty() && is_code_line(x, true))
            .count();
        if code_count >= 3 {
            out.push("```cpp".into());
            out.extend(island.iter().map(|x| py_strip(x).to_string()));
            out.push("```".into());
        } else {
            out.extend(island);
        }
        i = j;
    }
    out
}

/// `_normalise`: converter escapes undone, images marked, code islands fenced, and a paragraph
/// identical to the one before it dropped.
fn normalise(text: &str) -> String {
    let text = text.replace('\u{a0}', " ");
    let mut out: Vec<String> = Vec::new();
    let mut in_code = false;
    for line in splitlines(&text) {
        let mut line = line.to_string();
        if !in_code {
            line = re!(r"!\[[^\]]*\]\([^)]*\)")
                .replace_all(&line, "[IMG]")
                .into_owned();
        }
        line = re!(r"\\([_*#\[\]()\\`+=\-<>|.,;:!?/])")
            .replace_all(&line, "$1")
            .into_owned();
        if let Some(m) = re!(r"^\s*`{3,}(\w*)\s*$").captures(&line) {
            in_code = !in_code;
            line = format!("```{}", &m[1]);
        }
        out.push(
            line.trim_end_matches(crate::research::text::is_py_space)
                .to_string(),
        );
    }
    let wrapped = wrap_code_islands(&out);
    let joined = wrapped.join("\n\n");
    let mut keep: Vec<&str> = Vec::new();
    let mut prev: Option<String> = None;
    for paragraph in joined.split("\n\n") {
        let key = crate::research::text::flat(paragraph).to_lowercase();
        if prev.as_deref() != Some(key.as_str()) {
            keep.push(paragraph);
            prev = Some(key);
        }
    }
    keep.join("\n\n")
}

// ---------------------------------------------------------------------------
// Classifying lines
// ---------------------------------------------------------------------------

/// What `_classify_line` says of one line.
struct Line {
    kind: String,
    level: i64,
    no: Option<String>,
    val: String,
    candidate: Option<&'static str>,
}

impl Line {
    fn plain(kind: &str, val: &str) -> Self {
        Self {
            kind: kind.into(),
            level: 1,
            no: None,
            val: val.into(),
            candidate: None,
        }
    }

    fn heading(kind: String, level: i64, no: Option<String>, val: String) -> Self {
        Self {
            kind,
            level,
            no,
            val,
            candidate: None,
        }
    }

    fn is_heading(&self) -> bool {
        matches!(self.kind.as_str(), "h1?" | "h?" | "h2?" | "h3?" | "h4?")
    }
}

/// `_clean_title_string`.
fn clean_title(s: &str, strip_trailing_number: bool) -> String {
    let s = py_strip(s);
    let s = re!(r"^#+\s*").replace(s, "");
    let s = py_strip(s.trim_matches('*')).to_string();
    if strip_trailing_number {
        py_strip(&re!(r"\s+\b\d{1,4}\s*$").replace(&s, "")).to_string()
    } else {
        s
    }
}

/// `_match_chapter`: `(no, title, matched)` of a CHAPTER, PART or APPENDIX heading.
fn match_chapter(s: &str) -> (Option<String>, String, bool) {
    if re!(r"(?i)^APPENDIX\b").is_match(s) {
        return match re!(r"(?i)^APPENDIX\b[\s:\u{2014}-]*([A-Z])?[\s:\u{2014}-]*(.*)$").captures(s)
        {
            Some(m) => (
                m.get(1).map(|g| g.as_str().to_string()),
                py_strip(m.get(2).map_or("", |g| g.as_str())).to_string(),
                true,
            ),
            None => (None, String::new(), false),
        };
    }
    let Some(m) = re!(
        r"(?i)^(?:CHAPTER|PART|APPENDIX)\b[\s:\u{2014}-]*(\d+|[IVXLCDM]+)?[\s:\u{2014}-]*(.*)$"
    )
    .captures(s) else {
        return (None, String::new(), false);
    };
    let mut no = m.get(1).map(|g| g.as_str().to_string());
    let title = py_strip(m.get(2).map_or("", |g| g.as_str())).to_string();
    if let Some(value) = &no {
        if !value.chars().all(|c| c.is_ascii_digit()) {
            let single = value.chars().count() == 1;
            let drop = if single {
                !"IVX".contains(&value.to_uppercase())
            } else {
                !re!(r"^M{0,4}(?:CM|CD|D?C{0,3})(?:XC|XL|L?X{0,3})(?:IX|IV|V?I{0,3})$")
                    .is_match(value)
            };
            if drop {
                no = None;
            }
        }
    }
    (no, title, true)
}

/// `_classify_line`, with conservative headings.
fn classify_line(line: &str, prev_blank: bool, suppress_plain: bool) -> Line {
    let s = py_strip(line);
    if s.is_empty() {
        return Line::plain("blank", "");
    }
    if s.starts_with("```") {
        return Line::plain("fence", s);
    }
    if s.starts_with('|') {
        return Line::plain("table", s);
    }
    if s.starts_with("//")
        || re!(r"(?i)^#\s*(?:define|include|if|ifdef|ifndef|elif|else|endif|pragma|undef)\b")
            .is_match(s)
    {
        return Line::plain("body", s);
    }

    if s.starts_with('#') && prev_blank {
        let level = (s.chars().take_while(|c| *c == '#').count()).min(6) as i64;
        let text_part = py_strip(s.trim_start_matches('#'));
        // Bold wrappers are stripped first so "## ****2.2 SWEP SCHEDULE****" still reads as numbered.
        let target = py_strip(text_part.trim_start_matches('*').trim_end_matches('*'));
        // A converter can wrap a C preprocessor line in a heading ("# **define SENSOR_PIN A0**").
        if re!(r"(?i)^#\s*(?:define|include|if|ifdef|ifndef|elif|else|endif|pragma|undef)\b")
            .is_match(target)
            || target.contains("//")
        {
            return Line {
                candidate: Some("code_heading"),
                ..Line::plain("body", s)
            };
        }
        if let Some(m) = re!(r"^(\d+(?:\.\d+)+)[\s.)]+\s*(\S.*)$").captures(target) {
            return Line::heading(
                "h?".into(),
                level,
                Some(m[1].to_string()),
                clean_title(&m[2], true),
            );
        }
        let (no, title, matched) = match_chapter(target);
        if matched {
            let basis = if title.is_empty() { target } else { &title };
            return Line::heading("h1?".into(), 1, no, clean_title(basis, true));
        }
        return Line::heading(
            format!("h{level}?"),
            level,
            None,
            clean_title(text_part, false),
        );
    }

    let list_or_body = |s: &str| {
        if re!(r"^[\*\-\u{2022}]\s+").is_match(s) {
            Line::plain("bullets", s)
        } else if re!(r"^\d{1,3}[.)]\s+\S").is_match(s) {
            Line::plain("numbered_list", s)
        } else {
            Line::plain("body", s)
        }
    };
    if suppress_plain {
        return list_or_body(s);
    }

    let (no, title, matched) = match_chapter(s);
    if matched && prev_blank {
        let basis = if title.is_empty() { s } else { &title };
        return Line::heading("h1?".into(), 1, no, clean_title(basis, true));
    }
    if prev_blank {
        if let Some(m) = re!(r"^(\d+(?:\.\d+)+)[\s.)]+\s*(\S.*)$").captures(s) {
            let level = (m[1].split('.').count() as i64).max(2);
            return Line::heading(
                "h?".into(),
                level,
                Some(m[1].to_string()),
                clean_title(&m[2], true),
            );
        }
        if re!(r"^\*\*([^*]{2,120})\*\*:?\s*$").is_match(s) {
            // Plausible, but indistinguishable from inline emphasis: body text, counted.
            return Line {
                candidate: Some("bold"),
                ..Line::plain("body", s)
            };
        }
    }

    let letters: String = s.chars().filter(char::is_ascii_alphabetic).collect();
    let n = letters.chars().count();
    if prev_blank
        && !letters.is_empty()
        && letters.chars().all(|c| c.is_ascii_uppercase())
        && 3 < n
        && n < 90
    {
        // Code and identifier false positives, and ASCII flow diagrams, are plain body text.
        if !s.contains(' ')
            || s.contains('_')
            || s.contains("//")
            || s.contains('[')
            || s.contains(']')
            || s.chars().any(|c| {
                "\u{2192}\u{2190}\u{2191}\u{2193}\u{250c}\u{2510}\u{2514}\u{2518}\u{2500}\u{2502}"
                    .contains(c)
            })
        {
            return Line::plain("body", s);
        }
        return Line {
            candidate: Some("allcaps"),
            ..Line::plain("body", s)
        };
    }
    list_or_body(s)
}

// ---------------------------------------------------------------------------
// Assembling blocks
// ---------------------------------------------------------------------------

/// `_parse_table_block`.
fn table_block(text: &str) -> Block {
    let mut headers: Vec<String> = Vec::new();
    let mut rows: Vec<Vec<String>> = Vec::new();
    let lines: Vec<&str> = text
        .lines()
        .map(py_strip)
        .filter(|l| !l.is_empty())
        .collect();
    for (idx, line) in lines.iter().enumerate() {
        if re!(r"^\|[\s\-:|]+\|$").is_match(line) {
            continue;
        }
        let cells: Vec<String> = line
            .trim_matches('|')
            .split('|')
            .map(|c| py_strip(c).to_string())
            .collect();
        if headers.is_empty() && idx == 0 {
            headers = cells;
        } else {
            rows.push(cells);
        }
    }
    Block::with(
        "table",
        text.to_string(),
        json!({"headers": headers, "rows": rows}),
    )
}

/// `_assemble_blocks`: the blocks of one section's body text.
fn assemble_blocks(text: &str) -> Vec<Block> {
    let mut blocks: Vec<Block> = Vec::new();
    let paragraphs: Vec<&str> = text.split("\n\n").collect();
    let mut in_code = false;
    let mut code_buf: Vec<&str> = Vec::new();
    let mut code_lang = String::new();
    let mut p_idx = 0;
    while p_idx < paragraphs.len() {
        let p = paragraphs[p_idx];
        let stripped = py_strip(p);
        if stripped.is_empty() {
            p_idx += 1;
            continue;
        }
        if stripped.starts_with("```") {
            if in_code {
                blocks.push(Block::with(
                    "code",
                    code_buf.join("\n"),
                    json!({"lang": code_lang}),
                ));
                code_buf.clear();
                in_code = false;
            } else {
                in_code = true;
                code_lang = py_strip(&stripped[3..]).to_string();
            }
            p_idx += 1;
            continue;
        }
        if in_code {
            code_buf.push(p);
            p_idx += 1;
            continue;
        }
        if stripped.starts_with('|') {
            let mut table_lines = vec![stripped];
            let mut look = p_idx + 1;
            while look < paragraphs.len() {
                let next = py_strip(paragraphs[look]);
                if next.is_empty() {
                    look += 1;
                    continue;
                }
                if next.starts_with('|') {
                    table_lines.push(next);
                    p_idx = look;
                    look += 1;
                } else {
                    break;
                }
            }
            blocks.push(table_block(&table_lines.join("\n")));
            p_idx += 1;
            continue;
        }
        if stripped.starts_with("[IMG]") {
            let (mut caption, mut figure) = (String::new(), Value::Null);
            let mut look = p_idx + 1;
            while look < paragraphs.len() && py_strip(paragraphs[look]).is_empty() {
                look += 1;
            }
            if look < paragraphs.len() {
                let next = py_strip(paragraphs[look]);
                if let Some(m) =
                    re!(r"(?i)^(?:Figure|Fig\.?)\s*(\d+)[\s:\u{2014}.-]+(.+)$").captures(next)
                {
                    figure = m[1].parse::<i64>().map_or(Value::Null, |n| json!(n));
                    caption = next.to_string();
                    p_idx = look;
                }
            }
            let content = if caption.is_empty() {
                stripped.to_string()
            } else {
                format!("[IMG]\n{caption}")
            };
            blocks.push(Block::with(
                "figure",
                content,
                json!({"placeholder": true, "figure_number": figure, "caption": caption}),
            ));
            p_idx += 1;
            continue;
        }
        let block = if re!(r"^[\*\-\u{2022}]\s+").is_match(stripped) {
            Block::new("bullets", stripped.to_string())
        } else if re!(r"^\d{1,3}[.)]\s+\S").is_match(stripped) {
            Block::new("numbered_list", stripped.to_string())
        } else if stripped.starts_with('>') || stripped.starts_with('"') {
            Block::new("quote", stripped.to_string())
        } else {
            Block::new("paragraph", stripped.to_string())
        };
        blocks.push(block);
        p_idx += 1;
    }
    blocks
}

// ---------------------------------------------------------------------------
// The heading tree
// ---------------------------------------------------------------------------

/// A node while the walker still holds the stack of open ones.
struct Node {
    section: Section,
    children: Vec<usize>,
}

fn into_tree(nodes: &mut [Option<Node>], at: usize) -> Section {
    let node = nodes[at].take().expect("each node is taken once");
    let mut section = node.section;
    section.children = node
        .children
        .into_iter()
        .map(|child| into_tree(nodes, child))
        .collect();
    section
}

/// `_extract_title`.
fn extract_title(name: &str, markdown: &str) -> String {
    for line in splitlines(markdown).into_iter().take(25) {
        let s = py_strip(line);
        if s.is_empty() || s.starts_with("```") || s.starts_with('|') || s.starts_with("[IMG]") {
            continue;
        }
        if s.starts_with('#') {
            let cleaned = py_strip(
                s.trim_start_matches('#')
                    .trim_matches(|c| c == '*' || c == ' '),
            );
            if !cleaned.is_empty() {
                return clean_title(cleaned, false);
            }
        }
        let letters: String = s.chars().filter(char::is_ascii_alphabetic).collect();
        let n = letters.chars().count();
        if !letters.is_empty()
            && letters.chars().all(|c| c.is_ascii_uppercase())
            && 3 < n
            && n < 90
            && !match_chapter(s).2
        {
            return clean_title(s, false);
        }
    }
    let base = name.rsplit(['/', '\\']).next().unwrap_or(name);
    let stem = match base.rfind('.') {
        Some(dot) if dot > 0 => &base[..dot],
        _ => base,
    };
    let cleaned = crate::research::text::flat(&re!(r"[\-_]+").replace_all(stem, " "));
    if cleaned.is_empty() {
        "Untitled Document".into()
    } else {
        cleaned
    }
}

/// The walker of `parse_text`: flush the buffer to the open node *before* opening the next
/// heading, so a title never takes the previous section's body.
fn build_tree(markdown: &str) -> (Vec<Section>, BTreeMap<String, i64>) {
    let lines = splitlines(markdown);
    let mut nodes: Vec<Option<Node>> = Vec::new();
    let mut roots: Vec<usize> = Vec::new();
    let mut stack: Vec<usize> = Vec::new();
    let mut buffer: Vec<&str> = Vec::new();
    let mut candidates: BTreeMap<String, i64> = BTreeMap::new();
    let (mut in_toc, mut in_code) = (false, false);

    fn flush(
        buffer: &mut Vec<&str>,
        nodes: &mut Vec<Option<Node>>,
        roots: &mut Vec<usize>,
        stack: &mut Vec<usize>,
    ) {
        if buffer.is_empty() {
            return;
        }
        let body = py_strip(&buffer.join("\n")).to_string();
        buffer.clear();
        if body.is_empty() {
            return;
        }
        let blocks = assemble_blocks(&body);
        if let Some(&top) = stack.last() {
            nodes[top]
                .as_mut()
                .expect("an open node")
                .section
                .blocks
                .extend(blocks);
        } else {
            // Content before the first heading becomes a Preamble.
            nodes.push(Some(Node {
                section: Section {
                    level: 1,
                    no: None,
                    title: "Preamble".into(),
                    blocks,
                    children: Vec::new(),
                },
                children: Vec::new(),
            }));
            roots.push(nodes.len() - 1);
            stack.push(nodes.len() - 1);
        }
    }

    for (idx, line) in lines.iter().enumerate() {
        if py_strip(line).starts_with("```") {
            in_code = !in_code;
            buffer.push(line);
            continue;
        }
        if in_code {
            buffer.push(line);
            continue;
        }
        let prev_blank = idx == 0 || py_strip(lines[idx - 1]).is_empty();
        let class = classify_line(line, prev_blank, in_toc);
        if let Some(kind) = class.candidate {
            *candidates.entry(kind.to_string()).or_insert(0) += 1;
        }
        if !class.is_heading() {
            buffer.push(line);
            continue;
        }
        if re!(r"(?i)^table\s+of\s+contents$").is_match(&class.val) {
            in_toc = true;
        } else if py_strip(line).starts_with('#') {
            in_toc = false;
        }
        flush(&mut buffer, &mut nodes, &mut roots, &mut stack);
        let level = class.level;
        nodes.push(Some(Node {
            section: Section {
                level,
                no: class.no,
                title: class.val,
                blocks: Vec::new(),
                children: Vec::new(),
            },
            children: Vec::new(),
        }));
        let new = nodes.len() - 1;
        while stack
            .last()
            .is_some_and(|&top| nodes[top].as_ref().expect("an open node").section.level >= level)
        {
            stack.pop();
        }
        match stack.last() {
            Some(&top) => nodes[top]
                .as_mut()
                .expect("an open node")
                .children
                .push(new),
            None => roots.push(new),
        }
        stack.push(new);
    }
    flush(&mut buffer, &mut nodes, &mut roots, &mut stack);
    let tree = roots
        .into_iter()
        .map(|root| into_tree(&mut nodes, root))
        .collect();
    (tree, candidates)
}

// ---------------------------------------------------------------------------
// Restructuring flat sections with the model
// ---------------------------------------------------------------------------

fn needs_restructuring(node: &Section) -> bool {
    if !node.children.is_empty() || node.blocks.len() < FLAT_BLOCK_THRESHOLD {
        return false;
    }
    let total: usize = node.blocks.iter().map(Block::chars).sum();
    if total < MIN_CHARS_FOR_LLM {
        return false;
    }
    // Only worth it for mostly undifferentiated prose.
    let non_prose = node
        .blocks
        .iter()
        .filter(|b| matches!(b.kind, "bullets" | "numbered_list" | "table" | "code"))
        .count();
    let prose = node.blocks.iter().filter(|b| b.kind == "paragraph").count();
    prose > 0 && prose >= non_prose
}

fn blocks_verbatim(blocks: &[Block]) -> String {
    blocks
        .iter()
        .map(|b| match b.kind {
            "figure" => b.metadata["caption"]
                .as_str()
                .filter(|c| !c.is_empty())
                .unwrap_or(&b.content)
                .to_string(),
            _ => b.content.clone(),
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// `_extract_first_object`: the first balanced top-level `{...}`, braces inside strings ignored.
fn first_object(raw: &str) -> Option<&str> {
    let start = raw.find('{')?;
    let (mut depth, mut in_str, mut esc) = (0i64, false, false);
    for (i, ch) in raw[start..].char_indices() {
        if esc {
            esc = false;
            continue;
        }
        match ch {
            '\\' if in_str => esc = true,
            '"' => in_str = !in_str,
            '{' if !in_str => depth += 1,
            '}' if !in_str => {
                depth -= 1;
                if depth == 0 {
                    return Some(&raw[start..=start + i]);
                }
            }
            _ => {}
        }
    }
    None
}

/// `_extract_json`.
fn extract_json(raw: &str) -> Option<Map<String, Value>> {
    let raw = py_strip(raw);
    [Some(raw), first_object(raw)]
        .into_iter()
        .flatten()
        .find_map(|candidate| {
            serde_json::from_str::<Value>(candidate)
                .ok()
                .and_then(|v| v.as_object().cloned())
                .or_else(|| crate::assist::parse_object(candidate))
        })
}

/// `_compacted_section`: the chunk's blocks regrouped by the model's `block_indices`; blocks it
/// did not assign stay with the parent. Titles and grouping come from the model, text never.
fn compacted_section(node: &Section, chunk: &[Block], payload: &Map<String, Value>) -> Section {
    let mut assigned = vec![false; chunk.len()];
    let mut children: Vec<Section> = Vec::new();
    for child in payload
        .get("children")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_object)
    {
        let title = child
            .get("title")
            .and_then(Value::as_str)
            .map(py_strip)
            .unwrap_or_default()
            .trim_end_matches(['.', ':', '-', ' ']);
        let Some(indices) = child.get("block_indices").and_then(Value::as_array) else {
            continue;
        };
        let mut keep: Vec<Block> = Vec::new();
        for index in indices.iter().filter_map(Value::as_i64) {
            if let Some(slot) = usize::try_from(index).ok().filter(|&i| i < chunk.len()) {
                assigned[slot] = true;
                keep.push(chunk[slot].clone());
            }
        }
        if !title.is_empty() && !keep.is_empty() {
            children.push(Section {
                level: node.level + 1,
                no: None,
                title: clean_title(title, false),
                blocks: keep,
                children: Vec::new(),
            });
        }
    }
    Section {
        level: node.level,
        no: node.no.clone(),
        title: node.title.clone(),
        blocks: chunk
            .iter()
            .zip(&assigned)
            .filter(|(_, taken)| !**taken)
            .map(|(b, _)| b.clone())
            .collect(),
        children,
    }
}

fn compact_body(blocks: &[Block]) -> String {
    blocks
        .iter()
        .enumerate()
        .map(|(i, b)| {
            let raw = if b.kind == "figure" {
                b.metadata["caption"]
                    .as_str()
                    .filter(|c| !c.is_empty())
                    .unwrap_or(&b.content)
            } else {
                &b.content
            };
            let stem: String = crate::research::text::flat(raw)
                .chars()
                .take(COMPACT_STEM)
                .collect();
            format!("[{i}] ({}) {stem}  <{} chars>", b.kind, b.chars())
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// `_restructure_chunk`: one call (three tries) for one chunk of a section's blocks.
async fn restructure_chunk(
    provider: &ResolvedProvider,
    node: &Section,
    chunk: &[Block],
    index: usize,
    total: usize,
) -> Option<Section> {
    if py_strip(&blocks_verbatim(chunk)).is_empty() {
        return None;
    }
    let prompt = format!(
        "Group the blocks below into logical subsections of '{title}'.\nThis is part {part} of {total}. Each block is listed as [index] (type) short stem (approximate length) -- ONLY the stem is shown, not the full text.\n\n--- BLOCKS ---\n{body}\n---\n\nReturn ONLY valid JSON in this exact shape:\n{{\n    \"children\": [\n        {{\n            \"title\": \"Subsection heading\",\n            \"block_indices\": [0, 2, 3]\n        }}\n    ]\n}}\n\nRULES:\n- \"block_indices\" may reference ONLY indices that exist in the list above.\n- Group consecutive blocks covering the same topic; you MAY return an empty \"children\" list if the blocks form one cohesive section.\n- Choose headings that genuinely reflect the material; never invent numbered section numbers.\n- Blocks you do not assign to any child stay at the parent level automatically -- assign them only when a real subsection boundary exists.\n- Respond with ONLY the JSON object; no prose, no fences, no block content.\n",
        title = node.title,
        part = index + 1,
        body = compact_body(chunk),
    );
    let mut asked = prompt.clone();
    for attempt in 0..MAX_ATTEMPTS {
        let raw = complete(
            provider,
            Call {
                prompt: &asked,
                system: SYSTEM_PROMPT,
                temperature: Some(0.0),
                ..Call::default()
            },
        )
        .await
        .map_err(|error| {
            tracing::warn!(
                "[LLM] restructuring '{}' failed ({error}); keeping flat blocks",
                node.title
            )
        })
        .ok()?;
        if let Some(payload) = extract_json(&raw) {
            return Some(compacted_section(node, chunk, &payload));
        }
        tracing::warn!(
            "[LLM] could not parse JSON for '{}' (attempt {})",
            node.title,
            attempt + 1
        );
        asked = format!("{prompt}\n\n{raw}\n\n{JSON_NUDGE}");
    }
    None
}

/// `_split_into_chunks`.
fn split_into_chunks(blocks: &[Block]) -> Vec<Vec<Block>> {
    let mut chunks: Vec<Vec<Block>> = Vec::new();
    let mut current: Vec<Block> = Vec::new();
    let mut chars = 0;
    for block in blocks {
        let size = block.chars();
        if !current.is_empty()
            && (current.len() >= MAX_BLOCKS_FOR_LLM || chars + size > MAX_CHARS_FOR_LLM)
        {
            chunks.push(std::mem::take(&mut current));
            chars = 0;
        }
        current.push(block.clone());
        chars += size;
    }
    if !current.is_empty() {
        chunks.push(current);
    }
    chunks
}

/// `_llm_restructure`: re-derives a flat section's subsections; any failure keeps its blocks.
async fn llm_restructure(provider: &ResolvedProvider, node: &mut Section) -> bool {
    if py_strip(&blocks_verbatim(&node.blocks)).is_empty() {
        return false;
    }
    let chunks = split_into_chunks(&node.blocks);
    let mut blocks: Vec<Block> = Vec::new();
    let mut children: Vec<Section> = Vec::new();
    let mut any = false;
    for (i, chunk) in chunks.iter().enumerate() {
        match restructure_chunk(provider, node, chunk, i, chunks.len()).await {
            Some(done) if !done.blocks.is_empty() || !done.children.is_empty() => {
                any = true;
                children.extend(done.children);
                blocks.extend(done.blocks);
            }
            // A failed chunk keeps its original flat content verbatim.
            _ => blocks.extend(chunk.iter().cloned()),
        }
    }
    if !any || blocks.is_empty() {
        return false;
    }
    node.blocks = blocks;
    node.children = children;
    true
}

/// `_trim_redundant`: ghost subsections (a title repeating the parent's, or a bare
/// "Subsection 2.2") are dropped and their blocks hoisted into the parent.
fn trim_redundant(node: &mut Section) {
    let squash = |t: &str| py_strip(&re!(r"[^A-Za-z0-9]+").replace_all(t, "")).to_lowercase();
    let mut kept: Vec<Section> = Vec::new();
    for mut child in std::mem::take(&mut node.children) {
        trim_redundant(&mut child);
        let (child_title, parent_title) = (squash(&child.title), squash(&node.title));
        let duplicate = !child_title.is_empty()
            && child_title == parent_title
            && child_title.chars().count() > 3;
        let placeholder = re!(r"(?i)^(?:subsection|sub-section|section)?\s*\d+(?:\.\d+)*\s*$")
            .is_match(py_strip(&child.title));
        if duplicate || placeholder {
            node.blocks.append(&mut child.blocks);
        } else {
            kept.push(child);
        }
    }
    node.children = kept;
}

fn refine<'a>(
    provider: &'a ResolvedProvider,
    node: &'a mut Section,
) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>> {
    Box::pin(async move {
        if needs_restructuring(node) {
            llm_restructure(provider, node).await;
        }
        for child in &mut node.children {
            refine(provider, child).await;
        }
        trim_redundant(node);
    })
}

// ---------------------------------------------------------------------------
// The public parse
// ---------------------------------------------------------------------------

fn entry(
    name: &str,
    markdown: String,
    tree: &[Section],
    candidates: BTreeMap<String, i64>,
) -> Value {
    json!({
        "unique_id": uuid::Uuid::new_v4().to_string(),
        "title": extract_title(name, &markdown),
        "markdown": markdown,
        "sections": tree.iter().map(Section::to_value).collect::<Vec<_>>(),
        "heading_candidates": candidates,
    })
}

/// `DocumentParser(provider=...).parse_text(text, name, persist=False)`: the draft's section
/// tree, with the model regrouping every flat, prose-heavy section.
///
/// A call that fails never fails the parse: that section keeps its flat blocks. The caller
/// (a chat turn) replaces `unique_id` with its own id.
pub async fn parse_text(provider: &ResolvedProvider, text: &str, name: &str) -> AppResult<Value> {
    let markdown = normalise(text);
    let (mut tree, candidates) = build_tree(&markdown);
    for section in &mut tree {
        refine(provider, section).await;
    }
    Ok(entry(name, markdown, &tree, candidates))
}

/// `parse_text` with `llm_restructuring=False`: the deterministic tree only.
pub fn parse_text_deterministic(text: &str, name: &str) -> Value {
    let markdown = normalise(text);
    let (tree, candidates) = build_tree(&markdown);
    entry(name, markdown, &tree, candidates)
}

#[cfg(test)]
mod tests;
