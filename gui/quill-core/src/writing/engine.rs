//! `WritingEngine`: the planner, the section-by-section writer with its running digest and
//! word budget, the gap pass and the dedup pass (`components/writingEngine.py`).
//!
//! The writer is deliberately incremental. Each section is generated with a digest of what the
//! earlier sections already said, a hard word budget and a ban on meta-commentary, because long
//! circular drafts come from generating every section in isolation.
//!
//! The section itself (the gates, the verified write, the prompt) is in `section.rs`; the
//! research shown to the model is in `context.rs`.

use std::collections::{HashMap, HashSet};
use std::time::Instant;

use serde_json::{json, Map, Value};

use super::control::Control;
use super::model::{Model, TOKEN_SAVING_MAX_TOKENS};
use super::plan::{outline, plan_from_reply, planning_prompt, Node};
use super::text::{digest, drop_repeated_sentences, heading_prefix, normalise, strip_meta};
use super::{num_float, num_int, WritingError, WritingResult};
use crate::chat::ResolvedProvider;
use crate::embed::{embed_one, similarity, Embed};
use crate::error::AppError;
use crate::verify::{py_strip, words};

/// Where the engine reports the stages it passes through: the same `stage`, `grounding`,
/// `section` and `write_gate` events the sidecar's chat stream carried, as `(event, payload)`.
pub type Progress<'p> = &'p mut (dyn FnMut(&str, Value) + Send);

/// A live draft sink: called with the document so far after each written section.
pub type OnDraft<'p> = Option<&'p mut (dyn FnMut(&str) + Send)>;

/// The knobs of `WritingEngine.__init__`.
#[derive(Debug, Clone)]
pub struct EngineConfig {
    pub words_per_section: usize,
    pub max_words_per_section: usize,
    pub dedup_threshold: f64,
    /// The prose rules of a section; for a long-form run it carries the document type's
    /// structure, the natural-voice rules and the writing profile.
    pub style: String,
    /// What the plan has to satisfy: the document type's structure only, apart from `style`.
    pub plan_requirements: String,
    /// A token-saving run caps every answer at 900 tokens.
    pub token_saving: bool,
    /// The per-section corpus relevance floor; `None` reads `QUILL_MIN_SECTION_SUPPORT`
    /// (default 0.4).
    pub min_section_support: Option<f64>,
}

impl Default for EngineConfig {
    fn default() -> Self {
        EngineConfig {
            words_per_section: 220,
            max_words_per_section: 320,
            dedup_threshold: 0.94,
            style: String::new(),
            plan_requirements: String::new(),
            token_saving: false,
            min_section_support: None,
        }
    }
}

/// Whether a section was written or replaced by a placeholder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Written,
    Placeholder,
}

impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Status::Written => "written",
            Status::Placeholder => "placeholder",
        }
    }
}

/// What happened to one section: the record the gap loop needs.
#[derive(Debug, Clone, PartialEq)]
pub struct Outcome {
    pub level: usize,
    pub title: String,
    pub claim: String,
    pub status: Status,
    /// The generated prose alone; empty for a placeholder.
    pub body: String,
    pub reason: String,
    pub heading: String,
    /// The heading plus the body or the placeholder, as it sits in the document.
    pub block: String,
}

impl Outcome {
    /// The dict `_render_section` builds.
    pub fn to_value(&self) -> Value {
        json!({
            "level": self.level,
            "title": self.title,
            "claim": self.claim,
            "status": self.status.as_str(),
            "body": self.body,
            "reason": self.reason,
            "heading": self.heading,
            "block": self.block,
        })
    }
}

/// `MIN_CORPUS_CHARS`, the smallest corpus a section may be written from.
pub const MIN_CORPUS_CHARS: i64 = 800;
/// `MIN_RELEVANT_PAGES`.
pub const MIN_RELEVANT_PAGES: i64 = 1;
/// `MIN_RESEARCH_QUALITY`.
pub const MIN_RESEARCH_QUALITY: f64 = 0.35;
/// `SECTION_RETRIES`: extra attempts at a section the coherence check rejects.
pub const SECTION_RETRIES: usize = 2;
/// `RETRY_TEMPERATURES`: the temperature of the first and the later retries.
pub const RETRY_TEMPERATURES: [f32; 2] = [0.5, 0.85];
/// `MAX_RUN_RETRIES`: retries one run may spend across all its sections.
pub const MAX_RUN_RETRIES: usize = 12;

/// `QUILL_MIN_SECTION_SUPPORT`: the per-section corpus relevance floor (default 0.4).
fn min_section_support() -> f64 {
    std::env::var("QUILL_MIN_SECTION_SUPPORT")
        .ok()
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(0.4)
}

