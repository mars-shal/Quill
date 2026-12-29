//! `utilis/knowledgeGraph.py`: the hybrid knowledge graph.
//!
//! The corpus is chunked, the model extracts concepts and relations per chunk, and
//! concepts that share a chunk are related too, as weighted edges (the rahulnyk
//! side). Concepts are embedded and kept with the graph, and a question retrieves the
//! nearest concepts and their edges and asks the model for an answer grounded in them
//! (the cognee side).
//!
//! networkx is replaced by [`graph::Graph`], the slice of a `MultiDiGraph` the Python
//! uses, and [`modularity`], its greedy modularity communities. The graph is kept as
//! plain JSON, `graph:{unique_id}`, and rebuilt on load.
//!
//! Differences from the Python, all of them defects there: `_chunk` looped forever on
//! any text over 1200 characters (here it stops after the chunk that reaches the end);
//! a blank concept shifted every later concept's embedding by one (here it gets none);
//! `central_nodes` divided by zero on a graph without edges (here every score is 0).

use std::collections::{HashMap, HashSet};

use serde_json::{json, Value};
use sqlx::SqlitePool;

use crate::assist::parse_object;
use crate::chat::ResolvedProvider;
use crate::embed::{cosine, embed_one, embed_texts, Embed};
use crate::error::{AppError, AppResult};
use crate::llm::{complete, Call};
use crate::research::text::{re, round3};
use crate::verify::py_strip;
use crate::workspace;
use graph::Graph;

mod graph;
mod modularity;

const CHUNK_SIZE: usize = 1200;
const CHUNK_OVERLAP: usize = 150;
/// A concept must score above this against the question to be retrieved.
const QUERY_FLOOR: f32 = 0.15;
/// The record kind the graph is kept under (`graph:{id}`).
const RECORD_KIND: &str = "graph";

const EXTRACTION_SYSTEM: &str = r#"You extract knowledge from text chunks.
Given the text chunk, return ONLY valid JSON in this exact shape:
{
  "concepts": ["<noun phrase / concept>", ...],
  "relations": [
    {"source": "<concept>", "target": "<concept>", "relation": "<short verb phrase>"}
  ]
}
Rules:
- 3-10 concepts per chunk. Prefer meaningful, specific concepts over generic ones.
- Relations must connect two listed concepts and state an explicit relationship.
- Return nothing else, no prose, no fences."#;

const ANSWER_SYSTEM: &str = r#"You are a graph-grounded researcher.
Answer the question using ONLY the knowledge graph evidence provided.
If the evidence is insufficient, say so explicitly and propose what more is needed.
Keep the answer grounded in the given facts; do not invent specifics."#;

/// `ConceptExtraction`: what the model found in one chunk.
#[derive(Debug, Default, PartialEq, Eq)]
struct Extraction {
    concepts: Vec<String>,
    /// `(source, target, relation)`.
    relations: Vec<(String, String, String)>,
}

/// A reply read as `ConceptExtraction(**reply)`: anything that pydantic would reject, a
/// non-string concept or a relation that is not an object of strings, makes the whole
/// extraction empty.
fn parse_extraction(reply: &str) -> Extraction {
    let Some(data) = parse_object(reply) else {
        return Extraction::default();
    };
    let strings = |value: &Value| -> Option<String> { value.as_str().map(str::to_string) };
    let concepts = match data.get("concepts") {
        None => Some(Vec::new()),
        Some(Value::Array(items)) => items.iter().map(strings).collect(),
        Some(_) => None,
    };
    let relations = match data.get("relations") {
        None => Some(Vec::new()),
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| {
                let item = item.as_object()?;
                let field = |name: &str| match item.get(name) {
                    None => Some(String::new()),
                    Some(value) => strings(value),
                };
                Some((field("source")?, field("target")?, field("relation")?))
            })
            .collect(),
        Some(_) => None,
    };
    match (concepts, relations) {
        (Some(concepts), Some(relations)) => Extraction {
            concepts,
            relations,
        },
        _ => Extraction::default(),
    }
}

