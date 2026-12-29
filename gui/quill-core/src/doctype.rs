//! The prompt inspector's read-only strings, worked out in Rust: the document type a request
//! resolves to, that type's structural rule, and the writing profile it carries.
//!
//! Ported from the sidecar's `_prompt_strings` (`api.py`) and the helpers it calls:
//! `infer_document_type` and `document_type_style` (`components/orchestrator.py`),
//! `default_writing_profile` (`components/writing_profiles.py`) and `strip_attachments`
//! (`utilis/attachments.py`). The rule and profile text is copied verbatim; the
//! regular expressions are matched by hand with the same word boundaries.

use serde_json::{json, Value};

/// `DOCUMENT_TYPE_RULES`, verbatim from `components/orchestrator.py`.
const DOCUMENT_TYPE_RULES: [(&str, &str); 7] = [
    (
        "thesis",
        r#"DOCUMENT TYPE — THESIS: use these top-level headings, in order: Abstract, Introduction, Literature review, Methodology, Results, Discussion, Conclusion. Do not write a References section; the bibliography is generated from the research sources. Keep a consistent academic register."#,
    ),
    (
        "paper",
        r#"DOCUMENT TYPE — ACADEMIC PAPER: use these top-level headings, in order: Abstract, Introduction, Related work, Method, Results, Discussion, Limitations, Conclusion. Do not write a References section; the bibliography is generated from the research sources. Write for a specialist reader."#,
    ),
    (
        "report",
        r#"DOCUMENT TYPE — REPORT: use these top-level headings, in order: Summary, Context, Findings, Recommendations, Next steps. Do not write a References section; the bibliography is generated from the research sources. Prefer clear headings and concrete actions."#,
    ),
    (
        "meeting",
        r#"DOCUMENT TYPE — MEETING NOTES: capture attendees, agenda, decisions, open questions and action items with owners. Keep it terse and scannable."#,
    ),
    (
        "essay",
        r#"DOCUMENT TYPE — ESSAY: state a claim, develop it in movements, answer the strongest objection and return to the claim in a conclusion."#,
    ),
    (
        "proposal",
        r#"DOCUMENT TYPE — PROPOSAL: describe the problem, approach, scope, deliverables, timeline, risks and budget. Be concrete and decision-ready."#,
    ),
    (
        "chapter",
        r#"DOCUMENT TYPE — BOOK CHAPTER: write in scenes or movements, carry voice and continuity, and end somewhere the next chapter can begin."#,
    ),
];

/// `READABILITY_VOICE_STYLE`, verbatim from `components/writing_profiles.py`.
pub const READABILITY_VOICE_STYLE: &str = r#"
VOICE — balanced empirical report (C6 readability profile)

Write like a careful human researcher explaining evidence to a colleague. The prose must be readable paragraph by paragraph, not merely correct at the sentence level.

PARAGRAPHS
- Give every major section two to four paragraphs, each 50-110 words. Never one long block per heading.
- Keep every paragraph's Flesch Reading Ease between roughly 10 and 35. If a paragraph feels dense, split its sentences and replace nominalisations with verbs. If it feels flat, add a qualifying clause or a concrete detail.
- End on the measured object, the number, or a caveat. Do not end on a benefit, a recommendation, a need or a call for policy.
- Use the caveat as the bridge: the next paragraph opens by naming it.

SENTENCES
- Most sentences should be 12-25 words. Include a few 30-40 word sentences built from subordinate clauses, but do not force every sentence long.
- Include one short verdict of 6-10 words per paragraph. The rest should vary.
- Every clause needs a subject and a verb. No fragments.
- No sentence-final participial codas: ", creating...", ", reinforcing...", ", highlighting...", ", prompting...".
- Break the triad habit: two items, or four with a detail, or one item promoted into its own sentence.
- Prefer verbs to nominalisations: "quantifying remains difficult" becomes "is hard to quantify"; "the implementation of" becomes "installing".

EVIDENCE
- Name the source in parentheses: (Smith 2022), (EPA 2024), (Toronto bylaw). If the corpus gives no source, state the finding qualitatively and say the evidence is thin.
- Put the unit and condition with the number: 2-4 inches, 12 L m-2, 45 days, July-August.
- Never use "Researchers", "Studies", "Analyses" or "Experts" as the subject of a finding. Name the city, programme, agency or author.
- One sourced number per paragraph is enough. Do not stack figures.