/// One writing run's engine. Build one per run: the passage caches and the retry budget
/// belong to it.
pub struct WritingEngine<'a> {
    pub(super) model: Model<'a>,
    pub(super) embedder: &'a dyn Embed,
    pub(super) config: EngineConfig,
    pub(super) min_section_support: f64,
    /// Retries spent so far this pass (`run_retries`).
    pub run_retries: usize,
    pub(super) last_gate: Value,
    pub(super) last_sections: Vec<Outcome>,
    pub(super) context_cache: HashMap<String, (Vec<String>, Vec<Vec<f32>>)>,
    pub(super) passages: Vec<Value>,
    pub(super) passage_vectors: HashMap<String, Vec<f32>>,
    /// The numbered source list the body cites as `[n]`; empty when the genre takes no
    /// reference section.
    pub citations: String,
    last_stage: String,
}

impl<'a> WritingEngine<'a> {
    pub fn new(
        provider: &'a ResolvedProvider,
        control: &'a Control,
        embedder: &'a dyn Embed,
        config: EngineConfig,
    ) -> Self {
        let max_tokens = config.token_saving.then_some(TOKEN_SAVING_MAX_TOKENS);
        let floor = config
            .min_section_support
            .unwrap_or_else(min_section_support);
        WritingEngine {
            model: Model {
                provider,
                control,
                max_tokens,
            },
            embedder,
            config,
            min_section_support: floor,
            run_retries: 0,
            last_gate: json!({}),
            last_sections: Vec::new(),
            context_cache: HashMap::new(),
            passages: Vec::new(),
            passage_vectors: HashMap::new(),
            citations: String::new(),
            last_stage: String::new(),
        }
    }

    /// `last_gate`: the evidence numbers and the written, placeholder and retried counts of the
    /// last pass, as the callers read them.
    pub fn last_gate(&self) -> &Value {
        &self.last_gate
    }

    /// Replaces the gate record (the caller adds its structure verdicts to it).
    pub fn set_last_gate(&mut self, gate: Value) {
        self.last_gate = gate;
    }

    /// `last_sections`: what happened to each section of the last pass.
    pub fn last_sections(&self) -> &[Outcome] {
        &self.last_sections
    }

    /// What `_close_research_gaps` does after `rewrite_sections`: each section of the last pass
    /// that the rewrite handled takes the rewrite's outcome, so a second gap round targets the
    /// sections that are still placeholders and not the ones that just succeeded.
    pub fn record_rewrites(&mut self, rewritten: &Value) {
        let Some(outcomes) = rewritten.get("outcomes").and_then(Value::as_object) else {
            return;
        };
        for section in &mut self.last_sections {
            let key = normalise(if section.title.is_empty() {
                &section.claim
            } else {
                &section.title
            });
            let Some(outcome) = outcomes.get(&key) else {
                continue;
            };
            let text = |name: &str| crate::prose::py_str_or_empty(outcome.get(name));
            *section = Outcome {
                level: usize::try_from(num_int(outcome.get("level")))
                    .ok()
                    .filter(|l| *l > 0)
                    .unwrap_or(section.level),
                title: text("title"),
                claim: text("claim"),
                status: if text("status") == "written" {
                    Status::Written
                } else {
                    Status::Placeholder
                },
                body: text("body"),
                reason: text("reason"),
                heading: text("heading"),
                block: text("block"),
            };
        }
    }

    /// A `stage` event, once per consecutive label: a retry re-enters the same call and must
    /// not list it twice.
    pub(super) fn stage(
        &mut self,
        progress: Progress<'_>,
        step: &str,
        source: &str,
        since: Instant,
    ) {
        if step == self.last_stage {
            return;
        }
        self.last_stage = step.to_string();
        let took = (since.elapsed().as_secs_f64() * 1000.0).round() / 1000.0;
        progress(
            "stage",
            json!({ "step": step, "source": source, "took": took }),
        );
    }

    /// The `stage` event of a log line, whose took is zero.
    pub(super) fn log_stage(&mut self, progress: Progress<'_>, step: &str, source: &str) {
        if step == self.last_stage {
            return;
        }
        self.last_stage = step.to_string();
        progress(
            "stage",
            json!({ "step": step, "source": source, "took": 0.0 }),
        );
    }

    /// `_emit_evidence`: a structured verdict as an event carrying a readable `step`, its
    /// fields, and the same fields again under `data`.
    pub(super) fn evidence(progress: Progress<'_>, event: &str, step: &str, payload: Value) {
        let mut out = match payload.clone() {
            Value::Object(map) => map,
            _ => Map::new(),
        };
        out.insert("step".into(), json!(step));
        out.insert("data".into(), payload);
        progress(event, Value::Object(out));
    }

