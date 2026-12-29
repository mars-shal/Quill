//! `components/conceptEngine.py`: distil a document tree into one master concept.
//!
//! Embed first, ask the model second. One Sage call distils the reader's request
//! into the seed concept; every section's own prose is embedded and scored
//! against it; only the best few sections above the relevance floor pay for a
//! Sage call of their own; the concepts that survive are folded into the seed in
//! batches of [`MERGE_FANIN`] by the MergeConcepts persona.
//!
//! The model calls are `Agent.Sage` and `Agent.MergeConcepts` of
//! `utilis/model.py`, on the provider's thinking model, with the persona prompts
//! word for word. Replies are read with [`parse_object`], so a fenced or
//! trailing-comma reply that the Python read as plain text is read as the JSON it
//! is.

use std::collections::HashSet;

use serde_json::{json, Map, Value};
use sqlx::SqlitePool;

use crate::assist::parse_object;
use crate::chat::ResolvedProvider;
use crate::embed::{embed_one, similarity, Embed};
use crate::error::{AppError, AppResult};
use crate::llm::{complete, Call};
use crate::research::text::{head, re};
use crate::verify::py_strip;
use crate::workspace;

/// Similarity at or above which a section counts as covered (`_SIM_THRESHOLD`).
pub const SIM_THRESHOLD: f64 = 0.85;
/// Cosine floor (0..1 scale) a section's prose must reach to be relevant.
pub const RELEVANCE_FLOOR: f64 = 0.60;
/// Ranking cap, not a relevance bar: binds only on large documents.
pub const RANK_TOP_K: usize = 80;
/// How many selected sections receive an LLM concept extraction.
pub const CONCEPT_TOP_N: usize = 30;
/// Survey mode refuses to start above this section count without a force flag.
pub const SURVEY_SECTION_LIMIT: usize = 200;
/// Concepts folded per merge call.
pub const MERGE_FANIN: usize = 8;
const MAX_SECTION_CHARS: usize = 6000;

/// The record kind the master concept is kept under (`concept:{id}`).
const RECORD_KIND: &str = "concept";

/// `Agent.Sage`'s system prompt, indentation included.
const SAGE_SYSTEM: &str = r#"You are a concept-understanding agent.

        You are given a primary prompt, and optionally a second prompt to compare it against.
        If only one prompt is given, extract and explain its core concept clearly.
        If a second prompt is given, find the conceptual connection between the two prompts
        and merge them into a single unified concept that bridges both.

        Respond with valid JSON only, no other text, in this exact shape:
        {"concept": "<UNIFIED OR EXTRACTED CONCEPT>", "confidence": <float between 0 and 1>}
        "#;

/// `Agent.MergeConcepts`'s system prompt.
const MERGE_SYSTEM: &str = r#"You are a concept-merging agent.

The master concept is the topic the user actually asked for and is the anchor.
Fold the supporting concepts below into the master. Keep the master topic as
the result. Use a supporting concept only for detail that is relevant to the
master; if a concept is about a different subject, ignore it.

Respond with valid JSON only, no other text, in this exact shape:
{"concept": "<MERGED CONCEPT>", "confidence": <float between 0 and 1>}
"#;

/// What a Sage reply that is only the schema's own label looks like once
/// normalised (`_CONCEPT_PLACEHOLDERS`).
const PLACEHOLDERS: [&str; 15] = [
    "unifiedorextractedconcept",
    "extractedconcept",
    "unifiedconcept",
    "mergedconcept",
    "concept",
    "theconcept",
    "coreconcept",
    "primaryconcept",
    "conceptname",
    "na",
    "none",
    "null",
    "unknown",
    "tbd",
    "todo",
];

/// `concept_mode`: how many sections get their own Sage call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ConceptMode {
    /// The best [`CONCEPT_TOP_N`] relevant sections.
    #[default]
    Reference,
    /// Every relevant section.
    Survey,
}

impl ConceptMode {
    /// The two modes the engine knows; anything else is reference.
    pub fn parse(mode: &str) -> Self {
        if mode.trim().eq_ignore_ascii_case("survey") {
            Self::Survey
        } else {
            Self::Reference
        }
    }
}

/// One flattened section of the tree: `(path, no, title, text)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlatSection {
    pub path: String,
    pub no: String,
    pub title: String,
    pub text: String,
}

