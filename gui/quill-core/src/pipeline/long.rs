//! The long tasks of a chat turn, composed from the engines: WRITE (and SURVEY, which is a
//! WRITE in survey mode), REWRITE (a rewrite of the draft, or a template adaptation), CRITIQUE,
//! RESEARCH and EXPLAIN without a draft. `api.py`'s `_chat_dispatch` branches and
//! `components/orchestrator.py`'s `Task.Write`, `_write`, `_close_research_gaps`, `ReWrite`,
//! `TemplateRewrite`, `Critique`, `Research` and the research fallback of `Explain`.
//!
//! | task      | composition                                                                       |
//! |-----------|-----------------------------------------------------------------------------------|
//! | WRITE     | parse the draft ([`crate::docparse`]), guard (survey size, prompt/document match),|
//! |           | concept ([`ConceptEngine`]), research ([`ResearchEngine`]), plan and write       |
//! |           | ([`write_document`]), gap research rounds, humaniser, plagiarism, claim audit,    |
//! |           | references and structure ([`finalize_document`]), citation check, ledger record   |
//! | REWRITE   | WRITE first, then the section writer again over the written document; or, with a  |
//! |           | template attached, the writer over the template's outline (no research)           |
//! | CRITIQUE  | WRITE first, then the Warden and Oracle personas on the written document          |
//! | RESEARCH  | [`ResearchEngine`] on the whole conversation text                                 |
//! | EXPLAIN   | with no draft, [`ResearchEngine`] and one model call over its corpus              |
//!
//! The sidecar kept the draft in a throwaway `chat:` row of its own store and deleted every
//! key derived from it afterwards. Here the same scratch records (`concept`, `research`,
//! `written`, `critique`) go to `workspace_research` under a `chat:` id and are deleted when
//! the turn ends, whatever its outcome ([`super::answer_turn`] removes them); the generation
//! ledger record (`generation:{run}`) stays.
//! Nothing touches the user's documents.
//!
//! Known differences from the sidecar, besides the ones in the engines' own headers:
//! * `Task.ReWrite` raises a `NameError` after its writer pass (it reads `humanize` and
//!   `token_saving`, which are not its parameters), so the sidecar's REWRITE turn always fails.
//!   This runs the pass it was written to run: the humaniser unless `QUILL_HUMANIZE` is off.
//! * CRITIQUE's reply is `str(OracleDecision)`, the pydantic repr, because the sidecar only
//!   unwraps a `dict`. The repr is reproduced.
//! * The session name (`SessionManager.derive_name`) and the Convex mirror of the ledger are
//!   not produced; the usage deltas of the ledger record are zero (nothing counts tokens).
//! * Only the writer's calls, and the stage boundaries, check the turn's [`Control`]: a pause
//!   takes hold at the next checkpoint, not inside a research or concept call.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};
use std::time::Instant;

use serde_json::{json, Value};
use sqlx::SqlitePool;

use super::intent::strip_generated_noise;
use super::tasks::{Model, Slot};
use super::{Emitter, Request};
use crate::audit::{audit as audit_claims, AgentJudge, AuditOptions, Judge};
use crate::chat::{ChatReply, ChatSource, ResolvedProvider};
use crate::concepts::{flatten, ConceptEngine, ConceptMode, SURVEY_SECTION_LIMIT};
use crate::docparse::{parse_text, CHAT_DRAFT_CHARS};
use crate::doctype::strip_attachments;
use crate::embed::{embed_one, similarity, Embed};
use crate::error::{AppError, AppResult};
use crate::plagiarism::Plagiarism;
use crate::prose::humanizer::{Humanizer, Options as HumanizerOptions};
use crate::prose::references::{citation_guide, extend_references, DEFAULT_LIMIT};
use crate::prose::{py_float, py_str_or_empty};
use crate::research::text::{head, py_repr};
use crate::research::{
    corpus_from_pages, detect_drift, evidence_of, gap_research_enabled, gap_research_pages_budget,
    gap_research_queries_budget, gap_research_rounds, gap_research_sections_budget,
    merge_gap_research, research_note, section_research_needs, Page, ResearchEngine,
    ResearchOptions,
};
use crate::verify::{annotate_references, py_strip};
use crate::workspace;
use crate::writing::plan::{source_plan, template_headings, template_outline_lines};
use crate::writing::{
    compose_style, finalize_document, ledger, write_document, Control, EngineConfig, Status,
    WriteOptions, WritingEngine, WritingError, NATURAL_VOICE_STYLE, TEMPLATE_STYLE_RULES,
};

/// What a long task needs besides the model: the embedder, the turn's control, the store the
/// research records go to, and (optionally) someone to answer research's questions.
pub struct Services<'a> {
    pub embed: &'a dyn Embed,
    pub control: &'a Control,
    /// Where the scratch records and the generation ledger go; without one nothing is kept
    /// (the engines then run without their stores).
    pub pool: Option<&'a SqlitePool>,
    /// Puts Scout's questions to the reader: one reply per question, `None` for a skipped one.
    /// The sidecar's chat path has none (research drives itself), which is the default.
    pub answerer: Option<&'a mut (dyn FnMut(&[String]) -> Vec<Option<String>> + Send + Sync)>,
    /// Points every search provider at `{base}/duckduckgo`, `{base}/bing`, ... (see
    /// [`ResearchOptions::search_base`]); `None` uses the real hosts, or
    /// `QUILL_WEBSEARCH_BASE` when that is set.
    pub search_base: Option<&'a str>,
    /// Reads scanned PDFs the research run fetches; `None` reports them as unreadable,
    /// as the sidecar did without rapidocr.
    pub ocr: Option<crate::ocr::PdfOcr>,
}

impl Services<'_> {
    /// The research limits for a variant, aimed at this turn's search hosts.
    fn research_options(&self, variant: Option<&str>) -> ResearchOptions {
        ResearchOptions {
            search_base: self.search_base.map(str::to_string),
            ..variant.map_or_else(ResearchOptions::default, ResearchOptions::for_variant)
        }
    }
}

/// What the request decided for the long task, after the router's own defaulting.
pub(super) struct Args<'r> {
    pub request: &'r Request,
    /// `reference`, or `survey` (a forced SURVEY).
    pub concept_mode: String,
    /// The attached template's heading outline; empty when none.
    pub template_outline: String,
    /// The id of the turn's throwaway document, under which its scratch records are kept.
    pub scratch: &'r str,
}

impl<'r> Args<'r> {
    pub fn new(
        request: &'r Request,
        concept_mode: &str,
        template_outline: &str,
        scratch: &'r str,
    ) -> Self {
        Self {
            request,
            concept_mode: concept_mode.to_string(),
            template_outline: template_outline.to_string(),
            scratch,
        }
    }
}

fn text_of(value: &Value, key: &str) -> String {
    py_str_or_empty(value.get(key))
}