    /// `WritingEngine.planner`: asks the model for a plan of the research topic.
    pub async fn planner(
        &mut self,
        research_prompt: &str,
        progress: Progress<'_>,
    ) -> WritingResult<Value> {
        let started = Instant::now();
        let prompt = planning_prompt(research_prompt, &self.config.plan_requirements);
        let reply = self.model.atlas(&prompt).await?;
        let plan = plan_from_reply(&reply);
        self.stage(
            progress,
            "Planning the document",
            "WritingEngine.planner",
            started,
        );
        Ok(plan)
    }

    /// `WritingEngine.writer`: writes the plan section by section and returns the document.
    ///
    /// `sections` is the plan, `context` the concept followed by `"\n\nRESEARCH:\n"` and the
    /// corpus, `evidence` the numbers the write gate reads (`corpus_chars`, `relevant_pages`,
    /// `quality`, ...), and `passages` the research passages the prompt ranks. Before each
    /// section the run's [`Control`] is checked, and a section that fails is retried when the
    /// reader resumes it.
    pub async fn writer(
        &mut self,
        sections: &Value,
        context: &str,
        research_note: &str,
        evidence: &Value,
        mut on_draft: OnDraft<'_>,
        passages: &[Value],
        progress: Progress<'_>,
    ) -> WritingResult<String> {
        let started = Instant::now();
        self.passages = passages.to_vec();
        let corpus_chars = num_int(evidence.get("corpus_chars"));
        let relevant_pages = num_int(evidence.get("relevant_pages"));
        let quality = num_float(evidence.get("quality"));

        let lead = py_strip(context.split("\n\nRESEARCH:").next().unwrap_or(""));
        let topic = if !lead.is_empty() && !lead.contains('\n') {
            lead
        } else {
            ""
        };
        let outline_started = Instant::now();
        let nodes = outline(sections, topic);
        self.stage(
            progress,
            "Planning the sections",
            "WritingEngine._outline",
            outline_started,
        );

        let control = self.model.control.clone();
        let mut blocks: Vec<String> = Vec::new();
        let mut digests: Vec<String> = Vec::new();
        let mut seen_claims: HashSet<String> = HashSet::new();
        self.run_retries = 0;
        let (mut written, mut placeholders) = (0usize, 0usize);
        let mut outcomes: Vec<Outcome> = Vec::new();

        let total = nodes.len();
        for (position, node) in nodes.iter().enumerate() {
            let index = position + 1;
            let key = normalise(if node.title.is_empty() {
                &node.claim
            } else {
                &node.title
            });
            if !key.is_empty() && !seen_claims.insert(key) {
                continue;
            }

            let mut progress_info = Map::new();
            progress_info.insert(
                "section".into(),
                json!(if node.title.is_empty() {
                    &node.claim
                } else {
                    &node.title
                }),
            );
            progress_info.insert("index".into(), json!(index));
            progress_info.insert("total".into(), json!(total));
            progress_info.insert("completed".into(), json!(written + placeholders));
            progress_info.insert("written".into(), json!(written));
            control.set_progress(progress_info);
            control.checkpoint().await?;

            // Retry the same section after a failure without unwinding the loop: the blocks
            // and digests so far stay in place, so pressing play continues from this section.
            let (block, body, outcome) = loop {
                let attempt = self
                    .render_section(
                        node,
                        context,
                        &digests,
                        research_note,
                        evidence,
                        (corpus_chars, relevant_pages, quality),
                        progress,
                    )
                    .await;
                match attempt {
                    Ok(rendered) => break rendered,
                    Err(WritingError::Failed(error)) if !control.is_unattended() => {
                        tracing::warn!(
                            "write interrupted at section {index}/{total} ({}): {error}; holding for resume",
                            if node.title.is_empty() { &node.claim } else { &node.title },
                        );
                        control
                            .interrupt(&super::model::error_text(&error), "write", None)
                            .await?;
                    }
                    Err(other) => return Err(other),
                }
            };

            blocks.push(block);
            // A live draft is the sections written so far, in document order.
            if outcome.status == Status::Written {
                if let Some(sink) = on_draft.as_deref_mut() {
                    sink(&join_blocks(&blocks));
                }
                digests.push(digest(&node.title, &node.claim, &body));
                written += 1;
            } else {
                placeholders += 1;
            }
            outcomes.push(outcome);
        }

        self.last_sections = outcomes;
        let mut gate: Map<String, Value> = match evidence {
            Value::Object(map) => map.clone(),
            _ => Map::new(),
        };
        gate.insert("corpus_chars".into(), json!(corpus_chars));
        gate.insert("relevant_pages".into(), json!(relevant_pages));
        gate.insert("quality".into(), json!(quality));
        gate.insert("written".into(), json!(written));
        gate.insert("placeholder".into(), json!(placeholders));
        gate.insert("retried".into(), json!(0));
        self.last_gate = Value::Object(gate);
        Self::evidence(
            progress,
            "write_gate",
            "Checked the draft for placeholders",
            json!({ "written": written, "placeholder": placeholders }),
        );

        let document = if written == 0 && placeholders > 0 {
            run_failure_stub(&nodes, corpus_chars, relevant_pages, quality)
        } else {
            self.dedupe(&join_blocks(&blocks), progress)?
        };
        self.stage(
            progress,
            "Drafting the document",
            "WritingEngine.writer",
            started,
        );
        Ok(document)
    }