/// One analysed section: the row `ConceptEngine.analyze` returns.
#[derive(Debug, Clone, PartialEq)]
pub struct Section {
    pub path: String,
    pub no: String,
    pub title: String,
    pub concept: String,
    pub confidence: f64,
    pub covered: bool,
    pub seed_similarity: Option<f64>,
    pub extracted: bool,
    pub text_chars: usize,
}

impl Section {
    pub fn to_value(&self) -> Value {
        json!({
            "path": self.path,
            "no": self.no,
            "title": self.title,
            "concept": self.concept,
            "confidence": self.confidence,
            "covered": self.covered,
            "seed_similarity": self.seed_similarity,
            "extracted": self.extracted,
            "text_chars": self.text_chars,
        })
    }

    fn similarity_or_zero(&self) -> f64 {
        self.seed_similarity.unwrap_or(0.0)
    }
}

/// What [`ConceptEngine::analyze`] returns: the sections and the seed they were scored against.
#[derive(Debug, Clone, PartialEq)]
pub struct Analysis {
    pub sections: Vec<Section>,
    pub seed_concept: String,
    pub seed_confidence: f64,
}

/// What [`ConceptEngine::synthesize`] returns.
#[derive(Debug, Clone, PartialEq)]
pub struct Synthesis {
    pub concept: String,
    pub unique_concepts: Vec<String>,
    pub confidence: f64,
    pub covered_sections: usize,
    pub off_topic_sections: usize,
    pub merged_concepts: usize,
    pub merge_calls: usize,
}

/// `SageConcept`: a concept and how sure the model was.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Sage {
    pub concept: String,
    pub confidence: f64,
}

/// Python's `str(value)` for the JSON values a reply can carry.
fn py_str(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        other => other.to_string(),
    }
}

/// `SageConcept._coerce_concept`: a null is empty, a wrapped answer is unwrapped.
fn coerce_concept(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => String::new(),
        Some(Value::Object(map)) => ["concept", "name", "title", "summary", "description", "text"]
            .iter()
            .find_map(|key| {
                map.get(*key)
                    .and_then(Value::as_str)
                    .filter(|nested| !py_strip(nested).is_empty())
            })
            .unwrap_or_default()
            .to_string(),
        Some(other) => py_str(other),
    }
}

/// `SageConcept._coerce_confidence`: a missing or unreadable score is 0.5, the rest is clamped.
fn coerce_confidence(value: Option<&Value>) -> f64 {
    let score = match value {
        Some(Value::Number(n)) => n.as_f64(),
        Some(Value::String(text)) => py_strip(text).parse::<f64>().ok(),
        Some(Value::Bool(flag)) => Some(f64::from(u8::from(*flag))),
        _ => None,
    };
    match score {
        None => 0.5,
        Some(score) if score.is_nan() => 0.0,
        Some(score) => score.clamp(0.0, 1.0),
    }
}

/// `_is_concept_placeholder`: empty, `<...>`, or a schema label.
pub(crate) fn is_concept_placeholder(value: &str) -> bool {
    let text = py_strip(value);
    if text.is_empty() || (text.starts_with('<') && text.ends_with('>')) {
        return true;
    }
    let normalized: String = re!(r"[^a-z0-9]+")
        .replace_all(&text.to_lowercase(), "")
        .into_owned();
    PLACEHOLDERS.contains(&normalized.as_str())
}

/// `_sage_concept`: a Sage reply, with a schema echo replaced by `fallback`.
pub(crate) fn sage_concept(reply: &str, fallback: &str, confidence: f64) -> Sage {
    let parsed = match parse_object(reply) {
        Some(map) => Sage {
            concept: coerce_concept(map.get("concept")),
            confidence: coerce_confidence(map.get("confidence")),
        },
        None => Sage {
            concept: reply.to_string(),
            confidence: 0.5,
        },
    };
    if is_concept_placeholder(&parsed.concept) {
        let confidence = if fallback.is_empty() { 0.0 } else { confidence };
        return Sage {
            concept: fallback.to_string(),
            confidence,
        };
    }
    parsed
}

/// `round(value, 4)`.
fn round4(value: f64) -> f64 {
    format!("{value:.4}").parse().unwrap_or(value)
}

fn embed_error(message: String) -> AppError {
    AppError::Other(message)
}