fn env_flag(name: &str) -> bool {
    matches!(
        std::env::var(name)
            .unwrap_or_default()
            .trim()
            .to_lowercase()
            .as_str(),
        "1" | "true" | "yes" | "on"
    )
}

/// `os.environ.get(name, "1")` not in `("0", "false", "no", "off")`.
fn env_on(name: &str) -> bool {
    !matches!(
        std::env::var(name)
            .unwrap_or_else(|_| "1".into())
            .trim()
            .to_lowercase()
            .as_str(),
        "0" | "false" | "no" | "off"
    )
}

/// Runs `f` on the turn's emitter, which the writer, the research engine and the draft sink
/// share through a lock (each is a closure that must be `Send`).
fn with_out<R>(shared: &Mutex<&mut Emitter<'_>>, f: impl FnOnce(&mut Emitter<'_>) -> R) -> R {
    let mut guard = shared.lock().unwrap_or_else(PoisonError::into_inner);
    f(&mut guard)
}

/// An engine's `(event, payload)` as the chat stream carried it: a `stage` is a row of the
/// trace, and the typed verdicts ride the same channel with their numbers.
fn forward(out: &mut Emitter<'_>, event: &str, data: &Value) {
    match event {
        "stage" => {
            let step = data["step"].as_str().unwrap_or("");
            if !step.is_empty() {
                out.stage(
                    step,
                    data["source"].as_str().unwrap_or(""),
                    data["took"].as_f64().unwrap_or(0.0),
                );
            }
        }
        "grounding" | "section" | "structure" | "write_gate" | "drift" | "entity" => {
            out.evidence(event, data)
        }
        _ => {}
    }
}

/// `_chat_sources`: the pages a research payload grounded an answer in.
fn chat_sources(pages: Option<&Value>) -> Vec<ChatSource> {
    pages
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|page| !text_of(page, "url").is_empty())
        .map(|page| ChatSource {
            title: text_of(page, "title"),
            url: text_of(page, "url"),
        })
        .collect()
}

fn reply(task: &str, text: String, sources: Vec<ChatSource>, wrote_document: bool) -> ChatReply {
    ChatReply {
        reply: text,
        transport: "native".into(),
        task: task.to_string(),
        sources,
        wrote_document,
        questions: Vec::new(),
    }
}

/// `_normalise_chat_answer` for a task that returns a dict: the one reply shape the panel
/// renders. A result it cannot read is an error, never an empty answer.
fn normalise_answer(task: &str, result: &Value) -> AppResult<ChatReply> {
    // The pipeline asked a question instead of writing: a card, not an error.
    if let Some(needs) = result.get("needs_input").filter(|n| n.is_object()) {
        let questions = needs["questions"].as_array().cloned().unwrap_or_default();
        if !questions.is_empty() {
            return Ok(ChatReply {
                questions,
                ..reply(
                    task,
                    "I couldn't find usable sources for that subject. A few choices will change the result.".into(),
                    Vec::new(),
                    false,
                )
            });
        }
    }
    if crate::verify::truthy(&result["blocked"]) {
        let reason = text_of(result, "error");
        return Err(AppError::Other(if reason.is_empty() {
            py_str_or_empty(result.get("blocked"))
        } else {
            reason
        }));
    }
    if crate::verify::truthy(&result["error"]) {
        return Err(AppError::Other(text_of(result, "error")));
    }
    match task {
        "WRITE" | "REWRITE" => {
            let markdown = py_strip(&text_of(result, "markdown")).to_string();
            if markdown.is_empty() {
                return Err(AppError::Other(format!("{task} produced no document")));
            }
            // A provider failure must never be stored as prose.
            let failure = markdown.starts_with("still failing after")
                || markdown.starts_with("OpenRouter needs")
                || markdown
                    .strip_prefix("Error code: ")
                    .is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_digit()));
            if failure {
                return Err(AppError::Other(markdown));
            }
            // A halt stub is not the reader's document: the panel keeps it in the bubble.
            let produced = result
                .get("write_gate")
                .filter(|gate| gate.is_object())
                .and_then(|gate| gate.get("written"))
                .filter(|written| !written.is_null());
            let halted = markdown.trim_start().starts_with("# Generation Halted")
                || markdown.contains("THIS RUN PRODUCED NO CONTENT");
            let wrote = !halted
                && produced.is_none_or(|written| crate::writing::num_int(Some(written)) > 0);
            Ok(reply(
                task,
                markdown,
                chat_sources(result.get("research_pages")),
                wrote,
            ))
        }
        "CRITIQUE" => {
            let thoughts = py_strip(&text_of(&result["critique"], "thoughts")).to_string();
            if thoughts.is_empty() {
                return Err(AppError::Other("CRITIQUE produced no critique".into()));
            }
            Ok(reply(task, thoughts, Vec::new(), false))
        }
        "EXPLAIN" => {
            let answer = py_strip(&text_of(result, "answer")).to_string();
            if answer.is_empty() {
                return Err(AppError::Other("EXPLAIN produced no answer".into()));
            }
            Ok(reply(
                task,
                answer,
                chat_sources(result["research"].get("pages")),
                false,
            ))
        }
        "RESEARCH" => {
            let mut summary = py_strip(&text_of(result, "summary")).to_string();
            if summary.is_empty() {
                summary = py_strip(&text_of(result, "corpus")).to_string();
            }
            if summary.is_empty() {
                return Err(AppError::Other("RESEARCH produced no summary".into()));
            }
            Ok(reply(
                task,
                summary,
                chat_sources(result.get("pages")),
                false,
            ))
        }
        other => Err(AppError::Other(format!("unhandled task type '{other}'"))),
    }
}

/// `_chat_task_blocked`: a prerequisite write that stopped before producing a document ends
/// the turn.
fn blocked(result: &Value) -> bool {
    crate::verify::truthy(&result["blocked"]) || crate::verify::truthy(&result["error"])
}

/// `_survey_guard`: refuse a survey of a document with more sections than the limit, unless
/// `SURVEY_FORCE` is set.
fn survey_guard(document: &Value) -> Option<String> {
    if env_flag("SURVEY_FORCE") {
        return None;
    }
    let total = flatten(&document["sections"]).len();
    if total <= SURVEY_SECTION_LIMIT {
        return None;
    }
    let est_k = total * 900 / 1000;
    let est_days = est_k as f64 / 500.0;
    Some(format!(
        "Refusing survey mode: {total} sections exceeds the limit of {SURVEY_SECTION_LIMIT}. Survey extracts a concept per section (~{est_k}k tokens, ~{est_days:.1} daily budgets at 500k/day). Re-run with --survey-force if that is intended, or use the default reference mode."
    ))
}