    /// `WritingEngine.rewrite_sections`: re-renders only `targets` (`{"title", "claim"}` pairs,
    /// normally the sections that came back as placeholders) against an updated corpus.
    ///
    /// Returns `{"outcomes": {normalised title: outcome}, "written": n, "placeholder": n}`; the
    /// caller decides which outcomes to splice, so a section that still cannot be written keeps
    /// its first-pass block. The digests of the sections that already succeeded are replayed
    /// into the prompt so a re-written section repeats none of them.
    pub async fn rewrite_sections(
        &mut self,
        context: &str,
        targets: &[Value],
        research_note: &str,
        evidence: &Value,
        progress: Progress<'_>,
    ) -> WritingResult<Value> {
        let corpus_chars = num_int(evidence.get("corpus_chars"));
        let relevant_pages = num_int(evidence.get("relevant_pages"));
        let quality = num_float(evidence.get("quality"));
        let digests: Vec<String> = self
            .last_sections
            .iter()
            .filter(|s| s.status == Status::Written && !s.body.is_empty())
            .map(|s| digest(&s.title, &s.claim, &s.body))
            .collect();
        // A fresh retry allowance: the first pass spent its own.
        self.run_retries = 0;
        let control = self.model.control.clone();
        let mut outcomes: Vec<(String, Outcome)> = Vec::new();
        for (position, target) in targets.iter().enumerate() {
            let index = position + 1;
            let title = crate::prose::py_str_or_empty(target.get("title"));
            let claim = crate::prose::py_str_or_empty(target.get("claim"));
            let level = usize::try_from(num_int(target.get("level")))
                .ok()
                .filter(|l| *l > 0)
                .unwrap_or(1);
            let mut info = Map::new();
            info.insert(
                "section".into(),
                json!(if title.is_empty() { &claim } else { &title }),
            );
            info.insert("index".into(), json!(index));
            info.insert("total".into(), json!(targets.len()));
            info.insert("completed".into(), json!(outcomes.len()));
            info.insert(
                "written".into(),
                json!(outcomes
                    .iter()
                    .filter(|(_, o)| o.status == Status::Written)
                    .count()),
            );
            control.set_progress(info);
            control.checkpoint().await?;
            let node = Node {
                level,
                title,
                claim,
            };
            let outcome = loop {
                let attempt = self
                    .render_section(
                        &node,
                        context,
                        &digests,
                        research_note,
                        evidence,
                        (corpus_chars, relevant_pages, quality),
                        progress,
                    )
                    .await;
                match attempt {
                    Ok((_, _, outcome)) => break outcome,
                    Err(WritingError::Failed(error)) if !control.is_unattended() => {
                        control
                            .interrupt(&super::model::error_text(&error), "write", None)
                            .await?;
                    }
                    Err(other) => return Err(other),
                }
            };
            let key = normalise(if outcome.title.is_empty() {
                &outcome.claim
            } else {
                &outcome.title
            });
            if !key.is_empty() {
                outcomes.retain(|(k, _)| *k != key);
                outcomes.push((key, outcome));
            }
        }
        let count = |status: Status| outcomes.iter().filter(|(_, o)| o.status == status).count();
        Ok(json!({
            "outcomes": outcomes
                .iter()
                .map(|(key, outcome)| (key.clone(), outcome.to_value()))
                .collect::<Map<String, Value>>(),
            "written": count(Status::Written),
            "placeholder": count(Status::Placeholder),
        }))
    }