/// `_section_text`: a section's block contents as one bounded blob of prose.
fn section_text(blocks: Option<&Value>) -> String {
    let parts: Vec<&str> = blocks
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|block| match block {
            Value::String(text) => Some(text.as_str()),
            Value::Object(map) => map.get("content").and_then(Value::as_str),
            _ => None,
        })
        .map(py_strip)
        .filter(|text| !text.is_empty())
        .collect();
    head(&parts.join("\n\n"), MAX_SECTION_CHARS)
}

/// `_flatten`: depth-first rows of `(path, no, title, text)`; the parser nests
/// subsections under `children` and keeps prose in `blocks[*].content`.
pub fn flatten(sections: &Value) -> Vec<FlatSection> {
    let mut rows = Vec::new();
    for section in sections.as_array().into_iter().flatten() {
        let Some(section) = section.as_object() else {
            continue;
        };
        rows.push(FlatSection {
            path: section_str(section, "path"),
            no: match section.get("no") {
                None | Some(Value::Null) => String::new(),
                Some(no) => py_str(no),
            },
            title: py_strip(&section_str(section, "title")).to_string(),
            text: section_text(section.get("blocks")),
        });
        rows.extend(flatten(section.get("children").unwrap_or(&Value::Null)));
    }
    rows
}

fn section_str(section: &Map<String, Value>, key: &str) -> String {
    section
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

/// The words of more than three characters in `value`, lowercased.
fn heading_words(value: &str) -> HashSet<String> {
    re!(r"[a-z0-9]+")
        .find_iter(&value.to_lowercase())
        .map(|word| word.as_str().to_string())
        .filter(|word| word.chars().count() > 3)
        .collect()
}

/// `_is_source_heading`: true when `concept` is (near-verbatim) a source section heading.
pub fn is_source_heading(concept: &str, sections: &[Section]) -> bool {
    let target = heading_words(concept);
    if target.len() < 2 {
        return false;
    }
    sections.iter().any(|row| {
        let candidate = heading_words(if row.title.is_empty() {
            &row.concept
        } else {
            &row.title
        });
        if candidate.is_empty() {
            return false;
        }
        let shared = target.intersection(&candidate).count() as f64;
        shared / target.len().min(candidate.len()) as f64 >= 0.8
    })
}

/// The master concept stored for a document, if a run kept one.
pub async fn load_concept(pool: &SqlitePool, document_id: &str) -> AppResult<Option<Value>> {
    workspace::load_record(pool, document_id, RECORD_KIND).await
}

/// Distils a document tree into one master concept.
pub struct ConceptEngine<'a> {
    provider: &'a ResolvedProvider,
    embed: &'a dyn Embed,
    pool: Option<&'a SqlitePool>,
    pub similarity_threshold: f64,
    pub relevance_floor: f64,
    pub rank_top_k: usize,
    pub concept_top_n: usize,
    pub concept_mode: ConceptMode,
}

impl<'a> ConceptEngine<'a> {
    pub fn new(provider: &'a ResolvedProvider, embed: &'a dyn Embed) -> Self {
        Self {
            provider,
            embed,
            pool: None,
            similarity_threshold: SIM_THRESHOLD,
            relevance_floor: RELEVANCE_FLOOR,
            rank_top_k: RANK_TOP_K,
            concept_top_n: CONCEPT_TOP_N,
            concept_mode: ConceptMode::Reference,
        }
    }

    /// Keeps each run's payload as `concept:{unique_id}`, where a rewrite reads it back.
    pub fn with_store(mut self, pool: &'a SqlitePool) -> Self {
        self.pool = Some(pool);
        self
    }

    pub fn with_mode(mut self, mode: ConceptMode) -> Self {
        self.concept_mode = mode;
        self
    }

