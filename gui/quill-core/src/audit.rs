//! `components/claimAudit.py`: the deterministic claim-to-passage audit, and the
//! sidecar's `_audit` handler around it.
//!
//! The draft is split into section-attributed claims; the stored research passages
//! that could support each one are ranked by embedding similarity, gated by the
//! claim's numbers and by lexical overlap, and the number of distinct sources that
//! agree sets the verdict: `consensus`, `single_source` or `unsupported`. A judge
//! can overrule it with `supported`, `partial`, `contradicted` or `not_found`.
//!
//! The output is evidence, not an edit: nothing here rewrites the draft.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;

use serde_json::{json, Value};
use sqlx::SqlitePool;

use crate::assist::parse_object;
use crate::chat::ResolvedProvider;
use crate::embed::{embed_one, similarity, Embed};
use crate::error::{AppError, AppResult};
use crate::llm::{complete, Call};
use crate::research::passages::sha1;
use crate::research::text::{head, re, round3, split_after};
use crate::verify::{py_strip, words};
use crate::workspace;

/// Words a sentence needs to count as a claim (`extract_claims(min_words=8)`).
pub const MIN_WORDS: usize = 8;
/// Claims kept per draft (`extract_claims(max_claims=200)`).
pub const MAX_CLAIMS: usize = 200;
/// Characters of a draft the API audits; the rest is cut.
pub const MAX_AUDIT_CHARS: usize = 40_000;
/// Characters a draft needs before the API audits it.
pub const MIN_AUDIT_CHARS: usize = 80;
/// Characters of a passage kept in a claim's support.
const SUPPORT_TEXT_CHARS: usize = 300;
/// Passages a judge sees per claim.
const JUDGE_PASSAGES: usize = 3;

const JUDGE_VERDICTS: [&str; 4] = ["supported", "partial", "contradicted", "not_found"];

/// `Agent.Quill`'s system prompt with no skill, indentation included.
const QUILL_SYSTEM: &str = "You are a writing agent. Your job is to produce high-quality, effective writing\n        even when running on a low-tier model.\n\n        \n        ";

/// A sentence that asserts something, with the section it sits in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Claim {
    pub id: String,
    pub section: String,
    pub text: String,
    pub numbers: Vec<String>,
    pub citations: Vec<String>,
}

impl Claim {
    pub fn to_value(&self) -> Value {
        json!({
            "id": self.id,
            "section": self.section,
            "text": self.text,
            "numbers": self.numbers,
            "citations": self.citations,
        })
    }
}

/// How `audit` ranks and gates passages.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AuditOptions {
    pub top_k: usize,
    pub support_threshold: f64,
    pub min_overlap: f64,
}

impl Default for AuditOptions {
    fn default() -> Self {
        Self {
            top_k: 5,
            support_threshold: 0.55,
            min_overlap: 0.25,
        }
    }
}

/// A pluggable verdict for one claim and the support found for it. `None` keeps the
/// deterministic verdict.
pub trait Judge: Send + Sync {
    fn judge<'a>(
        &'a self,
        claim: &'a Claim,
        support: &'a [Value],
    ) -> Pin<Box<dyn Future<Output = Option<String>> + Send + 'a>>;
}

/// `judge_with_agent`: asks the provider's writing model, at temperature 0. Any model or
/// parse failure is `None`, so the deterministic verdict stands.
pub struct AgentJudge {
    provider: ResolvedProvider,
    max_passages: usize,
}

impl AgentJudge {
    pub fn new(provider: ResolvedProvider) -> Self {
        Self {
            provider,
            max_passages: JUDGE_PASSAGES,
        }
    }
}

impl Judge for AgentJudge {
    fn judge<'a>(
        &'a self,
        claim: &'a Claim,
        support: &'a [Value],
    ) -> Pin<Box<dyn Future<Output = Option<String>> + Send + 'a>> {
        Box::pin(async move {
            let prompt = judge_prompt(&claim.text, support, self.max_passages);
            let call = Call {
                prompt: &prompt,
                system: QUILL_SYSTEM,
                model: Some(&self.provider.writing_model),
                temperature: Some(0.0),
                ..Call::default()
            };
            match complete(&self.provider, call).await {
                Ok(reply) => parse_verdict(&reply).map(str::to_string),
                Err(error) => {
                    tracing::warn!(%error, "claim judge: the model call failed");
                    None
                }
            }
        })
    }
}