/// `Task._prompt_document_mismatch`: refuses to write a document about a subject the source
/// document does not contain. Checked before the concept is extracted, because once the
/// prompt is blended in there is nothing left to compare against. Any failure of the check
/// lets the run go on.
fn prompt_document_mismatch(embed: &dyn Embed, document: &Value, prompt: &str) -> Option<String> {
    if matches!(
        std::env::var("QUILL_ALLOW_UNRELATED_PROMPT")
            .unwrap_or_default()
            .trim()
            .to_lowercase()
            .as_str(),
        "1" | "true" | "yes"
    ) {
        return None;
    }
    // A request that carries no competing subject (format this, tidy this) is not checked.
    let new_subject = crate::research::text::re!(
        r"(?i)\b(write|draft|compose|generate|create|produce|expand|rewrite|summari[sz]e|analyse|analyze|critique|review)\b"
    );
    if super::intent::is_document_edit_request(prompt)
        || (super::intent::is_format_request(prompt) && !new_subject.is_match(prompt))
    {
        return None;
    }
    let title = text_of(document, "title");
    let body: String = document["sections"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|s| {
            ["text", "concept", "title"]
                .iter()
                .map(|key| text_of(s, key))
                .find(|v| !v.is_empty())
                .unwrap_or_default()
        })
        .collect::<Vec<_>>()
        .join(" ");
    let probe = py_strip(&format!("{title} {}", head(&body, 4000))).to_string();
    if py_strip(prompt).is_empty() || probe.split_whitespace().count() < 20 {
        // Too little document to judge; never block on absent evidence.
        return None;
    }
    let reference = "This is a general reference sentence used to estimate the similarity floor between two unrelated English passages written about any subject.";
    let measured = (|| -> Result<(f64, f64), String> {
        let probe_vector = embed_one(embed, &probe)?;
        let raw = f64::from(similarity(
            &embed_one(embed, &head(prompt, 2000))?,
            &probe_vector,
        ));
        let floor = f64::from(similarity(&embed_one(embed, reference)?, &probe_vector));
        Ok((raw, floor.clamp(0.0, 0.95)))
    })();
    let Ok((raw, floor)) = measured else {
        tracing::warn!("prompt/document relevance check skipped");
        return None;
    };
    let score = (raw - floor) / (1.0 - floor).max(1e-6);
    // The midpoint of the measured gap between on-topic and off-topic prompts.
    let threshold = 0.21;
    (score < threshold).then(|| {
        format!(
            "Prompt and source document are unrelated (score {score:.3} < {threshold}). The document is titled {}, which does not cover the requested subject. Refusing to write a thesis about something the document does not contain. Pass a document on-topic for the prompt, or set QUILL_ALLOW_UNRELATED_PROMPT=1 to use this document as a structure template only.",
            py_repr(&head(&title, 120))
        )
    })
}

/// `Task._clarify_questions` and `_similar_topics`: the card shown when research found no
/// usable source. The three topics are one cheap call, presented as suggestions: the
/// resolver never swaps the reader's subject for one of them by itself.
async fn clarify_questions(model: &Model<'_>, concept: &str) -> Vec<Value> {
    let request = format!(
        "The topic \"{concept}\" returned no usable web sources. It may be fictional, misspelled, or too new.\nName three real, widely documented subjects a reader might have meant. One per line as: Name - one short reason. No numbering, no other text."
    );
    let topics = match crate::llm::complete(
        model.provider,
        crate::llm::Call {
            prompt: &request,
            system: crate::prose::QUILL_SYSTEM,
            model: Some(&model.provider.writing_model),
            temperature: Some(0.4),
            max_tokens: model.max_tokens,
        },
    )
    .await
    {
        Ok(reply) => similar_topics(&reply),
        Err(error) => {
            tracing::warn!("similar-topic suggestions failed: {error}");
            Vec::new()
        }
    };
    let mut options: Vec<Value> = topics
        .iter()
        .take(2)
        .map(|topic| {
            json!({
                "label": format!("Use \u{201c}{topic}\u{201d} instead"),
                "description": "Research this real subject and write the report.",
            })
        })
        .collect();
    options.push(json!({
        "label": "Keep the original subject",
        "description": "Search again under the same name.",
    }));
    options.push(json!({
        "label": "I'll type the real subject",
        "description": "Use the box below to name a real subject or an analogue.",
    }));
    options.truncate(4);
    vec![json!({
        "header": "Subject",
        "question": format!("I couldn't find usable sources for \u{201c}{concept}\u{201d}. Which subject should I research instead?"),
        "multiSelect": false,
        "options": options,
    })]
}

/// The subjects in the model's reply: up to three names of one to six words, no repeats.
fn similar_topics(reply: &str) -> Vec<String> {
    let mut topics: Vec<String> = Vec::new();
    for line in reply.lines() {
        let cleaned = py_strip(line.trim_start_matches(|c: char| {
            c.is_whitespace()
                || matches!(c, '-' | '*' | '\u{2022}' | '.' | ')')
                || c.is_ascii_digit()
        }));
        if cleaned.is_empty() {
            continue;
        }
        let name = crate::research::text::re!(r"\s[\u{2014}\u{2013}-]\s|:\s")
            .splitn(cleaned, 2)
            .next()
            .unwrap_or("");
        let name = py_strip(name.trim_matches('"')).trim_matches('"').trim();
        let words = name.split_whitespace().count();
        if !(1..=6).contains(&words) || name.chars().count() < 4 {
            continue;
        }
        if topics
            .iter()
            .any(|t| t.to_lowercase() == name.to_lowercase())
        {
            continue;
        }
        topics.push(name.to_string());
        if topics.len() == 3 {
            break;
        }
    }
    topics
}

/// The throwaway document a turn works on, and what its stages left in the store.
struct Scratch {
    id: String,
    document: Value,
    /// `concept:{id}`, `research:{id}` and `written:{id}`, as the stages left them.
    concept: Value,
    research: Value,
    written: Value,
}

/// One long task in flight.
pub(super) struct Run<'a, 'b> {
    pub model: &'a Model<'a>,
    pub services: &'a mut Services<'b>,
    pub args: &'a Args<'a>,
    scratch: Scratch,
}

impl<'a, 'b> Run<'a, 'b> {
    pub fn new(model: &'a Model<'a>, services: &'a mut Services<'b>, args: &'a Args<'a>) -> Self {
        Self {
            model,
            services,
            args,
            scratch: Scratch {
                id: args.scratch.to_string(),
                document: Value::Null,
                concept: Value::Null,
                research: Value::Null,
                written: Value::Null,
            },
        }
    }

