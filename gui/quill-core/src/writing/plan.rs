//! The plan the writer follows: `WritingEngine`'s planning prompt, `_normalise_plan`,
//! `_salvage_sections`, `_outline`, `_parse_outline` and `_with_distinct_claims`, plus the
//! orchestrator's `_source_plan` and template-outline helpers that feed it.

use std::collections::HashSet;
use std::sync::LazyLock;

use regex::Regex;
use serde_json::{json, Map, Value};

use super::prompts::PLANNING_PROMPT;
use super::text::{head, heading_prefix, normalise};
use crate::prose::{py_str, py_str_or_empty};
use crate::verify::{is_space, py_strip, splitlines, words};

/// One planned section: its heading level, title and the claim it must establish.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Node {
    pub level: usize,
    pub title: String,
    pub claim: String,
}

/// The planner's request: the instruction, the topic, and the document type's required
/// structure when there is one.
pub fn planning_prompt(research_prompt: &str, requirements: &str) -> String {
    let prompt = format!("{PLANNING_PROMPT}\n\nResearch topic: {research_prompt}");
    if requirements.is_empty() {
        prompt
    } else {
        format!("{prompt}\n\nREQUIRED STRUCTURE — the plan must satisfy this:\n{requirements}")
    }
}

static SALVAGE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)"(title|claim)"\s*:\s*"((?:[^"\\]|\\.)*)""#).expect("pattern")
});

/// `re.sub(r"\\(['\"\\/])", r"\1", value)`: an escaped quote, backslash or slash loses its
/// backslash.
fn unescape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\'
            && chars
                .peek()
                .is_some_and(|n| matches!(n, '\'' | '"' | '\\' | '/'))
        {
            out.push(chars.next().expect("peeked"));
        } else {
            out.push(c);
        }
    }
    out
}

/// `_salvage_sections`: recovers the title and claim pairs of a structurally broken plan, in
/// document order, so nesting damage inside `chapters` does not matter.
pub fn salvage_sections(text: &str) -> Vec<Value> {
    let mut sections: Vec<(String, String)> = Vec::new();
    for m in SALVAGE.captures_iter(text) {
        let name = m[1].to_lowercase();
        let value = unescape(&m[2]).replace("\\n", " ").replace("\\t", " ");
        let value = py_strip(&value).to_string();
        if value.is_empty() {
            continue;
        }
        if name == "title" {
            sections.push((value, String::new()));
        } else if let Some(last) = sections.last_mut() {
            if last.1.is_empty() {
                last.1 = value;
            }
        }
    }
    sections
        .into_iter()
        .map(|(title, claim)| json!({ "title": title, "claim": claim }))
        .collect()
}

/// `_normalise_plan`: the planner may answer with real sections, a JSON plan string or
/// markdown. Anything that parses into a `sections` list wins; otherwise a JSON string under
/// `plan` is unwrapped, or salvaged field by field when it does not parse.
pub fn normalise_plan(response: Value) -> Value {
    if response.get("sections").is_some_and(Value::is_array) {
        return response;
    }
    let Some(plan) = response.get("plan").and_then(Value::as_str) else {
        return response;
    };
    if !plan.trim_start_matches(is_space).starts_with(['{', '[']) {
        return response;
    }
    if let Ok(Value::Object(decoded)) = serde_json::from_str::<Value>(plan) {
        return if decoded.get("sections").is_some_and(Value::is_array) {
            Value::Object(decoded)
        } else {
            response
        };
    }
    let salvaged = salvage_sections(plan);
    if salvaged.is_empty() {
        response
    } else {
        json!({ "sections": salvaged })
    }
}

/// `_title`: the node's stripped title, `""` when it has none.
fn title_of(node: &Value) -> String {
    match node {
        Value::String(s) => py_strip(s).to_string(),
        Value::Object(map) => match map.get("title") {
            Some(Value::String(s)) => py_strip(s).to_string(),
            _ => String::new(),
        },
        _ => String::new(),
    }
}

/// `_claim`: the first of `claim`, `question`, `focus` and `description` that holds text.
fn claim_of(node: &Value) -> String {
    let Value::Object(map) = node else {
        return String::new();
    };
    ["claim", "question", "focus", "description"]
        .iter()
        .find_map(|key| match map.get(*key) {
            Some(Value::String(s)) if !py_strip(s).is_empty() => Some(py_strip(s).to_string()),
            _ => None,
        })
        .unwrap_or_default()
}

fn children<'a>(node: &'a Value, key: &str) -> &'a [Value] {
    node.get(key)
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

