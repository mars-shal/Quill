//! Web research for a writing run: a Rust port of `components/researchEngine.py`
//! and the corpus helpers it relies on (`utilis/{passages,coverage,drift,grounding}.py`).
//!
//! [`ResearchEngine::run`] plans (an LLM builds a nested query plan, anchored on
//! an entity a confirming search has verified), crawls (search, relevance
//! filter, fetch, page and PDF text), tops up with dork queries, structural
//! coverage queries, an open-access paper lane and a PDF rescue, then loops
//! Scout (is it enough?) and Oracle (what next?) over the pages, with two
//! bounded rescue rounds for thin research. It returns the payload the pipeline
//! reads: pages, corpus, sources and passages with stable ids, evidence
//! numbers, quality, drift.
//!
//! What is deliberately different from the Python:
//! - Search goes through [`crate::websearch`] (DuckDuckGo, Bing, Wikipedia,
//!   OpenAlex), not SearXNG.
//! - There is no OCR, so a scanned PDF keeps its thin text and reports
//!   `ocr_error: "ocr_unavailable"`.
//! - Embeddings sit behind [`Embed`]. Without one, relevance cannot be measured:
//!   hits are not filtered, `assess` scores zero, coverage reads 0.
//! - The questionnaire is put to an optional answerer ([`ResearchEngine::with_answerer`]);
//!   with none, nobody answers, which is the sidecar's non-interactive path.
//!
//! Everything that touches the network fails soft; only the model calls of the
//! planner, Scout and Oracle can fail a run.

use std::collections::{BTreeSet, HashSet};

use serde_json::{json, Value};
use sqlx::SqlitePool;

use crate::chat::ResolvedProvider;
use crate::embed::Embed;
use crate::error::AppResult;
use crate::verify::py_strip;
use crate::websearch::{Endpoints, Http};

mod assess;
mod coverage;
mod crawl;
mod drift;
mod entity;
mod fetch;
mod grounding;
mod merge;
pub(crate) mod passages;
mod personas;
mod plan;
mod prompts;
mod queries;
mod questions;
mod scan;
pub(crate) mod text;
mod types;

#[cfg(test)]
mod e2e_tests;
#[cfg(test)]
mod lanes_tests;
#[cfg(test)]
mod mock;
#[cfg(test)]
mod parity_engine_tests;
#[cfg(test)]
mod parity_tests;

pub use assess::Assessment;
pub use coverage::{
    coverage, document_frequency, gap_research_enabled, gap_research_pages_budget,
    gap_research_queries_budget, gap_research_rounds, gap_research_sections_budget, missing_terms,
    page_blocks, ranked_missing_terms, MIN_TERM_LEN, UBIQUITY_FRACTION,
};
pub use crawl::{unique_pdf_count, GapRound};
pub use drift::detect_drift;
pub use grounding::{
    corroborate, extract_claims, strip_unverified, verify, Claim, CorpusIndex, Profile,
    GROUNDING_RULES,
};
pub use merge::{
    corpus_from_pages, evidence_of, merge_gap_research, research_note, section_research_needs,
    source_rows,
};
pub use passages::{build_corpus, build_passages, chunk_text, source_id, Passage, Source};
/// `Agent.Oracle`, for the long-form tasks (the plagiarism judge, the critique): the chat
/// pipeline reads the whole decision, not only its next queries.
pub(crate) use personas::oracle;
pub(crate) use types::OracleDecision;
pub use types::{Page, Plan, Scholarly, SearchHit, Strategy};

