//! The chat tasks that need a model call and nothing else: the classifier persona (Nous),
//! SMALLTALK, EXPLAIN over the open draft, SEARCH over the open draft and FORMAT.
//!
//! Each function is the sidecar's method of the same name (`Agent.Nous`, `Task.SmallTalk`,
//! `Task.Explain`, `Task.Search`, `Task.Format` in `utilis/model.py` and
//! `components/orchestrator.py`) with the same prompts, the same model slot and the same
//! failure texts. Nothing here touches the user's library: the sidecar parked the draft in
//! a throwaway store row and deleted it, and the draft here is simply a string.

use std::sync::LazyLock;

use serde_json::Value;

use super::intent::{format_chunks, strip_generated_noise};
use super::pattern::Pattern;
use super::search::{
    audit_document, hit_lines, is_structural_question, is_yes_no_question, render_audit,
    render_no_hits, render_presence, search_document,
};
use super::Emitter;
use crate::assist::head;
use crate::chat::ResolvedProvider;
use crate::doctype::document_type_style;
use crate::error::{AppError, AppResult};
use crate::llm::{self, Call};

/// `Agent.Nous`'s system prompt, indentation included: the sidecar sent it as written.
const NOUS_SYSTEM: &str = "You are a reasoning agent responsible for routing tasks.\n\n        Given a user prompt, decide which single task type best fits it, choosing from:\n        WRITE, REWRITE, RESEARCH, CRITIQUE, SMALLTALK, EXPLAIN.\n        Now If any Link is provied here add it to JSON response, if none add an empty list.\n\n        Respond with valid JSON only, no other text, in this exact shape:\n        {\"task\": \"<TASK_TYPE>\", \"confidence\": <float between 0 and 1>, \"links\": [\"<LINK>\", \"<LINK>\", ...]}\n        ";

/// `FORMAT_RULES`, the formatter's brief.
const FORMAT_RULES: &str = "\nYou are a formatting editor working on an existing document.\n- Preserve every technical fact, name, number, heading, table, equation and citation.\n- Do not research, add sources, change the subject, or remove technical content.\n- Improve heading hierarchy, lists, spacing and consistency.\n- Where the reader asks for definitions, add one concise sentence for each key\n  technical term the first time it appears. Do not invent facts.\n- Do not rewrite clear prose merely to change its style.\n- Return Markdown only, with the document's existing title and structure.\n";

const EXPLAIN_SYSTEM: &str = "You give concise, well-grounded explanations.";
const SEARCH_SYSTEM: &str =
    "You answer questions about one document using only the excerpts you are given.";

/// Which of the provider's model slots a persona uses (`Agent._resolve_thinking` and
/// `_resolve_writing`; everything else runs on the default model).
#[derive(Clone, Copy)]
pub(super) enum Slot {
    Default,
    Thinking,
    Writing,
}

/// A provider and the output ceiling this turn runs under.
pub struct Model<'a> {
    pub provider: &'a ResolvedProvider,
    /// Token-saving mode caps every call at 900 tokens.
    pub max_tokens: Option<u32>,
}

impl Model<'_> {
    pub(super) async fn ask(&self, slot: Slot, system: &str, prompt: &str) -> AppResult<String> {
        let model = match slot {
            Slot::Default => None,
            Slot::Thinking => Some(self.provider.thinking_model.as_str()),
            Slot::Writing => Some(self.provider.writing_model.as_str()),
        };
        llm::complete(
            self.provider,
            Call {
                prompt,
                system,
                model,
                max_tokens: self.max_tokens,
                ..Default::default()
            },
        )
        .await
    }
}