/// Python's `bool(value)` for a JSON value.
fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(n) => n.as_f64().is_some_and(|n| n != 0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(map) => !map.is_empty(),
    }
}

/// Python's `str(value)` for the scalars a stored passage carries.
fn py_str(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        other => other.to_string(),
    }
}

/// `str(item.get(k1) or item.get(k2) or ... or "")`.
fn first_of(item: &Value, keys: &[&str]) -> String {
    keys.iter()
        .filter_map(|key| item.get(*key))
        .find(|value| truthy(value))
        .map(py_str)
        .unwrap_or_default()
}

/// `item.get(key) or ""`, as the JSON value.
fn value_or_empty(item: &Value, key: &str) -> Value {
    item.get(key)
        .filter(|value| truthy(value))
        .cloned()
        .unwrap_or_else(|| json!(""))
}

/// `[\s\x1c-\x1f]`: what Python's `\s` matches.
const SPACE: &str = r"[\s\x1c-\x1f]";

fn numbers_of(text: &str) -> Vec<String> {
    re!(r"\b\d+(?:[.,]\d+)?\b")
        .find_iter(text)
        .map(|n| n.as_str().replace(',', ""))
        .collect()
}

/// `_overlap`: the share of the claim's longer words that the passage also uses.
fn overlap(claim: &str, passage: &str) -> f64 {
    let long_words = |text: &str| -> HashSet<String> {
        re!(r"[A-Za-z0-9][A-Za-z0-9'’.-]*")
            .find_iter(text)
            .map(|w| w.as_str().to_lowercase())
            .filter(|w| w.chars().count() > 3)
            .collect()
    };
    let (claim_words, passage_words) = (long_words(claim), long_words(passage));
    if claim_words.is_empty() || passage_words.is_empty() {
        return 0.0;
    }
    claim_words.intersection(&passage_words).count() as f64 / claim_words.len() as f64
}

/// `extract_claims`: section-attributed sentences that assert something. Headings set the
/// section; quotes, lists, tables and code are skipped, as are questions and sentences
/// about the document itself.
pub fn extract_claims(markdown: &str, min_words: usize, max_claims: usize) -> Vec<Claim> {
    let word = re!(r"[A-Za-z0-9][A-Za-z0-9'’.-]*");
    let heading = re!(&format!(r"^#{{1,6}}{SPACE}+(.*?){SPACE}*$"));
    let meta =
        re!(r"(?i)\b(this (report|section|chapter|paper)|in this section|we will|this document)\b");
    let citation =
        re!(r"(?i)\([A-Z][^()]{1,80}?(?:19|20)\d{2}[a-z]?\)|\[\d{1,3}\]|\([^()]*\bdoi\b[^()]*\)");
    let mut claims = Vec::new();
    let mut section = "(preamble)".to_string();
    for block in re!(&format!(r"\n{SPACE}*\n")).split(markdown) {
        let text = py_strip(block);
        if text.is_empty() {
            continue;
        }
        if let Some(found) = heading.captures(text) {
            let title = py_strip(&found[1]);
            if !title.is_empty() {
                section = title.to_string();
            }
            continue;
        }
        if [">", "- ", "* ", "|", "```", "1. ", "2. ", "3. "]
            .iter()
            .any(|prefix| text.starts_with(prefix))
        {
            continue;
        }
        for sentence in split_after(text, &['.', '!', '?']) {
            let sentence = words(&sentence).collect::<Vec<_>>().join(" ");
            if word.find_iter(&sentence).count() < min_words {
                continue;
            }
            if sentence.ends_with('?') || meta.is_match(&sentence) {
                continue;
            }
            let digest = sha1(format!("{section}|{sentence}").as_bytes());
            let id: String = digest.iter().map(|b| format!("{b:02x}")).collect();
            claims.push(Claim {
                id: format!("claim_{}", &id[..12]),
                section: section.clone(),
                numbers: numbers_of(&sentence),
                citations: citation
                    .find_iter(&sentence)
                    .map(|c| c.as_str().to_string())
                    .collect(),
                text: sentence,
            });
            if claims.len() >= max_claims {
                return claims;
            }
        }
    }
    claims
}