    fn provider(&self) -> &'a ResolvedProvider {
        self.model.provider
    }

    async fn checkpoint(&self) -> AppResult<()> {
        self.services
            .control
            .checkpoint()
            .await
            .map_err(WritingError::from)?;
        Ok(())
    }

    async fn keep(&self, kind: &str, record: &Value) {
        if let Some(pool) = self.services.pool {
            if let Err(error) = workspace::save_record(pool, &self.scratch.id, kind, record).await {
                tracing::warn!("could not keep the turn's {kind} record: {error}");
            }
        }
    }

    /// The task `task_type`, to its reply (`_chat_dispatch`).
    pub async fn run(
        &mut self,
        out: &mut Emitter<'_>,
        task_type: &str,
        task: &str,
        draft: &str,
        question: &str,
    ) -> AppResult<ChatReply> {
        let prompt = if question.is_empty() { task } else { question };
        let template = !self.args.template_outline.is_empty();
        match task_type {
            "WRITE" => {
                self.open_document(out, draft, false).await?;
                let written = self.write(out, prompt, "WRITE").await?;
                normalise_answer("WRITE", &written)
            }
            "REWRITE" if template => {
                self.open_document(out, draft, true).await?;
                let rewritten = self.template_rewrite(out, prompt).await?;
                normalise_answer("REWRITE", &rewritten)
            }
            "REWRITE" => {
                self.open_document(out, draft, false).await?;
                // The chat's "rewrite this" means "produce the document, then rewrite it".
                let written = self.write(out, prompt, "REWRITE").await?;
                if blocked(&written) {
                    return normalise_answer("REWRITE", &written);
                }
                let rewritten = self.rewrite(out, prompt).await?;
                normalise_answer("REWRITE", &rewritten)
            }
            "CRITIQUE" => {
                self.open_document(out, draft, false).await?;
                // There is nothing to critique until the draft has been written.
                let written = self.write(out, prompt, "CRITIQUE").await?;
                if blocked(&written) {
                    return normalise_answer("CRITIQUE", &written);
                }
                let critique = self.critique(prompt).await?;
                normalise_answer("CRITIQUE", &critique)
            }
            "RESEARCH" => {
                let payload = self.research_only(out, task, self.args.request).await?;
                normalise_answer("RESEARCH", &payload)
            }
            "EXPLAIN" => {
                let explained = self.explain_by_research(out, prompt).await?;
                normalise_answer("EXPLAIN", &explained)
            }
            other => Err(AppError::Other(format!("unhandled task type '{other}'"))),
        }
    }

    /// The draft as a throwaway document: parsed into a section tree by the model (a
    /// template adaptation needs the markdown as written, so it is not parsed).
    async fn open_document(
        &mut self,
        out: &mut Emitter<'_>,
        draft: &str,
        verbatim: bool,
    ) -> AppResult<()> {
        let mut document = if verbatim {
            json!({"title": "Chat draft", "markdown": draft, "sections": []})
        } else {
            self.checkpoint().await?;
            let started = Instant::now();
            let parsed = parse_text(
                self.provider(),
                &head(draft, CHAT_DRAFT_CHARS),
                "chat-draft.md",
            )
            .await?;
            out.stage(
                "Reading the document",
                "DocumentParser.parse_text",
                started.elapsed().as_secs_f64(),
            );
            parsed
        };
        document["unique_id"] = json!(self.scratch.id);
        self.scratch.document = document;
        Ok(())
    }

    // -----------------------------------------------------------------------------------
    // WRITE
    // -----------------------------------------------------------------------------------

    /// `Task.Write`: a long-form write, with its generation ledger record. A run that raises,
    /// is blocked or ends in a halt stub is still a generation and is recorded.
    async fn write(
        &mut self,
        out: &mut Emitter<'_>,
        prompt: &str,
        label: &str,
    ) -> AppResult<Value> {
        let started = Instant::now();
        let result = self.write_document(out, prompt, label).await;
        let facts = ledger::RunFacts {
            prompt: prompt.to_string(),
            document_id: self.scratch.id.clone(),
            provider: self.provider().protocol.clone(),
            model: self.provider().model.clone(),
            total_ms: started.elapsed().as_millis() as i64,
            ..Default::default()
        };
        let record = match &result {
            Ok(payload) => ledger::write_record(&facts, Some(payload), None),
            Err(error) => ledger::write_record(&facts, None, Some(&error.to_string())),
        };
        if let Some(pool) = self.services.pool {
            let run_id = text_of(&record, "runId");
            let id = format!("generation:{run_id}");
            if let Err(error) = workspace::save_record(pool, &id, "generation", &record).await {
                // A failed store must never fail the run.
                tracing::warn!("could not keep the generation record: {error}");
            }
        }
        result
    }

    /// `Task._write`.
    async fn write_document(
        &mut self,
        out: &mut Emitter<'_>,
        prompt: &str,
        label: &str,
    ) -> AppResult<Value> {
        let write_started = Instant::now();
        let provider = self.provider();
        let (embed, control, pool) = (
            self.services.embed,
            self.services.control,
            self.services.pool,
        );
        let request = self.args.request;
        let document = self.scratch.document.clone();
        let session_id: String = uuid::Uuid::new_v4()
            .simple()
            .to_string()
            .chars()
            .take(12)
            .collect();
        let template_outline = template_outline_lines(&self.args.template_outline).join("\n");
        let stopped = |error: String, reason: &str| json!({"error": error, "blocked": reason, "session_id": session_id, "session_name": ""});

        if self.args.concept_mode == "survey" {
            if let Some(guard) = survey_guard(&document) {
                return Ok(stopped(guard, "survey_limit"));
            }
        }
        if template_outline.is_empty() {
            if let Some(mismatch) = prompt_document_mismatch(embed, &document, prompt) {
                return Ok(stopped(mismatch, "prompt_document_mismatch"));
            }
        }

        // The subject: the reader's request distilled against the document.
        self.checkpoint().await?;
        let concept_started = Instant::now();
        let mut concepts = ConceptEngine::new(provider, embed)
            .with_mode(ConceptMode::parse(&self.args.concept_mode));
        if let Some(pool) = pool {
            concepts = concepts.with_store(pool);
        }
        let concept = concepts.run(&document, prompt).await?;
        let took = concept_started.elapsed().as_secs_f64();
        out.stage("Thinking it through", "Agent.Sage", took);
        out.stage(
            "Working out the subject",
            "ConceptEngine._prompt_concept",
            took,
        );
        let topic = text_of(&concept, "concept");

        let shared = Mutex::new(out);
        let mut progress =
            |event: &str, data: Value| with_out(&shared, |o| forward(o, event, &data));
        let mut on_draft = |text: &str| with_out(&shared, |o| o.draft(text, label));

        // Research.
        self.checkpoint().await?;
        let research_started = Instant::now();
        let mut research_progress =
            |event: &str, data: Value| with_out(&shared, |o| forward(o, event, &data));
        let mut engine = ResearchEngine::new(
            provider,
            Some(embed),
            self.services.research_options(Some(&request.variant)),
        )
        .with_progress(&mut research_progress);
        if let Some(ocr) = self.services.ocr.clone() {
            engine = engine.with_ocr(ocr);
        }
        if let Some(pool) = pool {
            engine = engine.with_store(pool);
        }
        if let Some(answerer) = self.services.answerer.as_deref_mut() {
            engine = engine.with_answerer(answerer);
        }
        let mut research = engine.run(&topic, &self.scratch.id, prompt).await?;
        let research_ms = research_started.elapsed().as_millis() as i64;

        let options = WriteOptions {
            prompt: prompt.to_string(),
            document_type: request.document_type.clone(),
            template_outline: self.args.template_outline.clone(),
            natural_voice: request.natural_voice,
            writing_profile: request.writing_profile.clone(),
            token_saving: request.token_saving,
            min_section_support: None,
        };

        // No evidence is a question, not a dead end: the reader learns more from being asked
        // which real subject they meant than from a "Generation Halted" notice. The sidecar
        // plans the document before it checks, and throws the plan away, so the plan's call
        // (and its row in the trace) is made here too.
        let relevant = crate::writing::num_int(Some(&research["relevant_pages"]));
        if relevant == 0 {
            if template_outline.is_empty() {
                let (style, plan_requirements) =
                    compose_style(&options, &text_of(&document, "kind"), false);
                WritingEngine::new(
                    provider,
                    control,
                    embed,
                    EngineConfig {
                        style,
                        plan_requirements,
                        token_saving: request.token_saving,
                        ..Default::default()
                    },
                )
                .planner(&topic, &mut progress)
                .await?;
            }
            let questions = clarify_questions(self.model, &topic).await;
            return Ok(json!({
                "error": "No usable sources were found for this subject.",
                "needs_input": {
                    "reason": "no_evidence",
                    "topic": topic,
                    "evidence": evidence_of(&research),
                    "questions": questions,
                },
            }));
        }

        // Plan and write.
        let writing_started = Instant::now();
        let mut run = write_document(
            provider,
            control,
            embed,
            &document,
            &concept,
            &research,
            &options,
            Some(&mut on_draft),
            &mut progress,
        )
        .await?;
        let mut written = run.output.markdown.clone();
        let mut research_note_text = run.output.research_note.clone();

        // Gap research: one budgeted round, repeated, for the sections that came back empty.
        let mut gap: Option<Value> = None;
        if gap_research_enabled()
            && !request.token_saving
            && request.variant.to_lowercase() != "fast"
        {
            let mut reports: Vec<Value> = Vec::new();
            for _ in 0..gap_research_rounds() {
                control.checkpoint().await.map_err(WritingError::from)?;
                let round = close_research_gaps(
                    provider,
                    &mut run.engine,
                    &mut engine,
                    &research,
                    &topic,
                    prompt,
                    &mut progress,
                )
                .await?;
                reports.push(round.report);
                let Some(document) = round.document else {
                    break;
                };
                written = document;
                research = round.research.unwrap_or(research);
                research_note_text = round.note.unwrap_or(research_note_text);
            }
            if let Some(last) = reports.last() {
                let titles = |key: &str| -> Vec<String> {
                    let mut all: Vec<String> = reports
                        .iter()
                        .flat_map(|r| r[key].as_array().cloned().unwrap_or_default())
                        .filter_map(|t| t.as_str().map(str::to_string))
                        .collect();
                    all.sort();
                    all.dedup();
                    all
                };
                gap = Some(json!({
                    "rounds": reports.len(),
                    "queries": reports.iter().flat_map(|r| r["queries"].as_array().cloned().unwrap_or_default()).collect::<Vec<_>>(),
                    "pages_added": reports.iter().map(|r| crate::writing::num_int(Some(&r["pages_added"]))).sum::<i64>(),
                    "rewritten": titles("rewritten"),
                    "still_placeholder": last["still_placeholder"].clone(),
                    "skipped": last["skipped"].clone(),
                    "reports": reports,
                }));
            }
            if !run.output.reference_entries.is_empty() {
                // A gap round can add sources. The body has cited the numbers it was given,
                // so a new source joins the end of the list.
                let sources = research["sources"].as_array().cloned().unwrap_or_default();
                run.output.reference_entries =
                    extend_references(&run.output.reference_entries, &sources, DEFAULT_LIMIT);
                run.engine.citations = citation_guide(&run.output.reference_entries);
            }
        }
        drop(research_note_text);

        // Layer two: correct the paragraphs the screen flagged, keeping the version whose
        // score is lower. A token-saving run skips it: a rewrite pass is the opposite of
        // saving tokens.
        let mut humanize_report = Value::Null;
        if env_on("QUILL_HUMANIZE") && !request.token_saving && !py_strip(&written).is_empty() {
            control.checkpoint().await.map_err(WritingError::from)?;
            let (text, report) = Humanizer::new(provider, HumanizerOptions::default())
                .run(&written)
                .await;
            written = text;
            humanize_report = report;
        }

        control.checkpoint().await.map_err(WritingError::from)?;
        let corpus = text_of(&research, "corpus");
        let sources_text: Vec<String> = if corpus.is_empty() {
            vec![topic.clone()]
        } else {
            vec![topic.clone(), corpus]
        };
        let plagiarism = Plagiarism::new(provider, embed, control)
            .run(&written, &sources_text, &mut progress)
            .await?;

        // Claim-level verification is evidence, not an edit: it reports which claims rest
        // on two sources, one source, or none, on the text the reader will actually get.
        let passages = research["passages"].as_array().cloned().unwrap_or_default();
        let mut claim_audit = Value::Null;
        if !passages.is_empty() && !py_strip(&written).is_empty() && !request.token_saving {
            control.checkpoint().await.map_err(WritingError::from)?;
            let judge = env_flag("QUILL_CLAIM_JUDGE").then(|| {
                // `ResolvedProvider` is not `Clone`: the judge owns its own copy.
                AgentJudge::new(ResolvedProvider {
                    id: provider.id.clone(),
                    vendor: provider.vendor.clone(),
                    protocol: provider.protocol.clone(),
                    base_url: provider.base_url.clone(),
                    model: provider.model.clone(),
                    thinking_model: provider.thinking_model.clone(),
                    writing_model: provider.writing_model.clone(),
                    api_key: provider.api_key.clone(),
                })
            });
            claim_audit = audit_claims(
                &written,
                &passages,
                embed,
                &AuditOptions::default(),
                judge.as_ref().map(|j| j as &dyn Judge),
            )
            .await;
        }

        // References and the structure gate, on the finished document.
        run.output.write_gate = run.engine.last_gate().clone();
        let sources = research["sources"].as_array().cloned().unwrap_or_default();
        let (written, references, structure) =
            finalize_document(&mut run.output, &written, &sources);
        if let Some(structure) = &structure {
            let missing: Vec<String> = structure["missing"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|m| m.as_str().map(str::to_string))
                .collect();
            let ok = structure["ok"] == json!(true);
            let step = if ok {
                "Checked the document structure".to_string()
            } else {
                format!("Structure incomplete: {}", missing.join(", "))
            };
            with_out(&shared, |o| {
                o.evidence(
                    "structure",
                    &json!({
                        "step": step,
                        "ok": ok,
                        "missing": missing,
                        "document_type": text_of(structure, "document_type"),
                        "references_missing": structure["references_missing"] == json!(true),
                    }),
                )
            });
        }

        // Citation checks resolve DOIs over the network, so they are opt-in for most forms
        // and on by default where references are part of the genre.
        let mut citations = Value::Null;
        if !request.token_saving
            && !py_strip(&written).is_empty()
            && (env_flag("QUILL_CITATION_CHECK")
                || matches!(run.output.document_type.as_str(), "thesis" | "paper"))
        {
            control.checkpoint().await.map_err(WritingError::from)?;
            citations = annotate_references(&written).await;
        }

        let payload = json!({
            "unique_id": self.scratch.id,
            "session_id": session_id,
            "session_name": "",
            "title": text_of(&document, "title"),
            "markdown": written,
            "humanize": humanize_report,
            "concept": topic,
            "research": text_of(&research, "summary"),
            "research_pages": research["pages"].clone(),
            "research_corpus": text_of(&research, "corpus"),
            "research_quality": research["quality"].clone(),
            "research_relevant_pages": research["relevant_pages"].clone(),
            "low_research": research["low_research"] == json!(true),
            "timings": {
                "research_ms": research_ms,
                "writing_ms": writing_started.elapsed().as_millis() as i64,
                "total_ms": write_started.elapsed().as_millis() as i64,
            },
            "write_gate": run.output.write_gate,
            "source_structure": run.output.source_structure,
            "plagiarism": plagiarism,
            "claim_audit": claim_audit,
            "citations": citations,
            "references": references,
            "structure": structure,
            "passages": passages,
            "research_evidence": research["evidence"].clone(),
            "gap_research": gap,
        });
        drop((on_draft, progress, run, engine));
        // What the stages after this one read back, as the sidecar's store held it.
        self.scratch.concept = concept.clone();
        self.scratch.research = {
            let first = match pool {
                Some(pool) => workspace::load_research(pool, &self.scratch.id).await?,
                None => None,
            };
            first.unwrap_or_else(|| research.clone())
        };
        self.scratch.written = payload.clone();
        self.keep("written", &payload).await;
        Ok(payload)
    }

    // -----------------------------------------------------------------------------------
    // REWRITE
    // -----------------------------------------------------------------------------------

    /// `Task.ReWrite`: the section writer again, over the document `Write` produced.
    async fn rewrite(&mut self, out: &mut Emitter<'_>, prompt: &str) -> AppResult<Value> {
        let provider = self.provider();
        let (embed, control) = (self.services.embed, self.services.control);
        let request = self.args.request;
        let document = self.scratch.document.clone();
        let existing = self.scratch.written.clone();
        let concept = self.scratch.concept.clone();
        let research = self.scratch.research.clone();

        let first = |a: String, b: String| if a.is_empty() { b } else { a };
        let prompt_text = first(
            text_of(&concept, "concept"),
            first(text_of(&document, "title"), prompt.to_string()),
        );
        let (style, type_style) = compose_style(
            &WriteOptions {
                prompt: prompt.to_string(),
                document_type: request.document_type.clone(),
                natural_voice: request.natural_voice,
                writing_profile: request.writing_profile.clone(),
                ..Default::default()
            },
            &text_of(&document, "kind"),
            false,
        );
        let shared = Mutex::new(out);
        let mut progress =
            |event: &str, data: Value| with_out(&shared, |o| forward(o, event, &data));
        let mut on_draft = |text: &str| with_out(&shared, |o| o.draft(text, "REWRITE"));
        let mut writer = WritingEngine::new(
            provider,
            control,
            embed,
            EngineConfig {
                style,
                plan_requirements: type_style,
                token_saving: request.token_saving,
                ..Default::default()
            },
        );
        let mut plan = writer
            .planner(
                &format!("{prompt_text}\n\nRewrite guidance: {prompt}"),
                &mut progress,
            )
            .await?;
        // A rewrite of a template is still a fill of that template: the reader's headings win.
        let source = source_plan(&document, prompt);
        let source_headings = source.as_object().is_some_and(|m| !m.is_empty());
        if source_headings {
            plan = source.clone();
        }
        // A rewrite is grounded in the document it rewrites; the web corpus is extra context,
        // never what decides whether the rewrite may run.
        let source_text = strip_generated_noise(&first(
            text_of(&existing, "markdown"),
            text_of(&document, "markdown"),
        ));
        let web_corpus = py_strip(&text_of(&research, "corpus")).to_string();
        let corpus = [source_text.as_str(), web_corpus.as_str()]
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n");
        let context = if corpus.is_empty() {
            prompt_text.clone()
        } else {
            format!("{prompt_text}\n\nRESEARCH:\n{corpus}")
        };
        let evidence = json!({
            "corpus_chars": corpus.chars().count(),
            "relevant_pages": crate::writing::num_int(Some(&research["relevant_pages"]))
                .max(i64::from(!source_text.is_empty())),
            "quality": crate::writing::num_float(Some(&research["quality"])),
            "page_titles": research["pages"].as_array().map(|pages| {
                pages.iter().map(|p| json!(text_of(p, "title"))).collect::<Vec<_>>()
            }).unwrap_or_default(),
            "source_grounded": !source_text.is_empty(),
        });
        let passages = research["passages"].as_array().cloned().unwrap_or_default();
        let mut written = writer
            .writer(
                &plan,
                &context,
                "",
                &evidence,
                Some(&mut on_draft),
                &passages,
                &mut progress,
            )
            .await?;
        if env_on("QUILL_HUMANIZE") && !request.token_saving && !py_strip(&written).is_empty() {
            control.checkpoint().await.map_err(WritingError::from)?;
            written = Humanizer::new(provider, HumanizerOptions::default())
                .run(&written)
                .await
                .0;
        }
        control.checkpoint().await.map_err(WritingError::from)?;
        let web = text_of(&research, "corpus");
        let sources: Vec<String> = if web.is_empty() {
            vec![prompt_text.clone()]
        } else {
            vec![prompt_text.clone(), web]
        };
        let plagiarism = Plagiarism::new(provider, embed, control)
            .run(&written, &sources, &mut progress)
            .await?;
        let payload = json!({
            "unique_id": self.scratch.id,
            "title": first(text_of(&existing, "title"), text_of(&document, "title")),
            "markdown": written,
            "concept": prompt_text,
            "research": text_of(&research, "summary"),
            "source_structure": if source_headings { source["sections"].as_array().map(|s| s.iter().map(|x| json!(text_of(x, "title"))).collect::<Vec<_>>()).unwrap_or_default() } else { Vec::new() },
            "write_gate": writer.last_gate().clone(),
            "plagiarism": plagiarism,
        });
        self.scratch.written = payload.clone();
        self.keep("written", &payload).await;
        Ok(payload)
    }

    /// `Task.TemplateRewrite`: the draft rewritten into the structure of an attached template.
    /// The template's headings are the structure and the existing draft is the evidence, so
    /// there is no web research and no invented outline.
    async fn template_rewrite(&mut self, out: &mut Emitter<'_>, prompt: &str) -> AppResult<Value> {
        let provider = self.provider();
        let (embed, control) = (self.services.embed, self.services.control);
        let request = self.args.request;
        let document = self.scratch.document.clone();
        let source_text = strip_generated_noise(&text_of(&document, "markdown"));
        if source_text.is_empty() {
            return Ok(json!({"error": "No document to rewrite. Open a document first."}));
        }
        let outline = template_outline_lines(&self.args.template_outline).join("\n");
        let headings = template_headings(&outline);
        if headings.len() < 2 {
            return Ok(json!({
                "error": "The attached document has no readable chapter outline to use as a format template.",
            }));
        }
        let mut style_parts = vec![TEMPLATE_STYLE_RULES.to_string()];
        if request.natural_voice {
            style_parts.push(NATURAL_VOICE_STYLE.to_string());
        }
        let profile = py_strip(&request.writing_profile);
        if !profile.is_empty() {
            style_parts.push(format!(
                "Where the writing profile below conflicts with the rules above, follow the writing profile.\n{profile}"
            ));
        }
        // The outline is the required structure, so the per-section relevance gate must not
        // replace the front matter and structural headings with placeholders.
        let mut writer = WritingEngine::new(
            provider,
            control,
            embed,
            EngineConfig {
                style: style_parts.join("\n"),
                plan_requirements: String::new(),
                token_saving: request.token_saving,
                min_section_support: Some(0.0),
                ..Default::default()
            },
        );
        let title = text_of(&document, "title");
        let stripped = strip_attachments(prompt);
        let request_text = if stripped.is_empty() {
            prompt.to_string()
        } else {
            stripped
        };
        let context = format!("{title}\n\n{request_text}\n\nRESEARCH:\n{source_text}");
        let evidence = json!({
            "corpus_chars": source_text.chars().count(),
            "relevant_pages": 1,
            "quality": 1.0,
            "page_titles": [],
            "source_grounded": true,
            "concept": request_text,
        });
        let shared = Mutex::new(out);
        let mut progress =
            |event: &str, data: Value| with_out(&shared, |o| forward(o, event, &data));
        let mut on_draft = |text: &str| with_out(&shared, |o| o.draft(text, "REWRITE"));
        let written = writer
            .writer(
                &json!({"plan": outline}),
                &context,
                "",
                &evidence,
                Some(&mut on_draft),
                &[],
                &mut progress,
            )
            .await?;
        control.checkpoint().await.map_err(WritingError::from)?;
        let plagiarism = Plagiarism::new(provider, embed, control)
            .run(&written, std::slice::from_ref(&request_text), &mut progress)
            .await?;
        let payload = json!({
            "unique_id": self.scratch.id,
            "title": title,
            "markdown": written,
            "concept": request_text,
            "research": "",
            "source_structure": headings,
            "write_gate": writer.last_gate().clone(),
            "plagiarism": plagiarism,
        });
        self.keep("written", &payload).await;
        Ok(payload)
    }

    // -----------------------------------------------------------------------------------
    // CRITIQUE, RESEARCH, EXPLAIN
    // -----------------------------------------------------------------------------------

    /// `Task.Critique`: the Warden checks the written document against the research (or the
    /// source draft), the Oracle critiques it against its concept.
    async fn critique(&mut self, _prompt: &str) -> AppResult<Value> {
        let written = self.scratch.written.clone();
        let research = self.scratch.research.clone();
        let document = self.scratch.document.clone();

        self.checkpoint().await?;
        let corpus = {
            let corpus = text_of(&research, "corpus");
            if corpus.is_empty() {
                text_of(&document, "markdown")
            } else {
                corpus
            }
        };
        let warden = warden(self.model, &corpus, &text_of(&written, "markdown")).await?;
        self.checkpoint().await?;
        let oracle = crate::research::oracle(
            self.provider(),
            &format!(
                "Critique this document critically against its concept.\n\nCONCEPT:\n{}\n\nDOCUMENT:\n{}",
                text_of(&written, "concept"),
                head(&text_of(&written, "markdown"), 3000)
            ),
        )
        .await?;
        let payload = json!({
            "unique_id": self.scratch.id,
            "issues": warden["issues"],
            "warden_status": warden["status"],
            // The sidecar only unwraps a dict, so the reader gets pydantic's repr.
            "critique": {"thoughts": oracle_repr(&oracle)},
        });
        self.keep("critique", &payload).await;
        Ok(payload)
    }

    /// `Task.Research`: web research on the whole conversation text.
    async fn research_only(
        &mut self,
        out: &mut Emitter<'_>,
        task: &str,
        request: &Request,
    ) -> AppResult<Value> {
        self.checkpoint().await?;
        let shared = Mutex::new(out);
        let mut progress =
            |event: &str, data: Value| with_out(&shared, |o| forward(o, event, &data));
        let mut engine = ResearchEngine::new(
            self.provider(),
            Some(self.services.embed),
            self.services.research_options(Some(&request.variant)),
        )
        .with_progress(&mut progress);
        if let Some(ocr) = self.services.ocr.clone() {
            engine = engine.with_ocr(ocr);
        }
        if let Some(answerer) = self.services.answerer.as_deref_mut() {
            engine = engine.with_answerer(answerer);
        }
        engine.run(task, "", task).await
    }

    /// `Task.Explain` with no draft: research the question, then explain from the corpus alone.
    async fn explain_by_research(
        &mut self,
        out: &mut Emitter<'_>,
        prompt: &str,
    ) -> AppResult<Value> {
        self.checkpoint().await?;
        let shared = Mutex::new(out);
        let mut progress =
            |event: &str, data: Value| with_out(&shared, |o| forward(o, event, &data));
        let mut engine = ResearchEngine::new(
            self.provider(),
            Some(self.services.embed),
            self.services.research_options(None),
        )
        .with_progress(&mut progress);
        if let Some(ocr) = self.services.ocr.clone() {
            engine = engine.with_ocr(ocr);
        }
        if let Some(answerer) = self.services.answerer.as_deref_mut() {
            engine = engine.with_answerer(answerer);
        }
        let payload = engine.run(prompt, "", prompt).await?;
        let corpus = head(&text_of(&payload, "corpus"), 12000);
        let answer = self
            .model
            .ask(
                Slot::Default,
                "You give concise, well-grounded explanations.",
                &format!("QUESTION: {prompt}\n\nExplain using only the research below.\n\nRESEARCH:\n{corpus}"),
            )
            .await?;
        Ok(json!({"answer": answer, "research": payload}))
    }
}