/// `_chunk`: the corpus in windows of 1200 characters with 150 of overlap, each cut back to
/// the last space in its second half.
pub fn chunk(text: &str) -> Vec<String> {
    let text = re!(r"\n{3,}").replace_all(text, "\n\n");
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= CHUNK_SIZE {
        return if py_strip(&text).is_empty() {
            Vec::new()
        } else {
            vec![text.into_owned()]
        };
    }
    let mut chunks = Vec::new();
    let mut start = 0;
    while start < chars.len() {
        let mut end = (start + CHUNK_SIZE).min(chars.len());
        if end < chars.len() {
            if let Some(mid) = (start + CHUNK_SIZE / 2..=end)
                .rev()
                .find(|&at| chars[at] == ' ')
            {
                end = mid;
            }
        }
        let piece: String = chars[start..end].iter().collect();
        chunks.push(py_strip(&piece).to_string());
        if end >= chars.len() {
            break;
        }
        start = end.saturating_sub(CHUNK_OVERLAP).max(start);
    }
    chunks.retain(|c| !c.is_empty());
    chunks
}

/// Concept pairs with how often each was related, in first-seen order.
#[derive(Default)]
struct Tally {
    order: Vec<(String, String)>,
    counts: HashMap<(String, String), i64>,
    labels: HashMap<(String, String), Vec<String>>,
}

impl Tally {
    fn count(&mut self, source: &str, target: &str) {
        let key = (source.to_string(), target.to_string());
        if !self.counts.contains_key(&key) {
            self.order.push(key.clone());
        }
        *self.counts.entry(key).or_insert(0) += 1;
    }
}

fn dedupe(items: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut seen = HashSet::new();
    items
        .into_iter()
        .filter(|item| seen.insert(item.clone()))
        .collect()
}

fn embed_error(message: String) -> AppError {
    AppError::Other(message)
}

/// The concept graph of one document.
pub struct KnowledgeGraph<'a> {
    provider: &'a ResolvedProvider,
    embed: &'a dyn Embed,
    graph: Graph,
    vectors: HashMap<String, Vec<f32>>,
}

impl<'a> KnowledgeGraph<'a> {
    pub fn new(provider: &'a ResolvedProvider, embed: &'a dyn Embed) -> Self {
        Self {
            provider,
            embed,
            graph: Graph::default(),
            vectors: HashMap::new(),
        }
    }

    pub fn nodes_count(&self) -> usize {
        self.graph.node_count()
    }

    pub fn edges_count(&self) -> usize {
        self.graph.edge_count()
    }

    /// `build`: extracts concepts and relations from each chunk into the graph (which keeps
    /// what earlier builds put there) and returns its JSON. With a `store` of
    /// `(pool, unique_id)` and a non-empty id the JSON is kept as `graph:{unique_id}`.
    pub async fn build(
        &mut self,
        corpus: &str,
        store: Option<(&SqlitePool, &str)>,
    ) -> AppResult<Value> {
        let mut tally = Tally::default();
        for piece in chunk(corpus) {
            let extracted = self.extract(&piece).await?;
            let concepts = dedupe(extracted.concepts);
            for concept in &concepts {
                self.graph.add_node(concept);
            }
            for (source, target, label) in &extracted.relations {
                let (source, target, label) = (py_strip(source), py_strip(target), py_strip(label));
                if source.is_empty() || target.is_empty() {
                    continue;
                }
                tally.count(source, target);
                if !label.is_empty() {
                    tally
                        .labels
                        .entry((source.to_string(), target.to_string()))
                        .or_default()
                        .push(label.to_string());
                }
            }
            // Contextual proximity: concepts in the same chunk are related.
            for (i, a) in concepts.iter().enumerate() {
                for b in &concepts[i + 1..] {
                    tally.count(a, b);
                }
            }
        }
        for key in &tally.order {
            let weight = tally.counts[key];
            let labels = tally.labels.get(key).cloned().unwrap_or_default();
            match self.graph.first_edge_mut(&key.0, &key.1) {
                Some(existing) => {
                    existing.weight += weight;
                    let merged = existing.relations.iter().cloned().chain(labels);
                    existing.relations = dedupe(merged);
                }
                None => self.graph.add_edge(&key.0, &key.1, weight, dedupe(labels)),
            }
        }
        let summary = self.to_json()?;
        if let Some((pool, unique_id)) = store.filter(|(_, id)| !id.is_empty()) {
            workspace::save_record(pool, unique_id, RECORD_KIND, &summary).await?;
        }
        Ok(summary)
    }

