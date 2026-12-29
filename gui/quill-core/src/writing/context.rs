//! What the writer shows the model of the research for one section: `_select_context`,
//! `_select_passages` and `_section_support`.
//!
//! The research engine gathers about 130k characters. Passing the head and tail of that
//! would hide most of the evidence from the writer, so the paragraphs (or, when the research
//! came as passages, the passages) are ranked by embedding similarity to the section and the
//! best fit the budget.

use sha2::{Digest, Sha256};

use super::engine::WritingEngine;
use super::text::head;
use crate::embed::{cosine, embed_one, embed_texts, similarity};
use crate::prose::{py_str_or_empty, split_blocks};
use crate::style::round_to;
use crate::verify::py_strip;

/// The characters of the research a section prompt carries.
const CONTEXT_BUDGET: usize = 6000;

/// `context[:budget // 2] + "\n...[truncated]...\n" + context[-budget // 2:]`.
fn head_and_tail(context: &str, budget: usize) -> String {
    let chars: Vec<char> = context.chars().collect();
    let half = budget / 2;
    let first: String = chars.iter().take(half).collect();
    let last: String = chars[chars.len().saturating_sub(half)..].iter().collect();
    format!("{first}\n...[truncated]...\n{last}")
}

/// Takes ranked blocks in order while they fit `budget`: a block that does not fit is
/// skipped, the first block is cut to the budget if it alone exceeds it, and the walk stops
/// once the budget is reached.
fn fill_budget(ranked: impl Iterator<Item = String>, budget: usize) -> Vec<String> {
    let mut chosen: Vec<String> = Vec::new();
    let mut total = 0;
    for mut block in ranked {
        let len = block.chars().count();
        if !chosen.is_empty() && total + len > budget {
            continue;
        }
        if chosen.is_empty() && len > budget {
            block = head(&block, budget).to_string();
        }
        total += block.chars().count();
        chosen.push(block);
        if total >= budget {
            break;
        }
    }
    chosen
}

impl WritingEngine<'_> {
    /// `_select_context`: the research passages that answer this section, not the corpus head
    /// and tail. Retrieval is an optimisation, so any embedding failure falls back to the
    /// truncated corpus.
    pub fn select_context(&mut self, context: &str, title: &str, claim: &str) -> String {
        let budget = CONTEXT_BUDGET;
        if !self.passages.is_empty() {
            let selected = self.select_passages(title, claim, budget);
            if !selected.is_empty() {
                return selected;
            }
        }
        if context.chars().count() <= budget {
            return context.to_string();
        }
        let paras: Vec<String> = split_blocks(context)
            .into_iter()
            .map(|p| py_strip(p).to_string())
            .filter(|p| p.chars().count() >= 200)
            .collect();
        if paras.len() < 3 {
            return head_and_tail(context, budget);
        }
        let key = format!("{:x}", Sha256::digest(context.as_bytes()));
        if self.context_cache.len() > 4 {
            self.context_cache.clear();
        }
        if !self.context_cache.contains_key(&key) {
            let texts: Vec<String> = paras.iter().map(|p| head(p, 1800).to_string()).collect();
            match embed_texts(self.embedder, &texts) {
                Ok(vectors) => {
                    self.context_cache.insert(key.clone(), (paras, vectors));
                }
                Err(error) => {
                    tracing::warn!("CONTEXT_RETRIEVAL failed: {error}");
                    return head_and_tail(context, budget);
                }
            }
        }
        let (paras, vectors) = &self.context_cache[&key];
        let probe = head(&format!("{title} {claim}"), 1200).to_string();
        let query = match embed_one(self.embedder, &probe) {
            Ok(query) => query,
            Err(error) => {
                tracing::warn!("CONTEXT_QUERY failed: {error}");
                return head_and_tail(context, budget);
            }
        };
        let mut ranked: Vec<(f32, &String)> = vectors
            .iter()
            .zip(paras)
            .map(|(vector, para)| (cosine(&query, vector), para))
            .collect();
        ranked.sort_by(|a, b| b.0.total_cmp(&a.0));
        let chosen = fill_budget(ranked.into_iter().map(|(_, p)| p.clone()), budget);
        if chosen.is_empty() {
            head(context, budget).to_string()
        } else {
            chosen.join("\n\n")
        }
    }

    /// `_select_passages`: ranks the research passages that answer this section.
    fn select_passages(&mut self, title: &str, claim: &str, budget: usize) -> String {
        let usable: Vec<&serde_json::Value> = self
            .passages
            .iter()
            .filter(|p| !py_strip(&py_str_or_empty(p.get("text"))).is_empty())
            .collect();
        if usable.is_empty() {
            return String::new();
        }
        let probe = head(&format!("{title} {claim}"), 1200).to_string();
        let Ok(query) = embed_one(self.embedder, &probe) else {
            return String::new();
        };
        let mut ranked: Vec<(f32, String)> = Vec::new();
        for passage in usable {
            let mut key = py_str_or_empty(passage.get("id"));
            if key.is_empty() {
                key = py_str_or_empty(passage.get("source_id"));
            }
            if key.is_empty() {
                continue;
            }
            let text = py_str_or_empty(passage.get("text"));
            if !self.passage_vectors.contains_key(&key) {
                match embed_one(self.embedder, head(&text, 1800)) {
                    Ok(vector) => {
                        self.passage_vectors.insert(key.clone(), vector);
                    }
                    Err(_) => continue,
                }
            }
            let score = similarity(&query, &self.passage_vectors[&key]);
            let mut source = py_str_or_empty(passage.get("title"));
            if source.is_empty() {
                source = py_str_or_empty(passage.get("source_id"));
            }
            if source.is_empty() {
                source = "source".into();
            }
            ranked.push((
                score,
                format!("[{}] {}", py_strip(&source), py_strip(&text)),
            ));
        }
        if ranked.is_empty() {
            return String::new();
        }
        ranked.sort_by(|a, b| b.0.total_cmp(&a.0));
        fill_budget(ranked.into_iter().map(|(_, block)| block), budget).join("\n\n")
    }

    /// `_section_support`: how close the research corpus is to one section, in the same
    /// normalised 0..1 terms as `ResearchEngine.assess`; `None` when it cannot be known.
    pub(super) fn section_support(&self, title: &str, claim: &str, context: &str) -> Option<f64> {
        let corpus = context
            .split_once("\n\nRESEARCH:")
            .map_or(context, |(_, rest)| rest);
        let corpus = py_strip(corpus);
        let probe = [title, claim]
            .into_iter()
            .filter(|x| !x.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        let probe = py_strip(&probe);
        if corpus.is_empty() || probe.is_empty() {
            return None;
        }
        let a = embed_one(self.embedder, probe).ok()?;
        let b = embed_one(self.embedder, head(corpus, 6000)).ok()?;
        Some(round_to(f64::from(similarity(&a, &b)), 3))
    }
}
