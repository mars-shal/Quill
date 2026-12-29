//! The generation ledger: one metadata record per long-form run (`utilis/generations.py` and
//! `Task._record_generation`).
//!
//! The record is deliberately metadata only. It answers what ran, on which model, how long each
//! stage took, what evidence it had and how much it produced, without copying the reader's
//! prompt or document anywhere: the prompt is a SHA-256 and a length, with a short preview only
//! when `QUILL_TELEMETRY_PROMPT` is set. The record is a plain value; storing it (the local
//! JSONL ledger, the Convex mirror) is the caller's business, and a failed store must never
//! fail the run.

use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

use super::num_int;
use crate::style::round_to;
use crate::verify::is_word;

/// `_FIELD_ALIASES`: the pipeline's snake_case names, as the Convex validators spell them.
const FIELD_ALIASES: [(&str, &str); 28] = [
    ("document_id", "documentId"),
    ("session_id", "sessionId"),
    ("prompt_chars", "promptChars"),
    ("prompt_sha256", "promptSha256"),
    ("prompt_preview", "promptPreview"),
    ("total_ms", "totalMs"),
    ("research_ms", "researchMs"),
    ("writing_ms", "writingMs"),
    ("corpus_chars", "corpusChars"),
    ("relevant_pages", "relevantPages"),
    ("low_research", "lowResearch"),
    ("prompt_tokens", "promptTokens"),
    ("completion_tokens", "completionTokens"),
    ("pdf_sources", "pdfSources"),
    ("source_count", "sourceCount"),
    ("passage_count", "passageCount"),
    ("claim_count", "claimCount"),
    ("consensus_claims", "consensusClaims"),
    ("single_source_claims", "singleSourceClaims"),
    ("unsupported_claims", "unsupportedClaims"),
    ("contradicted_claims", "contradictedClaims"),
    ("citations_total", "citationsTotal"),
    ("citations_verified", "citationsVerified"),
    ("citations_probable", "citationsProbable"),
    ("citations_not_found", "citationsNotFound"),
    ("citations_retracted", "citationsRetracted"),
    ("high_impact_refs", "highImpactRefs"),
    ("dangling_citations", "danglingCitations"),
];

/// `record_generation`: the record of one run.
///
/// `prompt` is never copied into the record, only hashed. `metrics` become top-level fields
/// (snake_case names are translated to the camelCase the backend validates); a `None` value
/// is left out and a float is rounded to three places. `run_id` defaults to a fresh id.
pub fn record_generation(
    prompt: &str,
    run_id: Option<&str>,
    metrics: Vec<(&str, Option<Value>)>,
) -> Value {
    let created_at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64);
    let version =
        std::env::var("QUILL_APP_VERSION").unwrap_or_else(|_| env!("CARGO_PKG_VERSION").into());
    let mut payload: Map<String, Value> = Map::new();
    let mut put = |key: &str, value: Value| {
        payload.insert(key.to_string(), value);
    };
    put(
        "runId",
        json!(run_id
            .filter(|id| !id.is_empty())
            .map_or_else(|| uuid::Uuid::new_v4().simple().to_string(), str::to_string)),
    );
    put("createdAt", json!(created_at));
    put("source", json!("quill"));
    put("appVersion", json!(version));
    // Defaults keep a partial caller ingestible; the pipeline supplies the real numbers.
    put("task", json!("WRITE"));
    put("provider", json!(""));
    put("model", json!(""));
    put("status", json!("unknown"));
    for key in [
        "totalMs",
        "researchMs",
        "writingMs",
        "corpusChars",
        "sources",
        "relevantPages",
        "words",
        "sections",
        "placeholders",
        "promptTokens",
        "completionTokens",
    ] {
        put(key, json!(0));
    }
    put("quality", json!(0.0));
    put("lowResearch", json!(false));
    put("promptChars", json!(prompt.chars().count()));
    put(
        "promptSha256",
        json!(format!("{:x}", Sha256::digest(prompt.as_bytes()))),
    );
    let preview = std::env::var("QUILL_TELEMETRY_PROMPT")
        .map(|v| {
            matches!(
                v.trim().to_lowercase().as_str(),
                "1" | "true" | "yes" | "on"
            )
        })
        .unwrap_or(false);
    if preview {
        put(
            "promptPreview",
            json!(prompt.chars().take(280).collect::<String>()),
        );
    }
    for (key, value) in metrics {
        let Some(mut value) = value else { continue };
        let key = FIELD_ALIASES
            .iter()
            .find(|(from, _)| *from == key)
            .map_or(key, |(_, to)| *to);
        if let Some(x) = value.as_f64().filter(|_| value.is_f64()) {
            value = json!(round_to(x, 3));
        }
        put(key, value);
    }
    Value::Object(payload)
}

fn count_in(block: Option<&Value>, key: &str) -> i64 {
    block
        .filter(|b| b.is_object())
        .map_or(0, |b| num_int(b.get(key)))
}

/// What the ledger needs of a run besides its result.
#[derive(Debug, Clone, Default)]
pub struct RunFacts {
    pub prompt: String,
    pub document_id: String,
    /// The provider's protocol and model, as the record names them.
    pub provider: String,
    pub model: String,
    /// Wall-clock time of the whole run.
    pub total_ms: i64,
    /// Tokens the run spent, from the day's usage before and after.
    pub prompt_tokens: i64,
    pub completion_tokens: i64,
}