OPENINGS AND TRANSITIONS
- Open on an actor, a place, a programme or a measurement - not an abstract noun that restates the heading.
- Some paragraphs may open with "But", "However", "In hot-arid regions", or a back-reference such as "That moisture dependence..." when they carry the previous paragraph forward.
- Do not open every paragraph with "The".

STANCE
- Use "we" or "our" once or twice for the report's own synthesis ("We read these results as..."), never for measurements the report did not perform.
- Hedge the inference, not the number.

LANGUAGE
- Do not use: consequently, nevertheless, stakeholder, landscape, ecosystem (unless literal), robust, delve, crucial, overall, in conclusion.
- Use parentheses for units, seasons, locations and source years. Semicolons are allowed between closely related findings.
- At most two em dashes in the whole document.

BEFORE RETURNING A SECTION
- Re-read the densest paragraph. If it has more than two clauses of 20+ words or three nominalisations, split it and simplify the wording.
- If the paragraph is shorter than 40 words and is not a deliberate result statement, merge it with the next paragraph.
"#;

/// `_TYPE_HINTS`: each type's alternatives in order. As in the Python patterns, only the
/// first alternative must start at a word boundary and only the last must end at one;
/// optional characters (`stand[- ]?up`, `master'?s`) are spelled out.
const TYPE_HINTS: [(&str, &[&[&str]]); 7] = [
    (
        "meeting",
        &[
            &["meeting"],
            &["minutes"],
            &["agenda"],
            &["attendees"],
            &["action items"],
            &["stand-up", "stand up", "standup"],
        ],
    ),
    (
        "proposal",
        &[
            &["proposal"],
            &["statement of work"],
            &["deliverables"],
            &["timeline"],
            &["budget"],
        ],
    ),
    (
        "report",
        &[
            &["report"],
            &["findings"],
            &["recommendations"],
            &["executive summary"],
            &["assessment"],
        ],
    ),
    (
        "paper",
        &[
            &["paper"],
            &["journal article"],
            &["abstract"],
            &["related work"],
            &["peer-reviewed", "peer reviewed"],
        ],
    ),
    (
        "essay",
        &[&["essay"], &["counterargument"], &["thesis statement"]],
    ),
    (
        "thesis",
        &[
            &["thesis"],
            &["dissertation"],
            &["doctoral"],
            &["master's degree", "masters degree"],
            &["literature review"],
            &["methodology"],
        ],
    ),
    (
        "chapter",
        &[
            &["chapter"],
            &["novel"],
            &["scene"],
            &["protagonist"],
            &["narrative"],
        ],
    ),
];

/// `_KIND_TO_TYPE`: the open document's kind as a document type.
pub(crate) fn kind_to_type(kind: &str) -> Option<&'static str> {
    Some(match kind {
        "thesis" => "thesis",
        "paper" => "paper",
        "report" => "report",
        "notes" | "meeting" => "meeting",
        "essay" => "essay",
        "proposal" => "proposal",
        "chapter" => "chapter",
        _ => return None,
    })
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Whether `needle` occurs in `hay` (both lowercase), with a word boundary before it when
/// `start` and after it when `end`.
fn occurs(hay: &str, needle: &str, start: bool, end: bool) -> bool {
    hay.match_indices(needle).any(|(i, m)| {
        let before = hay[..i].chars().next_back();
        let after = hay[i + m.len()..].chars().next();
        (!start || before.is_none_or(|c| !is_word(c)))
            && (!end || after.is_none_or(|c| !is_word(c)))
    })
}

/// `infer_document_type`: the first type whose hint appears in the reader's own words
/// (attachment bodies removed), or `""`.
pub fn infer_document_type(prompt: &str) -> &'static str {
    let text = strip_attachments(prompt).to_lowercase();
    for (name, alternatives) in TYPE_HINTS {
        let last = alternatives.len() - 1;
        let hit = alternatives.iter().enumerate().any(|(i, spellings)| {
            spellings
                .iter()
                .any(|s| occurs(&text, s, i == 0, i == last))
        });
        if hit {
            return name;
        }
    }
    ""
}

/// `document_type_style`: the structural brief for an explicit type, else the inferred
/// one, else the open document's kind; `""` when none names a known form.
pub fn document_type_style(document_type: &str, kind: &str, prompt: &str) -> &'static str {
    let mut key = document_type.trim().to_lowercase();
    if key.is_empty() || key == "auto" {
        let inferred = infer_document_type(prompt);
        key = if inferred.is_empty() {
            kind_to_type(&kind.trim().to_lowercase())
                .unwrap_or("")
                .to_string()
        } else {
            inferred.to_string()
        };
    }
    DOCUMENT_TYPE_RULES
        .iter()
        .find(|(name, _)| *name == key)
        .map_or("", |(_, rule)| rule)
}