/// `_outline`: the nodes of a plan (sections, chapters, subsections), else of a markdown
/// plan, else the default structure, each with a claim of its own.
pub fn outline(sections: &Value, topic: &str) -> Vec<Node> {
    let mut nodes: Vec<Node> = Vec::new();
    if let Some(list) = sections.get("sections").and_then(Value::as_array) {
        let node = |level: usize, value: &Value| Node {
            level,
            title: title_of(value),
            claim: claim_of(value),
        };
        for section in list {
            nodes.push(node(1, section));
            for chapter in children(section, "chapters") {
                nodes.push(node(2, chapter));
                for subsection in children(chapter, "subsections") {
                    nodes.push(node(3, subsection));
                }
            }
        }
        nodes.retain(|n| !n.title.is_empty() || !n.claim.is_empty());
    }
    if nodes.is_empty() {
        if let Some(plan) = sections.get("plan").and_then(Value::as_str) {
            nodes = parse_outline(plan);
        }
    }
    if nodes.is_empty() {
        nodes = default_outline(if topic.is_empty() {
            "the requested topic"
        } else {
            topic
        });
    }
    with_distinct_claims(nodes)
}

/// `_with_distinct_claims`: gives every node a claim the writer can aim at, all unique.
/// Salvaged plans leave claims empty, and two sections may restate one claim under
/// different titles.
fn with_distinct_claims(nodes: Vec<Node>) -> Vec<Node> {
    let mut seen: HashSet<String> = HashSet::new();
    nodes
        .into_iter()
        .map(|node| {
            let mut claim = py_strip(&node.claim).to_string();
            if claim.is_empty() {
                let about = if node.title.is_empty() {
                    "this section"
                } else {
                    &node.title
                };
                claim = format!("Establish what the research shows about {about}.");
            }
            let mut key = normalise(&claim);
            if seen.contains(&key) {
                let part = if node.title.is_empty() {
                    "this part"
                } else {
                    &node.title
                };
                claim = format!("{claim} — as it applies to {part}.");
                key = normalise(&claim);
            }
            let mut suffix = 2;
            while seen.contains(&key) {
                claim = format!("{claim} (part {suffix})");
                key = normalise(&claim);
                suffix += 1;
            }
            seen.insert(key);
            Node {
                level: node.level,
                title: node.title,
                claim,
            }
        })
        .collect()
}

/// `_default_outline`: the fallback structure; each entry owns a different question.
fn default_outline(topic: &str) -> Vec<Node> {
    let node = |level: usize, title: &str, claim: String| Node {
        level,
        title: title.into(),
        claim,
    };
    vec![
        node(1, "Introduction", format!("Define {topic}: what it is, its scope, and the question this document answers.")),
        node(2, "Historical background", format!("Establish the timeline and physical evidence for {topic}.")),
        node(2, "Mechanisms of change", format!("Identify the specific causes that produced change in {topic}, and weigh them against each other.")),
        node(2, "Modern interventions", format!("Record what was done to {topic} in the modern period, by whom, when, and at what cost.")),
        node(1, "Conclusion", format!("State what the evidence supports about {topic}, and what remains unresolved.")),
    ]
}

/// `_usable_guidance`: guidance that is not mostly `Title:` lines.
fn usable_guidance(guidance: &str) -> bool {
    let lines: Vec<&str> = splitlines(guidance)
        .into_iter()
        .map(py_strip)
        .filter(|l| !l.is_empty())
        .collect();
    if lines.is_empty() {
        return false;
    }
    let titleish = lines
        .iter()
        .filter(|l| l.to_lowercase().starts_with("title:"))
        .count();
    titleish < (lines.len() / 2).max(1)
}

/// `_parse_outline`: the headings of a markdown plan, each with the lines under it as its
/// guidance. A plan without a heading yields nothing.
pub fn parse_outline(plan: &str) -> Vec<Node> {
    let mut nodes: Vec<Node> = Vec::new();
    let (mut level, mut title, mut guidance, mut saw_heading) =
        (1usize, String::new(), Vec::<String>::new(), false);
    for line in splitlines(plan) {
        if let Some(prefix) = heading_prefix(line) {
            if !title.is_empty() || !guidance.is_empty() {
                nodes.push(Node {
                    level,
                    title: title.clone(),
                    claim: py_strip(&guidance.join(" ")).to_string(),
                });
            }
            saw_heading = true;
            level = line.chars().take_while(|&c| c == '#').count();
            title = py_strip(&line[prefix..]).to_string();
            guidance.clear();
        } else if !py_strip(line).is_empty() {
            guidance.push(py_strip(line).to_string());
        }
    }
    if !title.is_empty() || !guidance.is_empty() {
        nodes.push(Node {
            level,
            title,
            claim: py_strip(&guidance.join(" ")).to_string(),
        });
    }
    if !saw_heading {
        return Vec::new();
    }
    nodes
        .into_iter()
        .filter(|n| !n.title.is_empty() || usable_guidance(&n.claim))
        .collect()
}