/// The limits and switches of one engine (the constructor arguments of the Python class).
#[derive(Debug, Clone)]
pub struct ResearchOptions {
    pub max_iterations: usize,
    pub pages_per_query: usize,
    /// A cost bound, not a target: 24 was reached by the first plan on broad
    /// subjects and left no room for one focused round.
    pub max_pages_total: usize,
    pub relevance_threshold: f64,
    pub min_research_quality: f64,
    pub min_hit_relevance: f64,
    pub max_question_rounds: usize,
    /// Google-style dorks: `None` reads `QUILL_DORK` (default on).
    pub dork: Option<bool>,
    /// `None` reads `QUILL_DORK_QUERIES` (default 2).
    pub dork_queries: Option<usize>,
    /// The PDF floor; `None` reads `QUILL_MIN_PDF_SOURCES` (default 6).
    pub min_pdf_sources: Option<usize>,
    /// Point every search provider at `{base}/duckduckgo`, `{base}/bing`,
    /// `{base}/wikipedia` and `{base}/openalex`; `None` uses the real hosts (or
    /// `QUILL_WEBSEARCH_BASE`).
    pub search_base: Option<String>,
}

impl Default for ResearchOptions {
    fn default() -> Self {
        Self {
            max_iterations: 3,
            pages_per_query: 4,
            max_pages_total: 32,
            relevance_threshold: 0.7,
            min_research_quality: 0.35,
            min_hit_relevance: 0.15,
            max_question_rounds: 1,
            dork: None,
            dork_queries: None,
            min_pdf_sources: None,
            search_base: None,
        }
    }
}

impl ResearchOptions {
    /// `_research_effort`: the limits for a model-effort variant. Fast is a
    /// different budget, not just a shorter answer; deep spends more time and
    /// pages; balanced keeps the engine defaults.
    pub fn for_variant(variant: &str) -> Self {
        let defaults = Self::default();
        match py_strip(variant).to_lowercase().as_str() {
            "fast" => Self {
                max_iterations: 1,
                pages_per_query: 2,
                max_pages_total: 8,
                max_question_rounds: 0,
                ..defaults
            },
            "deep" => Self {
                max_iterations: 4,
                pages_per_query: 6,
                max_pages_total: 48,
                max_question_rounds: 1,
                ..defaults
            },
            _ => defaults,
        }
    }
}

/// Extra pages the rescue rounds may add beyond the normal ceiling.
const RESCUE_PAGE_BUDGET: usize = 16;
/// Token-set overlap at which two questions are the same question.
const QUESTION_DUP_THRESHOLD: f64 = 0.6;