    /// `_extract`: one model call; a reply that is not the expected object is an empty extraction.
    async fn extract(&self, piece: &str) -> AppResult<Extraction> {
        let call = Call {
            prompt: piece,
            system: EXTRACTION_SYSTEM,
            ..Call::default()
        };
        Ok(parse_extraction(&complete(self.provider, call).await?))
    }

    /// `load`: replaces the graph with the one stored for `unique_id`, if any.
    pub async fn load(&mut self, pool: &SqlitePool, unique_id: &str) -> AppResult<()> {
        let stored = workspace::load_record(pool, unique_id, RECORD_KIND).await?;
        match stored {
            Some(summary) if summary.as_object().is_some_and(|map| !map.is_empty()) => {
                self.load_json(&summary)
            }
            _ => Ok(()),
        }
    }

    /// Rebuilds the graph from the JSON [`to_json`](Self::to_json) wrote.
    pub fn load_json(&mut self, summary: &Value) -> AppResult<()> {
        self.graph.clear();
        self.vectors.clear();
        for node in summary["nodes"].as_array().into_iter().flatten() {
            let Some(name) = node["name"].as_str().filter(|name| !name.is_empty()) else {
                continue;
            };
            self.graph.add_node(name);
            let vector: Vec<f32> = node["embedding"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|x| x.as_f64().map(|x| x as f32))
                .collect();
            if !vector.is_empty() {
                self.vectors.insert(name.to_string(), vector);
            }
        }
        for edge in summary["edges"].as_array().into_iter().flatten() {
            let end = |key: &str| {
                edge[key].as_str().ok_or_else(|| {
                    AppError::Validation(format!("a stored graph edge has no {key}"))
                })
            };
            let weight = edge["weight"]
                .as_i64()
                .or_else(|| edge["weight"].as_f64().map(|w| w as i64))
                .unwrap_or(1);
            let relations = edge["relations"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|r| r.as_str().map(str::to_string))
                .collect();
            self.graph
                .add_edge(end("source")?, end("target")?, weight, relations);
        }
        Ok(())
    }

    /// `to_json`: `{nodes: [{name, weight (degree), embedding}], edges: [{source, target,
    /// weight, relations}]}`. Concepts are embedded on the first call.
    pub fn to_json(&mut self) -> AppResult<Value> {
        if self.graph.node_count() > 0 && self.vectors.is_empty() {
            self.vectorize()?;
        }
        let nodes: Vec<Value> = self
            .graph
            .names()
            .iter()
            .enumerate()
            .map(|(at, name)| {
                json!({
                    "name": name,
                    "weight": self.graph.degree(at),
                    "embedding": self.vectors.get(name),
                })
            })
            .collect();
        let names = self.graph.names();
        let edges: Vec<Value> = self
            .graph
            .edges()
            .map(|edge| {
                json!({
                    "source": names[edge.source],
                    "target": names[edge.target],
                    "weight": edge.weight,
                    "relations": edge.relations,
                })
            })
            .collect();
        Ok(json!({"nodes": nodes, "edges": edges}))
    }

    /// `_vectorize`: one embedding per concept the embedder can read; a blank one gets none.
    fn vectorize(&mut self) -> AppResult<()> {
        let names: Vec<String> = self
            .graph
            .names()
            .iter()
            .filter(|name| !name.trim().is_empty())
            .cloned()
            .collect();
        let vectors = embed_texts(self.embed, &names).map_err(embed_error)?;
        self.vectors.extend(names.into_iter().zip(vectors));
        Ok(())
    }

    /// `central_nodes`: the `top_k` concepts by degree, each scored against the best.
    pub fn central_nodes(&self, top_k: usize) -> Vec<(String, f64)> {
        let mut degrees: Vec<(usize, usize)> = (0..self.graph.node_count())
            .map(|at| (at, self.graph.degree(at)))
            .collect();
        degrees.sort_by_key(|&(_, degree)| std::cmp::Reverse(degree));
        let best = degrees.first().map_or(0, |&(_, degree)| degree);
        degrees
            .into_iter()
            .take(top_k)
            .map(|(at, degree)| {
                let score = if best == 0 {
                    0.0
                } else {
                    round3(degree as f64 / best as f64)
                };
                (self.graph.names()[at].clone(), score)
            })
            .collect()
    }