/// `_judge_prompt`: the claim and its first `max_passages` supporting passages.
pub fn judge_prompt(claim_text: &str, support: &[Value], max_passages: usize) -> String {
    let mut lines = vec![
        "Decide whether the passages below agree with the claim.".to_string(),
        "Return JSON only, with this shape:".into(),
        r#"{"verdict": "supported" | "partial" | "contradicted" | "not_found", "reason": "..."}"#
            .into(),
        String::new(),
        format!("Claim: {}", py_strip(claim_text)),
        String::new(),
        "Passages:".into(),
    ];
    for (index, item) in support.iter().take(max_passages).enumerate() {
        let title = py_strip(&first_of(item, &["title"])).to_string();
        let url = py_strip(&first_of(item, &["url"])).to_string();
        let source = py_strip(&first_of(item, &["source_id", "passage_id"])).to_string();
        let source = if source.is_empty() {
            source
        } else {
            format!("({source})")
        };
        let header: Vec<String> = [title, source, url]
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect();
        let line = format!("[{}] {}", index + 1, header.join(" "));
        lines.push(line.trim_end().to_string());
        lines.push(py_strip(&first_of(item, &["text"])).to_string());
    }
    lines.extend([
        String::new(),
        "Use 'contradicted' only when a passage states the opposite of the claim.".into(),
        "Use 'not_found' when the passages do not address the claim.".into(),
        "JSON:".into(),
    ]);
    lines.join("\n")
}

/// `_parse_verdict`: a known verdict out of a model reply, or `None`.
pub fn parse_verdict(reply: &str) -> Option<&'static str> {
    let text = py_strip(reply);
    if text.is_empty() {
        return None;
    }
    let from_json = parse_object(text).and_then(|data| match data.get("verdict") {
        Some(Value::String(verdict)) => Some(verdict.clone()),
        _ => None,
    });
    let verdict = from_json.or_else(|| {
        re!(r#"(?i)["']?verdict["']?\s*[:=]\s*["']?([A-Za-z_]+)"#)
            .captures(text)
            .map(|found| found[1].to_string())
    })?;
    let verdict = py_strip(&verdict).to_lowercase();
    JUDGE_VERDICTS.into_iter().find(|known| *known == verdict)
}

/// A passage that cleared the gates, with its similarity to the claim.
struct Ranked<'a> {
    score: f64,
    passage: &'a Value,
}