/// `Agent.Nous`, then the router's reading of its answer: the classifier's raw label.
///
/// The reply must be a JSON object with a string `task`, exactly as `NousResponse(**json.loads(..))`
/// demanded. A reply that is not JSON at all is a classification failure, which the router
/// named; one that is JSON without a usable `task` raised inside `Nous`, before the timing
/// wrapper logged the call, so it leaves no stage behind.
pub async fn classify(model: &Model<'_>, out: &mut Emitter<'_>, prompt: &str) -> AppResult<String> {
    let started = std::time::Instant::now();
    let reply = model.ask(Slot::Thinking, NOUS_SYSTEM, prompt).await?;
    let took = started.elapsed().as_secs_f64();
    let Ok(parsed) = serde_json::from_str::<Value>(&reply) else {
        out.stage("Reading the question", "Agent.Nous", took);
        return Err(AppError::Other(
            "the classifier returned no task type".into(),
        ));
    };
    let Some(task) = parsed.get("task").and_then(Value::as_str) else {
        return Err(AppError::Other(
            "the classifier returned no task type".into(),
        ));
    };
    out.stage("Reading the question", "Agent.Nous", took);
    Ok(task.to_string())
}

/// `Task.SmallTalk`: the turn, with the history in front of it, answered as it stands.
pub async fn small_talk(model: &Model<'_>, task: &str) -> AppResult<String> {
    let answer = model.ask(Slot::Default, "", task).await?;
    non_empty(answer, "SMALLTALK returned nothing")
}

/// `Task.Explain` with a draft in hand: explain the document, not the web.
pub async fn explain(model: &Model<'_>, question: &str, context: &str) -> AppResult<String> {
    let source = head(context.trim(), 12000);
    let answer = model
        .ask(
            Slot::Default,
            EXPLAIN_SYSTEM,
            &format!(
                "QUESTION: {question}\n\nExplain the document below to the reader. Use only what \
it contains; say when something is not in it.\n\nDOCUMENT:\n{source}"
            ),
        )
        .await?;
    non_empty(answer, "EXPLAIN produced no answer")
}

/// `Task.Search`: answer a question about the open document, not the web. A structural
/// question (a halt stub, an outline, a broken section) is answered deterministically,
/// because those answers must be exact and a model must not invent a cause.
pub async fn search(model: &Model<'_>, question: &str, context: &str) -> AppResult<String> {
    let text = context.trim();
    if text.is_empty() {
        return Err(AppError::Other(
            "No document to search. Open a document first.".into(),
        ));
    }
    let found = search_document(text, question, 5);
    let mut audit = audit_document(text);
    // A reader often pastes the halt stub into the chat instead of leaving it in the draft.
    // Audit that copy too, or the answer would describe a healthy document while the
    // evidence of the failure sits in the prompt.
    if audit.gate.is_none() {
        let pasted = audit_document(question);
        if pasted.halted || pasted.gate.is_some() {
            audit = pasted;
        }
    }
    let answer = if is_structural_question(question) || audit.halted {
        render_audit(&audit, Some(&found))
    } else if !found.has_evidence {
        render_no_hits(&found, &audit)
    } else if is_yes_no_question(question) && !found.missing.is_empty() {
        let missing = found
            .missing
            .iter()
            .map(|term| format!("\u{201c}{term}\u{201d}"))
            .collect::<Vec<_>>()
            .join(", ");
        let mut lines = vec![format!("The current draft does not contain {missing}.")];
        if !found.hits.is_empty() {
            lines.extend([
                String::new(),
                "**Related passages it does contain**".into(),
                String::new(),
            ]);
            lines.extend(hit_lines(&found));
        }
        lines.join("\n")
    } else {
        let evidence = found
            .hits
            .iter()
            .map(|hit| {
                let place = if hit.heading.is_empty() {
                    "top of document"
                } else {
                    &hit.heading
                };
                format!("[{place}, line {}] {}", hit.line, hit.text)
            })
            .collect::<Vec<_>>()
            .join("\n");
        let mut audit_note = if audit.issues.is_empty() {
            String::new()
        } else {
            render_audit(&audit, None)
        };
        if audit_note.chars().count() > 1800 {
            audit_note = format!("{}\u{2026}", head(&audit_note, 1800));
        }
        let reply = model
            .ask(
                Slot::Default,
                SEARCH_SYSTEM,
                &format!(
                    "QUESTION: {question}\n\n{audit_note}\n\nEXCERPTS FROM THE OPEN DOCUMENT:\n{evidence}\n\n\
Answer only from these excerpts. Name the heading and line for each fact. If the term is still \
present, say so plainly; if it is absent, say that instead of guessing."
                ),
            )
            .await?;
        let reply = reply.trim();
        let presence = render_presence(&found);
        if reply.is_empty() {
            let mut lines = vec![
                presence,
                String::new(),
                "**Matching passages**".into(),
                String::new(),
            ];
            lines.extend(hit_lines(&found));
            lines.join("\n")
        } else {
            format!("{presence}\n\n{reply}").trim().to_string()
        }
    };
    non_empty(answer, "SEARCH produced no answer")
}