    /// `run`: analyse the tree and synthesise the master concept. `prompt_hint` is the
    /// user's request and seeds the running concept. Returns, and persists when a store is
    /// set and the tree has a `unique_id`, `{unique_id, title, concept, concept_source,
    /// sections, unique_concepts, confidence, covered_sections, off_topic_sections,
    /// merged_concepts, merge_calls, total_sections}`.
    pub async fn run(&self, parsed: &Value, prompt_hint: &str) -> AppResult<Value> {
        let title = parsed.get("title").and_then(Value::as_str).unwrap_or("");
        let unique_id = parsed
            .get("unique_id")
            .and_then(Value::as_str)
            .unwrap_or("");
        let analysis = self.analyze(parsed, prompt_hint).await?;
        let sections = analysis.sections;
        let mut seed = py_strip(&analysis.seed_concept).to_string();
        if seed.is_empty() {
            seed = sections
                .iter()
                .find(|s| !s.covered && !py_strip(&s.concept).is_empty())
                .map(|s| py_strip(&s.concept).to_string())
                .unwrap_or_default();
        }
        let report = self.synthesize(title, &sections, &seed).await?;

        // A master that is a near-verbatim source heading means the fold drifted onto the
        // source document instead of the request. With no relevant section the seed IS the
        // topic, so it is kept.
        let master = py_strip(&report.concept);
        let (concept, source) = if !seed.is_empty() && is_source_heading(master, &sections) {
            tracing::warn!(
                master = %head(master, 60),
                seed = %head(&seed, 60),
                "concept source: folded-document REJECTED, the master is a source heading; restoring the user seed"
            );
            (seed.clone(), "seed")
        } else if seed.is_empty() {
            (report.concept.clone(), "seed")
        } else {
            (report.concept.clone(), "folded-document")
        };
        let payload = json!({
            "unique_id": unique_id,
            "title": title,
            "concept": concept,
            "concept_source": source,
            "sections": sections.iter().map(Section::to_value).collect::<Vec<_>>(),
            "unique_concepts": report.unique_concepts,
            "confidence": report.confidence,
            "covered_sections": report.covered_sections,
            "off_topic_sections": report.off_topic_sections,
            "merged_concepts": report.merged_concepts,
            "merge_calls": report.merge_calls,
            "total_sections": sections.len(),
        });
        if let (Some(pool), false) = (self.pool, unique_id.is_empty()) {
            workspace::save_record(pool, unique_id, RECORD_KIND, &payload).await?;
        }
        Ok(payload)
    }

    /// `analyze`: a depth-first walk of the tree. Each section's raw prose is embedded and
    /// scored against the seed first (no model call); only the best selected sections get a
    /// Sage call of their own, the rest keep their title as a stand-in concept.
    pub async fn analyze(&self, parsed: &Value, prompt_hint: &str) -> AppResult<Analysis> {
        let flat = flatten(parsed.get("sections").unwrap_or(&Value::Null));
        let title = parsed.get("title").and_then(Value::as_str).unwrap_or("");
        let (seed_concept, seed_confidence) = self.prompt_concept(title, prompt_hint).await?;
        let seed_embedding = if seed_concept.is_empty() {
            None
        } else {
            Some(embed_one(self.embed, &seed_concept).map_err(embed_error)?)
        };

        let mut rows = Vec::with_capacity(flat.len());
        for node in &flat {
            let prose = py_strip(&node.text);
            // Relevance is measured on the section's own prose, or its title without any.
            let probe = if prose.is_empty() { &node.title } else { prose };
            let probe_embedding = if py_strip(probe).is_empty() {
                None
            } else {
                Some(embed_one(self.embed, probe).map_err(embed_error)?)
            };
            let seed_similarity = seed_embedding
                .as_ref()
                .zip(probe_embedding.as_ref())
                .map(|(seed, probe)| round4(f64::from(similarity(seed, probe))));
            rows.push(Section {
                path: node.path.clone(),
                no: node.no.clone(),
                title: node.title.clone(),
                concept: String::new(),
                confidence: 0.0,
                covered: prose.is_empty(),
                seed_similarity,
                extracted: false,
                text_chars: node.text.chars().count(),
            });
        }

        let selected = self.select(&rows);
        let extract_count = match self.concept_mode {
            ConceptMode::Survey => selected.len(),
            ConceptMode::Reference => self.concept_top_n,
        };
        let extract_ids: HashSet<usize> = selected.iter().take(extract_count).copied().collect();
        let chosen: HashSet<usize> = selected.iter().copied().collect();

        for (index, row) in rows.iter_mut().enumerate() {
            if !chosen.contains(&index) {
                row.concept = row.title.clone();
                row.covered = true;
                continue;
            }
            if !extract_ids.contains(&index) || row.covered {
                row.concept = row.title.clone();
                row.confidence = self.similarity_threshold;
                row.covered = true;
                continue;
            }
            let sage = self.section_concept(&row.title, &flat[index].text).await?;
            row.concept = sage.concept;
            row.confidence = sage.confidence;
            row.extracted = true;
            row.covered = false;
        }
        Ok(Analysis {
            sections: rows,
            seed_concept,
            seed_confidence,
        })
    }