/// `Agent.Warden`: whether the document is consistent with the research and original.
async fn warden(model: &Model<'_>, research: &str, document: &str) -> AppResult<Value> {
    const WARDEN_SYSTEM: &str = "You are a fact-checking and plagiarism agent.\n\n        You are given a piece of research and a document. Compare the document against the research\n        and identify any factual inconsistencies or unoriginal/copied content.\n\n        Respond with valid JSON only, no other text, in this exact shape:\n        {\"status\": \"clean\" or \"flagged\", \"issues\": [\"<ISSUE>\", \"<ISSUE>\", ...]}\n        ";
    let reply = model
        .ask(
            Slot::Thinking,
            WARDEN_SYSTEM,
            &format!("RESEARCH:\n{research}\n\nDOCUMENT:\n{document}"),
        )
        .await?;
    let report = crate::assist::parse_object(&reply).and_then(|map| {
        let status = match map.get("status") {
            None => "clean".to_string(),
            Some(Value::String(s)) => s.clone(),
            Some(_) => return None,
        };
        let issues = match map.get("issues") {
            None => Vec::new(),
            Some(Value::Array(items)) => items
                .iter()
                .map(|i| i.as_str().map(str::to_string))
                .collect::<Option<Vec<_>>>()?,
            Some(_) => return None,
        };
        Some(json!({"status": status, "issues": issues}))
    });
    Ok(report.unwrap_or_else(|| json!({"status": "clean", "issues": [reply]})))
}