    /// `WritingEngine.splice_document`: the document with `replacements` (block text by
    /// normalised title) substituted. Every other section keeps its first-pass block, and the
    /// result goes through the same `dedupe` as a normal run.
    pub fn splice_document(
        &mut self,
        replacements: &HashMap<String, String>,
        progress: Progress<'_>,
    ) -> WritingResult<String> {
        let blocks: Vec<String> = self
            .last_sections
            .iter()
            .filter_map(|section| {
                let key = normalise(if section.title.is_empty() {
                    &section.claim
                } else {
                    &section.title
                });
                let block = replacements
                    .get(&key)
                    .filter(|b| !b.is_empty())
                    .unwrap_or(&section.block);
                (!block.is_empty()).then(|| block.clone())
            })
            .collect();
        self.dedupe(&blocks.join("\n\n"), progress)
    }

    /// `WritingEngine.dedupe`: strips meta-padding, then drops repeated headings, sentences
    /// and paragraphs.
    ///
    /// Paragraph-level semantic dedupe is deliberately conservative: in a document about one
    /// topic, distinct paragraphs routinely score above 0.9 against each other, so an
    /// aggressive threshold deletes real content. Near-verbatim repetition still scores high
    /// enough to be removed.
    pub fn dedupe(&mut self, document: &str, progress: Progress<'_>) -> WritingResult<String> {
        let started = Instant::now();
        let mut kept: Vec<String> = Vec::new();
        let mut kept_vectors: Vec<Vec<f32>> = Vec::new();
        let mut seen_headings: HashSet<String> = HashSet::new();
        let mut seen_sentences: HashSet<String> = HashSet::new();

        let blocks = document
            .split("\n\n")
            .map(|b| py_strip(b).to_string())
            .filter(|b| !b.is_empty());
        for block in blocks {
            if let Some(prefix) = heading_prefix(&block) {
                let key = normalise(py_strip(&block[prefix..]));
                if !seen_headings.insert(key) {
                    continue;
                }
                kept.push(block);
                continue;
            }
            // Placeholders are intentionally identical across sections, so both dedup passes
            // would erase them and leave bare headings.
            if block.contains("INSUFFICIENT EVIDENCE") {
                kept.push(block);
                continue;
            }
            let block = strip_meta(&block);
            let block = drop_repeated_sentences(&block, &mut seen_sentences);
            if py_strip(&block).is_empty() {
                continue;
            }
            if words(&block).count() >= 8 {
                let vector = embed_one(self.embedder, &block).map_err(|e| {
                    WritingError::Failed(AppError::Other(format!("embedding failed: {e}")))
                })?;
                let threshold = self.config.dedup_threshold;
                if kept_vectors
                    .iter()
                    .any(|other| f64::from(similarity(&vector, other)) >= threshold)
                {
                    continue;
                }
                kept_vectors.push(vector);
            }
            kept.push(block);
        }
        let document = kept.join("\n\n");
        self.stage(
            progress,
            "Tidying up the draft",
            "WritingEngine.dedupe",
            started,
        );
        Ok(document)
    }
}

/// The sections written so far, in document order, as one document.
fn join_blocks(blocks: &[String]) -> String {
    blocks
        .iter()
        .filter(|b| !py_strip(b).is_empty())
        .cloned()
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// `WritingEngine._run_failure_stub`: a total evidence failure, as a labelled stub rather than
/// a silent exit.
pub fn run_failure_stub(
    nodes: &[Node],
    corpus_chars: i64,
    relevant_pages: i64,
    quality: f64,
) -> String {
    let mut lines = vec![
        "# Generation Halted — Insufficient Research Evidence".to_string(),
        String::new(),
        "> **⚠ THIS RUN PRODUCED NO CONTENT.** No section could be written because the research corpus did not meet the minimum evidence requirements. The outline below is what *would* have been written.".to_string(),
        String::new(),
        format!("- Corpus size: **{corpus_chars} chars** (minimum {MIN_CORPUS_CHARS})"),
        format!("- Relevant pages: **{relevant_pages}** (minimum {MIN_RELEVANT_PAGES})"),
        format!(
            "- Research quality: **{quality:.3}** (minimum {})",
            crate::prose::py_float(MIN_RESEARCH_QUALITY)
        ),
        String::new(),
        "## Skipped outline".to_string(),
    ];
    for node in nodes {
        if !node.title.is_empty() {
            lines.push(format!(
                "{} {}",
                "#".repeat((node.level + 1).min(6)),
                node.title
            ));
        }
        // A claim that starts with "Write ..." is the plan's instruction to the writer, not a
        // description of the section.
        if !node.claim.is_empty() && !node.claim.to_lowercase().starts_with("write ") {
            lines.push(format!("*{}*", node.claim));
        }
    }
    lines.join("\n")
}