/// `default_writing_profile`: the C6 readability voice for long-form types, nothing else.
pub fn default_writing_profile(document_type: &str) -> &'static str {
    match document_type.trim().to_lowercase().as_str() {
        "" | "auto" | "report" | "paper" | "thesis" => READABILITY_VOICE_STYLE,
        _ => "",
    }
}

/// `strip_attachments`: the request without quoted attachment blocks (`Attached file: ...`
/// through `--- end of ... ---`), unreadable-attachment lines and `Attached: ...` summaries.
pub fn strip_attachments(text: &str) -> String {
    let lines: Vec<&str> = text.split('\n').collect();
    let indent = |l: &str| l.trim_start_matches([' ', '\t']).to_string();
    let is_end = |l: &str| {
        let l = indent(l);
        let l = l.trim_end_matches([' ', '\t']);
        l.starts_with("--- end of ") && l.ends_with("---") && l.len() >= "--- end of ---".len()
    };
    let mut kept: Vec<String> = Vec::with_capacity(lines.len());
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        if indent(line).starts_with("Attached file: ") {
            if let Some(end) = (i + 1..lines.len()).find(|&j| is_end(lines[j])) {
                kept.push(String::new());
                i = end + 1;
                continue;
            }
        }
        kept.push(line.to_string());
        i += 1;
    }
    let unreadable = |l: &str| {
        let l = indent(l);
        l.starts_with("Attached file: ")
            && l.contains("(could not be read:")
            && l.trim_end_matches([' ', '\t']).ends_with(')')
    };
    let summary = |l: &str| {
        let l = indent(l);
        l.len() > "Attached: ".len() && l.starts_with("Attached: ")
    };
    let joined = kept
        .into_iter()
        .map(|l| {
            if unreadable(&l) || summary(&l) {
                String::new()
            } else {
                l
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    let mut out = String::with_capacity(joined.len());
    let mut run = 0;
    for c in joined.chars() {
        if c == '\n' {
            run += 1;
            if run <= 2 {
                out.push(c);
            }
        } else {
            run = 0;
            out.push(c);
        }
    }
    out.trim().to_string()
}

/// `_prompt_info`: the inspector's view of the configuration a turn will carry. It never
/// reads a provider, a key or a rendered system prompt.
pub fn prompt_strings(
    prompt: &str,
    document_type: &str,
    kind: &str,
    writing_profile: &str,
) -> Value {
    let prompt = crate::assist::head(prompt, 8000).trim();
    let document_type = match document_type.trim() {
        "" => "auto",
        t => t,
    };
    let kind = kind.trim().to_lowercase();
    let custom = writing_profile.trim();
    let inferred = infer_document_type(prompt);
    let mut resolved = document_type.to_lowercase();
    if resolved.is_empty() || resolved == "auto" {
        resolved = if !inferred.is_empty() {
            inferred.to_string()
        } else if let Some(mapped) = kind_to_type(&kind) {
            mapped.to_string()
        } else if !kind.is_empty() {
            kind.clone()
        } else {
            "auto".to_string()
        };
    }
    let built = default_writing_profile(&resolved);
    json!({
        "document_type": resolved,
        "inferred_type": inferred,
        "type_rule": document_type_style(document_type, &kind, prompt),
        "writing_profile": if custom.is_empty() { built } else { custom },
        "profile_source": if !custom.is_empty() { "custom" } else if built.is_empty() { "none" } else { "default" },
        "natural_voice": false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_inspector_matches_the_sidecar_case_for_case() {
        let raw = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/prompt_info_cases.json"
        ))
        .expect("fixture");
        let cases: Vec<Value> = serde_json::from_str(&raw).expect("fixture JSON");
        assert!(cases.len() >= 12);
        for case in cases {
            let input = &case["input"];
            let arg = |k: &str| input[k].as_str().unwrap_or("").to_string();
            let got = prompt_strings(
                &arg("prompt"),
                &arg("document_type"),
                &arg("kind"),
                &arg("writing_profile"),
            );
            assert_eq!(got, case["expected"], "input: {input}");
            assert_eq!(
                strip_attachments(&arg("prompt")),
                case["stripped"].as_str().unwrap(),
                "strip: {input}"
            );
        }
    }
}