/// The critique the reader sees: the reviewer's thoughts. The sidecar showed pydantic's repr of
/// the whole decision (`thoughts='…' decision='done' …`); that repr stays only as the fallback
/// for a decision with no thoughts.
fn oracle_repr(decision: &crate::research::OracleDecision) -> String {
    let thoughts = decision.thoughts.trim();
    if !thoughts.is_empty() {
        return thoughts.to_string();
    }
    let queries = decision
        .next_queries
        .iter()
        .map(|q| py_repr(q))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "thoughts={} decision={} next_queries=[{queries}] confidence={}",
        py_repr(&decision.thoughts),
        py_repr(&decision.decision),
        py_float(decision.confidence)
    )
}

/// What one gap round did and what it changed.
struct GapRound {
    /// The document with the re-written sections spliced in; `None` when nothing changed.
    document: Option<String>,
    report: Value,
    research: Option<Value>,
    note: Option<String>,
}

/// `Task._close_research_gaps`: one budgeted research round for the sections that came back
/// empty. Exactly one round for the whole document per call: the sections are merged into a
/// single term list and a single set of queries, so ten failing sections never become ten
/// searches.
async fn close_research_gaps(
    provider: &ResolvedProvider,
    writer: &mut WritingEngine<'_>,
    research_engine: &mut ResearchEngine<'_>,
    research: &Value,
    concept: &str,
    prompt: &str,
    progress: &mut (dyn FnMut(&str, Value) + Send),
) -> AppResult<GapRound> {
    let mut report = json!({
        "rounds": 0, "queries": [], "pages_added": 0,
        "rewritten": [], "skipped": "",
    });
    let none = |report: Value| GapRound {
        document: None,
        report,
        research: None,
        note: None,
    };
    let failed: Vec<Value> = writer
        .last_sections()
        .iter()
        .filter(|s| s.status != Status::Written)
        .map(|s| s.to_value())
        .collect();
    if failed.is_empty() {
        report["skipped"] = json!("every section was written");
        return Ok(none(report));
    }
    let corpus = text_of(research, "corpus");
    let budget = gap_research_sections_budget();
    let targets: Vec<Value> = failed.iter().take(budget).cloned().collect();

    // What to research is the section's own requirements, not the words the corpus happens
    // to lack: ask what must be known to write it.
    let needs = section_research_needs(provider, &targets, concept).await?;
    let terms: Vec<String> = needs["queries"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|q| q.as_str().map(str::to_string))
        .collect();
    if targets.is_empty() || terms.is_empty() {
        report["skipped"] = json!(format!(
            "{} placeholder section(s), but none yielded a searchable requirement; nothing to research",
            failed.len()
        ));
        return Ok(none(report));
    }
    let seen: Vec<String> = research["pages"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|p| text_of(p, "url"))
        .collect();
    let round = research_engine
        .targeted_research(
            &terms,
            concept,
            Some(gap_research_queries_budget()),
            Some(gap_research_pages_budget()),
            &seen,
        )
        .await;
    report["rounds"] = json!(1);
    report["queries"] = json!(round.queries);
    report["terms"] = json!(round.terms);
    report["pages_added"] = json!(round.pages.len());
    report["skipped"] = json!(round.skipped);
    report["sections_considered"] = json!(failed.len());
    report["sections_targeted"] = json!(targets.len());
    report["section_budget"] = json!(budget);
    if round.pages.is_empty() {
        return Ok(none(report));
    }

    let mut merged_pages: Vec<Page> = research_engine.last_pages.clone();
    merged_pages.extend(round.pages.iter().cloned());
    // Cumulative: a second round must assess the corpus the first produced.
    research_engine.last_pages = merged_pages.clone();
    let mut merged_corpus = corpus_from_pages(&round.pages);
    if !corpus.is_empty() {
        merged_corpus = format!("{corpus}\n\n{merged_corpus}");
    }
    let assessment = research_engine.assess(concept, &merged_pages);
    // The new pages can be off-topic and the writer grounds sections in whatever the corpus
    // says: the same additive check the first corpus gets, reported and never used to block.
    let page_rows: Vec<Value> = merged_pages.iter().map(Page::to_value).collect();
    let drift = detect_drift(concept, prompt, &merged_corpus, Some(&page_rows));
    report["merged_drift"] = drift["drift_detected"].clone();
    report["merged_drift_signal"] = drift["signal"].clone();
    let merged = merge_gap_research(
        research,
        &merged_pages,
        &merged_corpus,
        &assessment,
        research_engine.min_research_quality,
        research_engine.min_pdf_sources,
    );
    let merged_note = research_note(&merged);
    let context = if merged_corpus.is_empty() {
        concept.to_string()
    } else {
        format!("{concept}\n\nRESEARCH:\n{merged_corpus}")
    };
    let rewritten = writer
        .rewrite_sections(
            &context,
            &targets,
            &merged_note,
            &evidence_of(&merged),
            progress,
        )
        .await?;
    // Keep the writer's own record in step with the splice.
    writer.record_rewrites(&rewritten);
    let outcomes = rewritten["outcomes"]
        .as_object()
        .cloned()
        .unwrap_or_default();
    let titles = |written: bool| -> Vec<String> {
        let mut found: Vec<String> = outcomes
            .values()
            .filter(|o| (text_of(o, "status") == "written") == written)
            .map(|o| text_of(o, "title"))
            .collect();
        found.sort();
        found
    };
    report["rewritten"] = json!(titles(true));
    report["still_placeholder"] = json!(titles(false));
    report["merged_evidence"] = evidence_of(&merged);
    let replacements: HashMap<String, String> = outcomes
        .iter()
        .filter(|(_, o)| text_of(o, "status") == "written" && !text_of(o, "block").is_empty())
        .map(|(key, o)| (key.clone(), text_of(o, "block")))
        .collect();
    if replacements.is_empty() {
        return Ok(GapRound {
            document: None,
            report,
            research: Some(merged),
            note: None,
        });
    }
    let document = writer.splice_document(&replacements, progress)?;
    Ok(GapRound {
        document: Some(document),
        report,
        research: Some(merged),
        note: Some(merged_note),
    })
}
