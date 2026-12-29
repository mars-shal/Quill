//! Attachment blocks quoted into a chat prompt (`utilis/attachments.py`): the reader's own
//! words without them, and the heading outline an attachment carries when it asks for
//! "this format". [`crate::doctype::strip_attachments`] already removes the blocks; what
//! the router also needs is their outline and whether the request asks to follow it.

use std::sync::LazyLock;

use super::pattern::Pattern;
use super::text::splitlines;
use crate::doctype::strip_attachments;

const OUTLINE_START: &str = "=== QUILL DOCUMENT OUTLINE START ===";
const OUTLINE_END: &str = "=== QUILL DOCUMENT OUTLINE END ===";

static ATTACHMENT_BLOCK: LazyLock<Pattern> = LazyLock::new(|| {
    Pattern::new(
        r"^[ \t]*Attached file: ([^\n]*)\n(.*?)^[ \t]*--- end of [^\n]*---[ \t]*$",
        "ms",
    )
});
static OUTLINE_BLOCK: LazyLock<Pattern> = LazyLock::new(|| {
    Pattern::new(
        &format!(r"^[ \t]*{OUTLINE_START}[ \t]*\n(.*?)\n[ \t]*{OUTLINE_END}[ \t]*$"),
        "ms",
    )
});
static HEADING: LazyLock<Pattern> =
    LazyLock::new(|| Pattern::new(r"^[ \t]*(#{1,6})[ \t]+(.+?)[ \t]*#*[ \t]*$", ""));
static IMAGE: LazyLock<Pattern> = LazyLock::new(|| Pattern::new(r"!\[[^\]]*\]\([^)]*\)", ""));
static EMPHASIS: LazyLock<Pattern> = LazyLock::new(|| Pattern::new(r"\*\*|__", ""));
static WHITESPACE_RUN: LazyLock<Pattern> = LazyLock::new(|| Pattern::new(r"\s+", ""));
static TEMPLATE_REQUEST: LazyLock<Pattern> = LazyLock::new(|| {
    Pattern::new(
        r"(?:\b(?:use|follow|apply|adopt|adapt|match|copy|mirror|keep|preserve|rewrite|reformat|restructure|format)\b[^\n]{0,100}?\b(?:format|formatting|structure|layout|template|outline|headings?|chapters?)\b|\b(?:chapter|report|document|thesis|paper|essay|assignment)\s+(?:format|formatting|structure|layout|template|outline)\b|\b(?:same|this|that|attached|provided|sample|uploaded)\s+(?:format|formatting|structure|layout|template|outline)\b)",
        "i",
    )
});

fn slice(chars: &[char], span: (usize, usize)) -> String {
    chars[span.0..span.1].iter().collect()
}

/// Every quoted attachment block as `(header, body)`.
pub fn split_attachments(text: &str) -> Vec<(String, String)> {
    let chars: Vec<char> = text.chars().collect();
    ATTACHMENT_BLOCK
        .find_all(&chars)
        .into_iter()
        .filter_map(|m| {
            Some((
                slice(&chars, m.group(1)?).trim().to_string(),
                slice(&chars, m.group(2)?),
            ))
        })
        .collect()
}

/// `_clean_heading`: one heading line with image markdown and emphasis removed, or `""`.
fn clean_heading(line: &str) -> String {
    let line: Vec<char> = line.trim().chars().collect();
    let Some(found) = HEADING.find_at(&line, 0).filter(|m| m.start == 0) else {
        return String::new();
    };
    let (Some(level), Some(title)) = (found.group(1), found.group(2)) else {
        return String::new();
    };
    let title = IMAGE.replace_all(&slice(&line, title), "");
    let title = EMPHASIS.replace_all(&title, "");
    let title = WHITESPACE_RUN.replace_all(&title, " ");
    let title = title.trim();
    if title.is_empty() {
        return String::new();
    }
    format!("{} {title}", slice(&line, level))
}

fn outline_headings(outline: &str) -> Vec<String> {
    splitlines(outline)
        .into_iter()
        .map(clean_heading)
        .filter(|heading| !heading.is_empty())
        .collect()
}

/// `extract_attachment_outline`: the full heading outline an attachment carries.
pub fn extract_attachment_outline(text: &str) -> String {
    let mut outlines = Vec::new();
    for (_, body) in split_attachments(text) {
        let chars: Vec<char> = body.chars().collect();
        let fenced = OUTLINE_BLOCK
            .find_at(&chars, 0)
            .and_then(|m| m.group(1))
            .map(|span| slice(&chars, span))
            .filter(|outline| !outline.trim().is_empty());
        if let Some(outline) = fenced {
            let cleaned = outline_headings(&outline);
            if !cleaned.is_empty() {
                outlines.push(cleaned.join("\n"));
            }
            continue;
        }
        let headings = outline_headings(&body);
        if headings.len() >= 2 {
            outlines.push(headings.join("\n"));
        }
    }
    outlines.join("\n\n").trim().to_string()
}

/// `is_template_request`: the reader asks to use a supplied document's format or structure.
pub fn is_template_request(text: &str) -> bool {
    let request = strip_attachments(text);
    !request.is_empty() && TEMPLATE_REQUEST.is_match(&request)
}