    /// `_select`: indices of the sections that survive relevance ranking, best first.
    pub fn select(&self, rows: &[Section]) -> Vec<usize> {
        let mut ranked: Vec<usize> = (0..rows.len()).collect();
        ranked.sort_by(|&a, &b| {
            rows[b]
                .similarity_or_zero()
                .total_cmp(&rows[a].similarity_or_zero())
        });
        ranked
            .into_iter()
            .filter(|&i| rows[i].similarity_or_zero() >= self.relevance_floor)
            .take(self.rank_top_k)
            .collect()
    }

    /// `Agent.Sage(prompt, comparison)` on the thinking model, schema echoes replaced by `fallback`.
    async fn sage(&self, prompt: &str, comparison: &str, fallback: &str) -> AppResult<Sage> {
        let combined = if comparison.is_empty() {
            prompt.to_string()
        } else {
            format!("PROMPT 1:\n{prompt}\n\nPROMPT 2:\n{comparison}")
        };
        let reply = self.think(&combined, SAGE_SYSTEM).await?;
        Ok(sage_concept(&reply, fallback, 0.0))
    }

    async fn think(&self, prompt: &str, system: &str) -> AppResult<String> {
        let call = Call {
            prompt,
            system,
            model: Some(&self.provider.thinking_model),
            ..Call::default()
        };
        complete(self.provider, call).await
    }

    /// `_prompt_concept`: one Sage call distilling the request itself into the seed concept
    /// -> `(concept, confidence)`. With no request the concept is empty, never the source
    /// document's title: that fallback let a source heading become the research topic.
    async fn prompt_concept(&self, title: &str, prompt_hint: &str) -> AppResult<(String, f64)> {
        let request = py_strip(prompt_hint);
        if request.is_empty() {
            tracing::warn!(
                "concept source: fallback (no user prompt), the research topic is unanchored"
            );
            return Ok((String::new(), 0.0));
        }
        let sage = self.sage(request, request, "").await?;
        let mut concept = py_strip(&sage.concept).to_string();
        // Never let the distilled concept silently become the document title.
        if concept.to_lowercase() == py_strip(title).to_lowercase() {
            concept.clear();
        }
        if concept.is_empty() {
            // A weak model can answer with the schema's own label; the request is the anchor.
            concept = py_strip(&head(request, 240)).to_string();
            tracing::warn!("concept source: no distilled concept; anchoring on the user prompt");
        }
        Ok((concept, sage.confidence))
    }

    /// `_section_concept`: one Sage call for a genuinely different section.
    async fn section_concept(&self, title: &str, text: &str) -> AppResult<Sage> {
        let sage = self.sage(title, text, "").await?;
        Ok(Sage {
            concept: if sage.concept.is_empty() {
                title.to_string()
            } else {
                sage.concept
            },
            confidence: sage.confidence,
        })
    }

    /// `_merge_concepts`: folds `other` into `master` with one Sage call.
    async fn merge_concepts(&self, master: &str, other: &str, title: &str) -> AppResult<Sage> {
        let prompt = format!(
            "Fold the new concept into the existing master concept.\nMASTER CONCEPT: {master}\nNEW CONCEPT: {other}\n\n\
The master concept is the topic the user actually asked for and is the anchor. Keep the master topic as the result. \
Use the new concept only for supporting detail that is relevant to it; if the new concept is about a different \
subject, ignore it and restate the master concept."
        );
        let heading = if title.is_empty() {
            "master concept"
        } else {
            title
        };
        let sage = self.sage(heading, &prompt, "").await?;
        Ok(Sage {
            concept: if sage.concept.is_empty() {
                master.to_string()
            } else {
                sage.concept
            },
            confidence: sage.confidence,
        })
    }

    /// `Agent.MergeConcepts`: a batch of concepts folded into `master` in one call.
    async fn merge_call(&self, master: &str, batch: &[String]) -> AppResult<Sage> {
        let listing: Vec<String> = batch.iter().map(|c| format!("- {c}")).collect();
        let prompt = format!(
            "MASTER CONCEPT:\n{master}\n\nSUPPORTING CONCEPTS:\n{}",
            listing.join("\n")
        );
        let reply = self.think(&prompt, MERGE_SYSTEM).await?;
        Ok(sage_concept(&reply, master, 1.0))
    }