// `Sync` as well as `Send`: the engine's async methods hold `&self` across awaits, and a
// future that does is only `Send` (so can be spawned on a multi-threaded runtime) when the
// engine is `Sync`.
type Progress<'a> = &'a mut (dyn FnMut(&str, Value) + Send + Sync + 'a);
type Answerer<'a> = &'a mut (dyn FnMut(&[String]) -> Vec<Option<String>> + Send + Sync + 'a);

/// One research run's state and the methods that advance it.
pub struct ResearchEngine<'a> {
    pub(crate) provider: &'a ResolvedProvider,
    pub(crate) embedder: Option<&'a dyn Embed>,
    progress: Option<Progress<'a>>,
    answerer: Option<Answerer<'a>>,
    pub(crate) store: Option<&'a SqlitePool>,
    pub(crate) fetcher: fetch::Fetcher,
    pub(crate) http: Http,
    search_base: Option<String>,

    pub max_iterations: usize,
    pub pages_per_query: usize,
    pub max_pages_total: usize,
    pub relevance_threshold: f64,
    pub min_research_quality: f64,
    pub min_hit_relevance: f64,
    pub max_question_rounds: usize,
    pub dork: bool,
    pub dork_queries: usize,
    pub min_pdf_sources: usize,
    /// Extra pages the PDF rescue lane may add beyond the normal ceiling.
    pub pdf_rescue_page_budget: usize,
    /// Hits the rescue lane may look at per query: it searches for documents, so
    /// it may look wider than the general lane.
    pub pdf_rescue_hits_per_query: usize,

    /// The crawled pages WITH their text, which the returned payload drops. A gap
    /// round merges into these and re-assesses, and a page without its text
    /// cannot be re-scored.
    pub last_pages: Vec<Page>,
    /// The name the planner anchored on, so later coverage queries use the same entity.
    pub last_entity: String,
    pub last_concept: String,
    /// The anchored queries of the current plan, for the PDF rescue lane.
    pub(crate) plan_queries: Vec<String>,
    /// True while the rescue lane hunts for documents: the crawl then orders its
    /// hits so documents come first.
    pub(crate) document_hunt: bool,
    asked_question_tokens: Vec<BTreeSet<String>>,
    question_rounds: usize,
    last_stage: String,
}

/// An env switch that is on unless it says otherwise.
fn env_flag_on(name: &str) -> bool {
    !matches!(
        std::env::var(name)
            .unwrap_or_else(|_| "1".into())
            .trim()
            .to_lowercase()
            .as_str(),
        "0" | "false" | "no" | "off"
    )
}

fn env_count(name: &str, default: usize) -> usize {
    std::env::var(name)
        .ok()
        .and_then(|raw| raw.trim().parse::<i64>().ok())
        .map_or(default, |n| n.max(0) as usize)
}

impl<'a> ResearchEngine<'a> {
    /// An engine over `provider`; `embedder` measures relevance when there is one.
    pub fn new(
        provider: &'a ResolvedProvider,
        embedder: Option<&'a dyn Embed>,
        options: ResearchOptions,
    ) -> Self {
        Self {
            provider,
            embedder,
            progress: None,
            answerer: None,
            store: None,
            fetcher: fetch::Fetcher::new(),
            http: Http::new(),
            search_base: options.search_base,
            max_iterations: options.max_iterations,
            pages_per_query: options.pages_per_query,
            max_pages_total: options.max_pages_total,
            relevance_threshold: options.relevance_threshold,
            min_research_quality: options.min_research_quality,
            min_hit_relevance: options.min_hit_relevance,
            max_question_rounds: options.max_question_rounds,
            dork: options.dork.unwrap_or_else(|| env_flag_on("QUILL_DORK")),
            dork_queries: options
                .dork_queries
                .unwrap_or_else(|| env_count("QUILL_DORK_QUERIES", 2)),
            min_pdf_sources: options
                .min_pdf_sources
                .unwrap_or_else(|| env_count("QUILL_MIN_PDF_SOURCES", 6)),
            pdf_rescue_page_budget: 12,
            pdf_rescue_hits_per_query: 12,
            last_pages: Vec::new(),
            last_entity: String::new(),
            last_concept: String::new(),
            plan_queries: Vec::new(),
            document_hunt: false,
            asked_question_tokens: Vec::new(),
            question_rounds: 0,
            last_stage: String::new(),
        }
    }

    /// Reports stages (`stage`), entity decisions (`entity`) and drift (`drift`)
    /// as the run goes, as the sidecar's log tap did.
    ///
    /// `stage` carries `{step, source, took}` with the labels "Searching the web"
    /// and "Reading a source", a label repeated only when something else came
    /// between; `entity` carries `{step, detail}`; `drift` carries `{step, signal}`.
    #[must_use]
    pub fn with_progress(mut self, progress: Progress<'a>) -> Self {
        self.progress = Some(progress);
        self
    }

    /// Puts Scout's questions to the reader: one reply per question, `None` for a
    /// skipped one. Without an answerer nobody answers and research drives itself.
    #[must_use]
    pub fn with_answerer(mut self, answerer: Answerer<'a>) -> Self {
        self.answerer = Some(answerer);
        self
    }

    /// Saves each run's payload under its document id and caches resolved
    /// entities, in the tables [`crate::workspace::ensure_schema`] creates.
    #[must_use]
    pub fn with_store(mut self, pool: &'a SqlitePool) -> Self {
        self.store = Some(pool);
        self
    }

    /// Reads scanned PDFs with `ocr`. Without it a PDF whose text layer is thin
    /// keeps that text and the page records `ocr_error: "ocr_unavailable"`.
    #[must_use]
    pub fn with_ocr(mut self, ocr: crate::ocr::PdfOcr) -> Self {
        self.fetcher = self.fetcher.with_ocr(ocr);
        self
    }

    pub(crate) fn emit(&mut self, event: &str, data: Value) {
        if let Some(progress) = self.progress.as_mut() {
            progress(event, data);
        }
    }

    /// A `stage` event, unless the last one said the same.
    pub(crate) fn stage(&mut self, step: &str, source: &str, took: f64) {
        if self.last_stage == step {
            return;
        }
        self.last_stage = step.to_string();
        self.emit(
            "stage",
            json!({"step": step, "source": source, "took": took}),
        );
    }

    pub(crate) fn endpoints(&self) -> Endpoints {
        self.search_base
            .as_deref()
            .map_or_else(Endpoints::configured, Endpoints::under)
    }

    /// `_already_asked`: whether this question, or a reworded twin, has been put
    /// to the reader. Exact-key equality is too brittle; token-set overlap
    /// survives rewording while still separating distinct questions.
    fn already_asked(&self, question: &str) -> bool {
        let tokens = questions::question_tokens(question);
        if tokens.is_empty() {
            return true;
        }
        self.asked_question_tokens.iter().any(|seen| {
            let union = tokens.union(seen).count();
            union > 0
                && tokens.intersection(seen).count() as f64 / union as f64 >= QUESTION_DUP_THRESHOLD
        })
    }

    fn remember_asked(&mut self, question: &str) {
        let tokens = questions::question_tokens(question);
        if !tokens.is_empty() {
            self.asked_question_tokens.push(tokens);
        }
    }

    /// `_ask_user`: the informative answers to the cleaned questions, in order.
    fn ask_user(&mut self, questionnaire: &[String]) -> Vec<(String, String)> {
        let cleaned = questions::clean_questions(questionnaire, 3);
        let Some(answerer) = self.answerer.as_mut() else {
            return Vec::new();
        };
        if cleaned.is_empty() {
            return Vec::new();
        }
        let replies = answerer(&cleaned);
        cleaned
            .into_iter()
            .zip(replies)
            .filter_map(|(question, reply)| {
                let reply = py_strip(&reply?).to_string();
                // "idk" is not an answer: fed into the refined queries it
                // produced garbage follow-ups and a re-ask loop.
                questions::is_informative(&reply).then_some((question, reply))
            })
            .collect()
    }

    /// `run`: research `concept` and return the payload, saving it under
    /// `unique_id` when there is one and a store.
    ///
    /// The payload has `concept`, `plan`, `pages` (without their text, with
    /// `chars`), `summary`, `coverage`, `status`, `answers`, `quality`,
    /// `relevant_pages`, `breadth`, `rescue_rounds`, `low_research`,
    /// `iterations`, `drift`, `corpus` (what the writer receives), `sources`,
    /// `passages` and `evidence`. The pages with their text stay in
    /// [`ResearchEngine::last_pages`].
    pub async fn run(&mut self, concept: &str, unique_id: &str, prompt: &str) -> AppResult<Value> {
        self.last_concept = concept.to_string();
        let plan = self.planner(concept, prompt).await?;
        // The rescue lane asks for documents with the queries that already
        // worked, so it needs the anchored plan, not just the concept sentence.
        self.plan_queries = plan
            .strategies
            .iter()
            .filter(|s| !s.query.is_empty())
            .map(|s| s.query.clone())
            .collect();
        let mut pages = self.crawl_plan(&plan).await;

        // Dork lane: ask for documents rather than pages; a PDF of a report
        // often carries data a web page summarises away.
        if self.dork && pages.len() < self.max_pages_total {
            let dorks = self.dork_queries(&self.plan_queries.clone(), concept);
            if !dorks.is_empty() {
                tracing::info!("dork queries: {}", dorks.join(" | "));
                let remaining = self.max_pages_total.saturating_sub(pages.len());
                let cap = (self.dork_queries * self.pages_per_query).min(remaining);
                let mut seen = url_set(&pages);
                pages.extend(self.crawl_within(&dorks, &mut seen, cap).await);
            }
        }

        // The model's plan is the main map, but a four-strategy plan often
        // returns four versions of the opening question. Fill the structural
        // gaps deterministically before asking Scout whether research is done.
        let gaps = queries::coverage_queries(concept, &pages, prompt, &self.last_entity, 3);
        if !gaps.is_empty() && pages.len() < self.max_pages_total {
            tracing::info!("coverage queries: {}", gaps.join(" | "));
            let remaining = self.max_pages_total.saturating_sub(pages.len());
            let mut seen = url_set(&pages);
            pages.extend(self.crawl_within(&gaps, &mut seen, remaining).await);
        }
        // Best-effort, but bounded: "at least six PDFs on the topic" is a target
        // rather than a hope.
        pages = self.ensure_pdf_sources(pages, concept).await;

        let (mut status, mut summary, mut coverage_value) =
            ("continue".to_string(), String::new(), 0.0);
        let mut used_iterations = 0;
        for i in 0..self.max_iterations {
            used_iterations = i + 1;
            let verdict = self.validate(concept, &pages).await?;
            (status, summary, coverage_value) = (verdict.status, verdict.summary, verdict.coverage);
            if status == "done" {
                break;
            }
            let next_queries = if status == "needs_user_input" {
                let asked = questions::clean_questions(&verdict.questionnaire, 3);
                // Never re-ask: Scout regenerates near-identical questions on
                // every pass, so filter against everything already put to the reader.
                let novel: Vec<String> = asked
                    .iter()
                    .filter(|q| !self.already_asked(q))
                    .cloned()
                    .collect();
                for question in &asked {
                    self.remember_asked(question);
                }
                let rounds_left = self.max_question_rounds as i64 - self.question_rounds as i64;
                let answers = if novel.is_empty() {
                    tracing::info!("questionnaire: nothing new; driving research forward instead");
                    Vec::new()
                } else if rounds_left <= 0 {
                    tracing::info!(
                        "questionnaire: round limit {} reached",
                        self.max_question_rounds
                    );
                    Vec::new()
                } else {
                    self.question_rounds += 1;
                    self.ask_user(&novel)
                };
                if answers.is_empty() {
                    // Nobody answered: drive research forward instead of re-asking.
                    self.think(concept, &pages, "").await?
                } else {
                    self.refined_queries(concept, &answers).await?
                }
            } else {
                self.think(concept, &pages, "").await?
            };
            if next_queries.is_empty() {
                break;
            }
            pages.extend(self.crawl_queries(&next_queries, &mut HashSet::new()).await);
        }

        let mut assessment = self.assess(concept, &pages);
        let mut low_research = assessment.needs_rescue(self.min_research_quality);
        // Two bounded rescue rounds. The first reformulates with the model; the
        // second fills the remaining structural facets without an LLM call. A
        // full page list is no reason to skip: the pages already held may be the
        // wrong ones, and the cap is a cost bound, not a quota.
        let mut rescue_rounds = 0;
        while low_research && rescue_rounds < 2 {
            rescue_rounds += 1;
            let mut seen = url_set(&pages);
            let mut queries: Vec<String> = Vec::new();
            if rescue_rounds == 1 {
                let before = detect_drift(
                    concept,
                    prompt,
                    &corpus_from_pages(&pages),
                    Some(&page_values(&pages)),
                );
                let mut instruction = "The research gathered so far is off-topic or too thin. Propose different search phrasings, using the subject's own terminology rather than words from the original request.".to_string();
                if before["drift_detected"] == json!(true) {
                    instruction.push_str(&format!(
                        " The current corpus drifts: {}. Re-anchor every query on the requested subject and period; do not search for the alien entities or the recent-news window.",
                        before["summary"].as_str().unwrap_or_default()
                    ));
                }
                queries = self
                    .think(concept, &pages, &instruction)
                    .await?
                    .into_iter()
                    .filter(|q| !q.trim().is_empty())
                    .take(4)
                    .collect();
            }
            if queries.is_empty() {
                queries = queries::coverage_queries(concept, &pages, prompt, &self.last_entity, 3);
            }
            if queries.is_empty() {
                break;
            }
            let remaining = (self.max_pages_total + RESCUE_PAGE_BUDGET).saturating_sub(pages.len());
            pages.extend(self.crawl_within(&queries, &mut seen, remaining).await);
            assessment = self.assess(concept, &pages);
            low_research = assessment.needs_rescue(self.min_research_quality);
        }
        // Gap and rescue rounds can add web pages without adding PDFs; top up
        // once more and re-assess against the final page set.
        pages = self.ensure_pdf_sources(pages, concept).await;
        assessment = self.assess(concept, &pages);
        low_research = assessment.needs_rescue(self.min_research_quality);
        if low_research {
            tracing::warn!(
                "research gate: quality={} relevant_pages={} after rescue round for {:?}; writer will emit placeholders for unsupported sections",
                assessment.quality,
                assessment.relevant_pages,
                text::head(concept, 80)
            );
        }

        let corpus_text = corpus_from_pages(&pages);
        // Additive to the gate above, never a replacement: `assess` cannot see
        // that a corpus is about the wrong decade.
        let drift = detect_drift(concept, prompt, &corpus_text, Some(&page_values(&pages)));
        if drift["drift_detected"] == json!(true) {
            let signal = drift["signal"].as_str().unwrap_or_default().to_string();
            tracing::warn!(
                "research gate: DRIFT ({signal}) for {:?}; the corpus may describe a different subject or period than the request. {}",
                text::head(concept, 80),
                drift["summary"].as_str().unwrap_or_default()
            );
            self.emit(
                "drift",
                json!({"step": format!("Research drift: {signal}"), "signal": signal}),
            );
        }

        let (source_rows, passage_rows) = source_rows(&pages);
        let evidence = json!({
            "pdf_sources": crawl::unique_pdf_count(&pages),
            "pdf_pages": pages.iter().filter(|p| p.is_pdf).count(),
            "source_count": source_rows.len(),
            "passage_count": passage_rows.len(),
            "min_pdf_sources": self.min_pdf_sources,
        });
        let payload = json!({
            "concept": concept,
            "plan": plan.to_value(),
            "pages": pages.iter().map(Page::summary_row).collect::<Vec<_>>(),
            "summary": summary,
            "coverage": text::round3(coverage_value),
            "status": status,
            // Answers are consumed by the refined queries; none outlive a pass.
            "answers": {},
            "quality": assessment.quality,
            "relevant_pages": assessment.relevant_pages,
            "breadth": assessment.breadth,
            "rescue_rounds": rescue_rounds,
            "low_research": low_research,
            "iterations": used_iterations,
            "drift": drift,
            "corpus": corpus_text,
            "sources": source_rows,
            "passages": passage_rows,
            "evidence": evidence,
        });
        self.last_pages = pages;
        if let (Some(pool), false) = (self.store, unique_id.is_empty()) {
            crate::workspace::save_research(pool, unique_id, &payload).await?;
        }
        Ok(payload)
    }
}

fn url_set(pages: &[Page]) -> HashSet<String> {
    pages
        .iter()
        .filter(|p| !p.url.is_empty())
        .map(|p| p.url.clone())
        .collect()
}

fn page_values(pages: &[Page]) -> Vec<Value> {
    pages.iter().map(Page::to_value).collect()
}