/// `audit`: a claim-level report with consensus / single-source / unsupported flags ->
/// `{claims, summary: {claims, consensus, single_source, unsupported, contradicted},
/// passages}`. Texts the embedder rejects are skipped, as in the sidecar.
pub async fn audit(
    markdown: &str,
    passages: &[Value],
    embed: &dyn Embed,
    options: &AuditOptions,
    judge: Option<&dyn Judge>,
) -> Value {
    let claims = extract_claims(markdown, MIN_WORDS, MAX_CLAIMS);
    if claims.is_empty() || passages.is_empty() {
        return json!({
            "claims": [],
            "summary": {"claims": claims.len(), "consensus": 0, "single_source": 0,
                        "unsupported": claims.len(), "contradicted": 0},
            "passages": passages.len(),
        });
    }

    let key_of = |passage: &Value| {
        let source = first_of(passage, &["source_id", "id"]);
        let id = first_of(passage, &["id"]);
        if id.is_empty() {
            source
        } else {
            id
        }
    };
    let mut vectors: HashMap<String, Vec<f32>> = HashMap::new();
    for passage in passages {
        let key = key_of(passage);
        if vectors.contains_key(&key) {
            continue;
        }
        if let Ok(vector) = embed_one(embed, &first_of(passage, &["text"])) {
            vectors.insert(key, vector);
        }
    }

    let mut results = Vec::new();
    let mut summary: HashMap<&str, usize> = HashMap::new();
    for claim in &claims {
        let Ok(claim_vector) = embed_one(embed, &claim.text) else {
            continue;
        };
        let mut ranked: Vec<Ranked> = Vec::new();
        for passage in passages {
            let Some(vector) = vectors.get(&key_of(passage)).filter(|v| !v.is_empty()) else {
                continue;
            };
            let score = f64::from(similarity(&claim_vector, vector));
            let body = first_of(passage, &["text"]);
            if claim.numbers.iter().any(|n| !body.contains(n.as_str())) {
                continue;
            }
            // Embedding similarity alone is fooled by shared topic words ("roof" in a cost
            // claim and a temperature passage): a lexical overlap is the second gate.
            if overlap(&claim.text, &body) < options.min_overlap {
                continue;
            }
            ranked.push(Ranked { score, passage });
        }
        ranked.sort_by(|a, b| b.score.total_cmp(&a.score));
        ranked.truncate(options.top_k);
        let top_score = ranked.first().map_or(0.0, |r| r.score);
        let support: Vec<Value> = ranked
            .iter()
            .filter(|r| r.score >= options.support_threshold)
            .map(|r| {
                let source = first_of(r.passage, &["source_id", "id"]);
                let id = value_or_empty(r.passage, "id");
                json!({
                    "passage_id": if id == json!("") { json!(source) } else { id },
                    "source_id": source,
                    "title": value_or_empty(r.passage, "title"),
                    "url": value_or_empty(r.passage, "url"),
                    "score": round3(r.score),
                    "text": head(&first_of(r.passage, &["text"]), SUPPORT_TEXT_CHARS),
                })
            })
            .collect();
        let sources: HashSet<&str> = support
            .iter()
            .filter_map(|item| item["source_id"].as_str())
            .filter(|source| !source.is_empty())
            .collect();
        let source_count = sources.len();
        let mut verdict = match source_count {
            0 => "unsupported".to_string(),
            1 => "single_source".to_string(),
            _ => "consensus".to_string(),
        };
        if let (Some(judge), false) = (judge, support.is_empty()) {
            if let Some(judged) = judge.judge(claim, &support).await {
                if JUDGE_VERDICTS.contains(&judged.as_str()) {
                    verdict = judged;
                }
            }
        }
        let bucket = ["consensus", "single_source", "unsupported", "contradicted"]
            .into_iter()
            .find(|name| *name == verdict)
            .unwrap_or("unsupported");
        *summary.entry(bucket).or_default() += 1;
        let mut row = claim.to_value();
        if let Some(map) = row.as_object_mut() {
            map.insert("verdict".into(), json!(verdict));
            map.insert("source_count".into(), json!(source_count));
            map.insert("top_score".into(), json!(round3(top_score)));
            map.insert("support".into(), json!(support));
        }
        results.push(row);
    }

    let count = |name: &str| summary.get(name).copied().unwrap_or(0);
    json!({
        "summary": {
            "claims": results.len(),
            "consensus": count("consensus"),
            "single_source": count("single_source"),
            "unsupported": count("unsupported"),
            "contradicted": count("contradicted"),
        },
        "claims": results,
        "passages": passages.len(),
    })
}

/// The passages the run stored for a document: `written:{id}` when it carries a passage
/// list, else `research:{id}`. A missing or unreadable record is no passages.
async fn stored_passages(pool: &SqlitePool, document_id: &str) -> Vec<Value> {
    let read = |result: AppResult<Option<Value>>| {
        result.unwrap_or_else(|error| {
            tracing::warn!(%error, "audit could not read stored passages");
            None
        })
    };
    let written = read(workspace::load_written(pool, document_id).await);
    let has_list = |stored: &Option<Value>| {
        stored
            .as_ref()
            .is_some_and(|s| s.get("passages").is_some_and(Value::is_array))
    };
    let stored = if has_list(&written) {
        written
    } else {
        read(workspace::load_research(pool, document_id).await)
            .filter(truthy)
            .or(written)
    };
    stored
        .as_ref()
        .and_then(|s| s.get("passages"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|item| item.is_object())
        .cloned()
        .collect()
}

/// The sidecar's `_audit`: checks each claim in `text` against the document's stored
/// research passages. With nothing stored the audit still runs and reports every claim as
/// unsupported. A draft under 80 characters is refused; past 40 000 it is cut.
pub async fn audit_document(
    pool: &SqlitePool,
    text: &str,
    document_id: &str,
    embed: &dyn Embed,
    judge: Option<&dyn Judge>,
) -> AppResult<Value> {
    let text = py_strip(text);
    if text.chars().count() < MIN_AUDIT_CHARS {
        return Err(AppError::Validation("text is too short to audit".into()));
    }
    let text = head(text, MAX_AUDIT_CHARS);
    let document_id = py_strip(document_id);
    let passages = if document_id.is_empty() {
        Vec::new()
    } else {
        stored_passages(pool, document_id).await
    };
    Ok(audit(&text, &passages, embed, &AuditOptions::default(), judge).await)
}

#[cfg(test)]
mod tests;