const STUB_NOTICE: &str = "This document is a generation stub, not a draft: it contains the 'Generation Halted' notice. Restore a previous version or rewrite it from its source; formatting the stub would only preserve the notice.";

static OPENING_FENCE: LazyLock<Pattern> =
    LazyLock::new(|| Pattern::new(r"^```(?:markdown)?\s*", ""));
static CLOSING_FENCE: LazyLock<Pattern> = LazyLock::new(|| Pattern::new(r"\s*```$", ""));

/// `Task.Format`: tidy the open document in place, without research, one chunk per call.
/// `on_draft` hears the document so far after each chunk.
pub async fn format(
    model: &Model<'_>,
    out: &mut Emitter<'_>,
    prompt: &str,
    draft: &str,
) -> AppResult<String> {
    let text = strip_generated_noise(draft);
    if text.is_empty() {
        return Err(AppError::Other(
            "No document to format. Open a document first.".into(),
        ));
    }
    if text.contains("Generation Halted") || text.contains("THIS RUN PRODUCED NO CONTENT") {
        return Err(AppError::Other(STUB_NOTICE.into()));
    }
    let chunks = format_chunks(&text, 12000);
    let mut outputs: Vec<String> = Vec::new();
    for (index, chunk) in chunks.iter().enumerate() {
        let part_note = if chunks.len() > 1 {
            format!(
                "\nThis is part {} of {} of a larger document. Do not add a document title that is not already in this part.",
                index + 1,
                chunks.len()
            )
        } else {
            String::new()
        };
        // The router never passes a document type to a format turn, so it is always `auto`.
        let type_style = document_type_style("auto", "", prompt);
        let system = format!(
            "You are a writing agent. Your job is to produce high-quality, effective writing\n        even when running on a low-tier model.\n\n        {FORMAT_RULES}\n        "
        );
        let reply = model
            .ask(
                Slot::Writing,
                &system,
                &format!("REQUEST: {prompt}\n{type_style}\n{part_note}\nDOCUMENT:\n{chunk}"),
            )
            .await?;
        let mut body = reply.trim().to_string();
        if body.starts_with("```") {
            body = OPENING_FENCE.replace_all(&body, "");
            body = CLOSING_FENCE.replace_all(&body, "").trim().to_string();
        }
        if !body.is_empty() {
            outputs.push(body);
            out.draft(outputs.join("\n\n").trim(), "FORMAT");
        }
    }
    let formatted = outputs.join("\n\n").trim().to_string();
    if formatted.is_empty() {
        return Err(AppError::Other(
            "The formatting pass returned no document.".into(),
        ));
    }
    Ok(formatted)
}

fn non_empty(answer: String, failure: &str) -> AppResult<String> {
    let answer = answer.trim().to_string();
    if answer.is_empty() {
        Err(AppError::Other(failure.into()))
    } else {
        Ok(answer)
    }
}