static PLACEHOLDER_TITLE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\A(?:new section|section\s*\d+|untitled(?:\s+.*)?|heading\s*\d+)\z")
        .expect("pattern")
});

/// `Task._source_plan`: a writing plan built from the headings the reader already has. With
/// fewer than two real headings the planner does the job instead (`{}`). Placeholder headings
/// ("New section", "Section 2") are ignored.
pub fn source_plan(document: &Value, prompt: &str) -> Value {
    fn text_of(section: &Value) -> String {
        let parts: Vec<String> = children(section, "blocks")
            .iter()
            .filter_map(|block| {
                let value = match block {
                    Value::Object(map) => map.get("content"),
                    other => Some(other),
                };
                let text = py_str_or_empty(value);
                (!text.is_empty()).then(|| py_strip(&text).to_string())
            })
            .filter(|p| !p.is_empty())
            .collect();
        py_strip(&parts.join(" ")).to_string()
    }

    fn node(section: &Value, level: usize, prompt: &str) -> Option<Value> {
        let title = py_strip(&py_str_or_empty(section.get("title"))).to_string();
        if title.is_empty()
            || PLACEHOLDER_TITLE.is_match(&title)
            || title.to_lowercase() == "preamble"
        {
            return None;
        }
        let body = text_of(section);
        // A real sentence is a better claim than a short template cue, which would only
        // restate the heading.
        let claim = if body.chars().count() >= 40 {
            head(&words(&body).collect::<Vec<_>>().join(" "), 240).to_string()
        } else {
            let ask = words(prompt).collect::<Vec<_>>().join(" ");
            py_strip(&format!("Write {title} for: {}", head(&ask, 220))).to_string()
        };
        let mut entry = Map::new();
        entry.insert("title".into(), json!(title));
        entry.insert("claim".into(), json!(claim));
        let kids: Vec<Value> = children(section, "children")
            .iter()
            .filter_map(|child| node(child, level + 1, prompt))
            .collect();
        if !kids.is_empty() {
            let key = if level == 1 {
                "chapters"
            } else {
                "subsections"
            };
            entry.insert(key.into(), Value::Array(kids));
        }
        Some(Value::Object(entry))
    }

    let sections: Vec<Value> = children(document, "sections")
        .iter()
        .filter_map(|section| node(section, 1, prompt))
        .collect();
    if sections.len() < 2 {
        return json!({});
    }
    json!({ "sections": sections })
}

static IMAGE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"!\[[^\]]*\]\([^)]*\)").expect("pattern"));

/// `_template_outline_lines`: only the markdown heading lines of a supplied template outline,
/// cleaned of images and bold markers.
pub fn template_outline_lines(outline: &str) -> Vec<String> {
    let mut lines = Vec::new();
    for raw in splitlines(outline) {
        let line = py_strip(raw);
        let Some(prefix) = heading_prefix(line) else {
            continue;
        };
        let rest = &line[prefix..];
        // `(.+?)\s*#*\s*$`: the title ends where the trailing hashes and spaces begin, and
        // keeps at least one character.
        let mut end = rest.trim_end_matches(is_space).len();
        end = rest[..end].trim_end_matches('#').len();
        end = rest[..end].trim_end_matches(is_space).len();
        if end == 0 {
            end = rest.chars().next().map_or(0, char::len_utf8);
        }
        if end == 0 {
            continue;
        }
        let without_images = IMAGE.replace_all(&rest[..end], "").to_string();
        let text = without_images.replace("**", "").replace("__", "");
        let text = py_strip(&text);
        if !text.is_empty() {
            let hashes = line.chars().take_while(|&c| c == '#').count();
            lines.push(format!("{} {text}", "#".repeat(hashes)));
        }
    }
    lines
}

/// `_template_headings`: the heading texts of a template outline.
pub fn template_headings(outline: &str) -> Vec<String> {
    template_outline_lines(outline)
        .iter()
        .map(|line| {
            let prefix = heading_prefix(line).unwrap_or(0);
            py_strip(&line[prefix..]).to_string()
        })
        .collect()
}

/// What the planner's reply becomes: a dict as is, anything else as `{"plan": str(reply)}`.
pub fn plan_from_reply(reply: &str) -> Value {
    match serde_json::from_str::<Value>(reply) {
        Ok(object @ Value::Object(_)) => normalise_plan(object),
        Ok(other) => normalise_plan(json!({ "plan": py_str(&other) })),
        Err(_) => normalise_plan(json!({ "plan": reply })),
    }
}