    /// `_merge_batch`: one batched call, with a pairwise fold when the call fails or is empty.
    async fn merge_batch(
        &self,
        master: &str,
        batch: &[String],
        title: &str,
    ) -> AppResult<(String, f64)> {
        match self.merge_call(master, batch).await {
            Ok(merged) if !merged.concept.is_empty() => {
                return Ok((merged.concept, merged.confidence))
            }
            Ok(_) => {}
            Err(error) => tracing::warn!(%error, "concept merge: the batched call failed"),
        }
        // A failure never loses the master: fold pairwise.
        let mut folded = batch[0].clone();
        for concept in &batch[1..] {
            folded = self.merge_concepts(&folded, concept, title).await?.concept;
        }
        Ok((folded, 0.0))
    }

    /// `_merge_tree`: folds the concepts into one master with batched merge calls, keeping
    /// the seed as the anchor -> `(master, confidence of each call)`.
    pub async fn merge_tree(
        &self,
        seed: &str,
        concepts: &[String],
        title: &str,
    ) -> AppResult<(String, Vec<f64>)> {
        let mut seen = HashSet::new();
        let mut remaining: Vec<String> = concepts
            .iter()
            .filter(|c| !c.is_empty() && seen.insert(c.as_str()))
            .cloned()
            .collect();
        match remaining.len() {
            0 => return Ok((seed.to_string(), Vec::new())),
            1 => return Ok((remaining.remove(0), Vec::new())),
            _ => {}
        }
        let anchor = if seed.is_empty() { &remaining[0] } else { seed }.to_string();
        let mut confidences = Vec::new();
        while remaining.len() > 1 {
            let mut next = Vec::new();
            for batch in remaining.chunks(MERGE_FANIN) {
                if batch.len() == 1 {
                    next.push(batch[0].clone());
                    continue;
                }
                let (concept, confidence) = self.merge_batch(&anchor, batch, title).await?;
                confidences.push(confidence);
                next.push(concept);
            }
            if next.len() == remaining.len() {
                break;
            }
            remaining = next;
        }
        let master = remaining.into_iter().next().unwrap_or_else(|| seed.into());
        Ok((master, confidences))
    }

    /// `synthesize`: folds every unique (non-covered) section concept that is relevant to the
    /// seed into one master concept anchored on `seed`. Covered sections cost no call.
    pub async fn synthesize(
        &self,
        title: &str,
        sections: &[Section],
        seed: &str,
    ) -> AppResult<Synthesis> {
        let covered_sections = sections.iter().filter(|s| s.covered).count();
        let mut unique: Vec<&Section> = sections.iter().filter(|s| !s.covered).collect();
        unique.sort_by(|a, b| b.similarity_or_zero().total_cmp(&a.similarity_or_zero()));

        // Selection is rank-based over each section's similarity to the seed, measured on
        // the section's own prose.
        let mut off_topic = 0;
        let mut selected: Vec<&Section> = Vec::new();
        for section in unique {
            if section.similarity_or_zero() < self.relevance_floor {
                off_topic += 1;
                continue;
            }
            selected.push(section);
            if selected.len() >= self.rank_top_k {
                break;
            }
        }
        let sims: Vec<f64> = sections.iter().filter_map(|s| s.seed_similarity).collect();
        tracing::info!(
            scored = sims.len(),
            selected = selected.len(),
            off_topic,
            floor = self.relevance_floor,
            "CONCEPT_SELECTION"
        );

        let mut unique_concepts = Vec::new();
        let mut confidences = Vec::new();
        for section in &selected {
            let concept = py_strip(&section.concept);
            if concept.is_empty() {
                continue;
            }
            unique_concepts.push(concept.to_string());
            confidences.push(section.confidence);
        }
        let (master, merge_confidences) = self
            .merge_tree(py_strip(seed), &unique_concepts, title)
            .await?;
        let merge_calls = merge_confidences.len();
        confidences.extend(merge_confidences);

        let master = [py_strip(&master), py_strip(title)]
            .into_iter()
            .find(|text| !text.is_empty())
            .unwrap_or("Unspecified concept.")
            .to_string();
        Ok(Synthesis {
            concept: master,
            confidence: if confidences.is_empty() {
                0.0
            } else {
                round4(confidences.iter().sum::<f64>() / confidences.len() as f64)
            },
            merged_concepts: unique_concepts.len(),
            unique_concepts,
            covered_sections,
            off_topic_sections: off_topic,
            merge_calls,
        })
    }
}

#[cfg(test)]
pub(crate) mod tests;