/// `Task._record_generation`: the ledger record of a write that finished with `result` (the
/// payload `_write` returns), raised `error`, or neither. A run that raises, returns a blocked
/// result or ends in a halt stub is still a generation and is recorded.
///
/// The status is `error`, `blocked`, `halted` (a halt stub, or no section written) or `done`.
pub fn write_record(facts: &RunFacts, result: Option<&Value>, error: Option<&str>) -> Value {
    let empty = json!({});
    let payload = result.filter(|r| r.is_object()).unwrap_or(&empty);
    let text = |key: &str| crate::prose::py_str_or_empty(payload.get(key));
    let markdown = text("markdown");
    let gate = payload.get("write_gate");
    let written = count_in(gate, "written");
    let halted = markdown.trim_start().starts_with("# Generation Halted")
        || markdown.contains("THIS RUN PRODUCED NO CONTENT");
    let failure = error.filter(|e| !e.is_empty());
    let status = if failure.is_some() {
        "error"
    } else if !text("error").is_empty() || !text("blocked").is_empty() {
        "blocked"
    } else if halted || (gate.is_some_and(crate::verify::truthy) && written == 0) {
        "halted"
    } else {
        "done"
    };

    let timings = payload.get("timings");
    let evidence = payload.get("research_evidence");
    let claims = payload
        .get("claim_audit")
        .filter(|c| c.is_object())
        .and_then(|c| c.get("summary"));
    let citations = payload
        .get("citations")
        .filter(|c| c.is_object())
        .and_then(|c| c.get("summary"));
    let reason: String = failure
        .map(str::to_string)
        .or_else(|| Some(text("error")).filter(|e| !e.is_empty()))
        .or_else(|| Some(text("blocked")).filter(|e| !e.is_empty()))
        .unwrap_or_default()
        .chars()
        .take(1000)
        .collect();
    let int = |n: i64| Some(json!(n));
    let session = payload
        .get("session_id")
        .filter(|v| crate::verify::truthy(v));
    let run_id = session.map(crate::prose::py_str);
    let words = markdown
        .chars()
        .fold((0, false), |(count, in_word), c| {
            match (is_word(c), in_word) {
                (true, false) => (count + 1, true),
                (true, true) => (count, true),
                _ => (count, false),
            }
        })
        .0;
    let list_len = |block: Option<&Value>, key: &str| {
        block
            .and_then(|b| b.get(key))
            .and_then(Value::as_array)
            .map_or(0, Vec::len) as i64
    };

    record_generation(
        &facts.prompt,
        run_id.as_deref(),
        vec![
            ("task", Some(json!("WRITE"))),
            ("document_id", Some(json!(facts.document_id))),
            ("session_id", session.cloned()),
            ("title", payload.get("title").cloned()),
            ("provider", Some(json!(facts.provider))),
            ("model", Some(json!(facts.model))),
            ("status", Some(json!(status))),
            ("error", (!reason.is_empty()).then(|| json!(reason))),
            ("totalMs", int(facts.total_ms)),
            ("researchMs", int(count_in(timings, "research_ms"))),
            ("writingMs", int(count_in(timings, "writing_ms"))),
            (
                "corpusChars",
                int(text("research_corpus").chars().count() as i64),
            ),
            (
                "sources",
                int(payload
                    .get("research_pages")
                    .and_then(Value::as_array)
                    .map_or(0, Vec::len) as i64),
            ),
            (
                "relevantPages",
                int(num_int(payload.get("research_relevant_pages"))),
            ),
            (
                "quality",
                Some(json!(super::num_float(payload.get("research_quality")))),
            ),
            (
                "lowResearch",
                Some(json!(payload
                    .get("low_research")
                    .is_some_and(crate::verify::truthy))),
            ),
            ("words", int(words)),
            ("sections", int(written)),
            ("placeholders", int(count_in(gate, "placeholder"))),
            ("promptTokens", int(facts.prompt_tokens)),
            ("completionTokens", int(facts.completion_tokens)),
            ("pdf_sources", int(count_in(evidence, "pdf_sources"))),
            ("source_count", int(count_in(evidence, "source_count"))),
            ("passage_count", int(count_in(evidence, "passage_count"))),
            ("claim_count", int(count_in(claims, "claims"))),
            ("consensus_claims", int(count_in(claims, "consensus"))),
            (
                "single_source_claims",
                int(count_in(claims, "single_source")),
            ),
            ("unsupported_claims", int(count_in(claims, "unsupported"))),
            ("contradicted_claims", int(count_in(claims, "contradicted"))),
            ("citations_total", int(count_in(citations, "total"))),
            ("citations_verified", int(count_in(citations, "verified"))),
            ("citations_probable", int(count_in(citations, "probable"))),
            ("citations_not_found", int(count_in(citations, "not_found"))),
            ("citations_retracted", int(count_in(citations, "retracted"))),
            ("high_impact_refs", int(count_in(citations, "high_impact"))),
            (
                "dangling_citations",
                int(list_len(citations, "dangling_citations")),
            ),
        ],
    )
}