    /// `communities`: greedy modularity communities of the graph as undirected, largest
    /// first, each sorted by name. Concepts without an edge belong to none; a graph of fewer
    /// than two concepts is one community.
    pub fn communities(&self) -> Vec<Vec<String>> {
        if self.graph.node_count() < 2 {
            return vec![self.graph.names().to_vec()];
        }
        let mut local: HashMap<usize, usize> = HashMap::new();
        let mut names: Vec<String> = Vec::new();
        let mut seen = HashSet::new();
        let mut edges = Vec::new();
        let mut number = |node: usize, names: &mut Vec<String>| {
            *local.entry(node).or_insert_with(|| {
                names.push(self.graph.names()[node].clone());
                names.len() - 1
            })
        };
        for edge in self.graph.edges() {
            let (u, v) = (
                number(edge.source, &mut names),
                number(edge.target, &mut names),
            );
            if seen.insert((u.min(v), u.max(v))) {
                edges.push((u, v));
            }
        }
        modularity::greedy_modularity_communities(&names, &edges)
            .into_iter()
            .map(|members| {
                let mut members: Vec<String> =
                    members.into_iter().map(|at| names[at].clone()).collect();
                members.sort();
                members
            })
            .collect()
    }

    /// `query`: the `top_k` concepts nearest the question (above 0.15), the edges among
    /// them, and a model answer grounded in them -> `{answer, concepts, edges}`.
    pub async fn query(&mut self, question: &str, top_k: usize) -> AppResult<Value> {
        if self.graph.node_count() == 0 {
            return Ok(
                json!({"answer": "No knowledge has been graphed yet.", "concepts": [], "edges": []}),
            );
        }
        if self.vectors.is_empty() {
            self.vectorize()?;
        }
        let question_vector = embed_one(self.embed, question).map_err(embed_error)?;
        let mut ranked: Vec<(usize, f32)> = (0..self.graph.node_count())
            .map(|at| {
                let vector = self.vectors.get(&self.graph.names()[at]);
                (
                    at,
                    cosine(vector.map_or(&[], Vec::as_slice), &question_vector),
                )
            })
            .collect();
        ranked.sort_by(|a, b| b.1.total_cmp(&a.1));
        let top: Vec<usize> = ranked
            .into_iter()
            .take(top_k)
            .filter(|&(_, score)| score > QUERY_FLOOR)
            .map(|(at, _)| at)
            .collect();
        if top.is_empty() {
            return Ok(json!({
                "answer": "No closely matching concepts found in the knowledge graph.",
                "concepts": [],
                "edges": [],
            }));
        }

        let names = self.graph.names();
        let mut references = Vec::new();
        for &at in &top {
            for neighbor in self.graph.neighbors(at) {
                if top.contains(&neighbor) && self.graph.has_edge(at, neighbor) {
                    let attributes: Vec<Value> = self
                        .graph
                        .edges_between(at, neighbor)
                        .iter()
                        .map(|e| json!({"weight": e.weight, "relations": e.relations}))
                        .collect();
                    references.push(json!({
                        "source": names[at],
                        "target": names[neighbor],
                        "edge": attributes,
                    }));
                }
            }
        }
        let concepts: Vec<&str> = top.iter().map(|&at| names[at].as_str()).collect();
        let evidence: Vec<String> = concepts.iter().map(|name| format!("- {name}")).collect();
        let prompt = format!(
            "QUESTION: {question}\n\nKNOWLEDGE GRAPH EVIDENCE (concepts related to the question):\n{}\n\nAnswer using only this evidence.",
            evidence.join("\n")
        );
        let call = Call {
            prompt: &prompt,
            system: ANSWER_SYSTEM,
            ..Call::default()
        };
        let answer = complete(self.provider, call).await?;
        Ok(json!({"answer": answer, "concepts": concepts, "edges": references}))
    }
}

#[cfg(test)]
mod tests;
