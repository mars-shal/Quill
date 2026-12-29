//! What the pipeline does with a research payload: the rows verification reads,
//! the writer's note for a thin corpus, the evidence numbers the write gate
//! reads, the rebuild after a gap round, and the needs-analysis that decides
//! what a failed section should search for (`_source_rows`, `_research_note`,
//! `_evidence_of`, `_merge_gap_research`, `_section_research_needs`).

use std::collections::HashSet;

use serde_json::{json, Value};

use super::assess::Assessment;
use super::crawl::{source_key, unique_pdf_count};
use super::passages::{build_passages, Passage, Source};
use super::personas;
use super::text::{parse_json_like, str_of};
use super::types::Page;
use crate::chat::ResolvedProvider;
use crate::error::AppResult;
use crate::verify::py_strip;

/// `corpus_from_pages`: a corpus in the format `run` builds one in, one
/// `[title] snippet` block per page, blank-line separated.
///
/// `drift` reads the corpus the writer receives, so `run` assembles it with this
/// same shape.
pub fn corpus_from_pages(pages: &[Page]) -> String {
    pages
        .iter()
        .map(|p| format!("[{}] {}\n{}", p.title, p.snippet, p.text))
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// `_source_rows`: stable source and passage rows for verification. A page with
/// neither a DOI nor a URL has no identity and is skipped; so is a second page
/// of an already seen source.
pub fn source_rows(pages: &[Page]) -> (Vec<Value>, Vec<Value>) {
    let mut sources = Vec::new();
    let mut passages = Vec::new();
    let mut seen = HashSet::new();
    for page in pages {
        let scholarly = page.scholarly.clone().unwrap_or_default();
        let Ok(source) = Source::build(
            &page.url,
            &scholarly.doi,
            &page.title,
            if page.is_pdf { "pdf" } else { "web" },
            page.is_pdf,
            page.ocr,
            &scholarly.venue,
            scholarly.year,
            &page.text,
        ) else {
            continue;
        };
        if !seen.insert(source_key(page)) {
            continue;
        }
        sources.push(source.to_value(false));
        passages.extend(build_passages(&source, 1200).iter().map(Passage::to_value));
    }
    (sources, passages)
}

/// `_research_note`: the writer's instruction for a thin corpus, or nothing.
pub fn research_note(research: &Value) -> String {
    if research["low_research"] != json!(true) {
        return String::new();
    }
    let quality = research["quality"].as_f64().unwrap_or(0.0);
    format!(
        "RESEARCH WARNING: the gathered sources were off-topic or too thin (quality {quality:?}). \
         Rely only on what is actually supported below. Where evidence is missing, state the \
         uncertainty explicitly instead of inventing detail, and keep claims narrow."
    )
}

/// `_evidence_of`: the evidence numbers the write gate reads, from a research payload.
pub fn evidence_of(research: &Value) -> Value {
    let number = |key: &str| research["evidence"][key].as_i64().unwrap_or(0);
    json!({
        "corpus_chars": str_of(research, "corpus").unwrap_or_default().chars().count(),
        "relevant_pages": research["relevant_pages"].as_i64().unwrap_or(0),
        "quality": research["quality"].as_f64().unwrap_or(0.0),
        "page_titles": research["pages"]
            .as_array()
            .map(|pages| pages.iter().map(|p| json!(str_of(p, "title").unwrap_or_default())).collect::<Vec<_>>())
            .unwrap_or_default(),
        "pdf_sources": number("pdf_sources"),
        "source_count": number("source_count"),
        "passage_count": number("passage_count"),
    })
}

/// `_merge_gap_research`: the research payload rebuilt after a gap round adds
/// pages.
///
/// The first-pass payload keeps DOI, year and venue only in `sources`, so the
/// merged rows are rebuilt from the pages themselves: copying the old source
/// rows would leave the rewritten sections citing papers the reference list and
/// claim audit cannot see.
pub fn merge_gap_research(
    research: &Value,
    pages: &[Page],
    corpus: &str,
    assessment: &Assessment,
    min_quality: f64,
    min_pdf_sources: usize,
) -> Value {
    let (sources, passages) = source_rows(pages);
    let rows: Vec<Value> = pages
        .iter()
        .map(|p| {
            let scholarly = p.scholarly.clone().unwrap_or_default();
            json!({
                "level": p.level, "query": p.query, "title": p.title, "url": p.url,
                "snippet": p.snippet, "chars": p.text.chars().count(),
                "doi": scholarly.doi, "year": scholarly.year, "venue": scholarly.venue,
                "is_pdf": p.is_pdf, "ocr": p.ocr,
            })
        })
        .collect();
    let mut merged = research.clone();
    let evidence = json!({
        "pdf_sources": unique_pdf_count(pages),
        "pdf_pages": pages.iter().filter(|p| p.is_pdf).count(),
        "source_count": sources.len(),
        "passage_count": passages.len(),
        "min_pdf_sources": min_pdf_sources,
    });
    if let Some(map) = merged.as_object_mut() {
        map.insert("pages".into(), json!(rows));
        map.insert("sources".into(), json!(sources));
        map.insert("passages".into(), json!(passages));
        map.insert("evidence".into(), evidence);
        map.insert("corpus".into(), json!(corpus));
        map.insert("quality".into(), json!(assessment.quality));
        map.insert("relevant_pages".into(), json!(assessment.relevant_pages));
        map.insert(
            "low_research".into(),
            json!(assessment.needs_rescue(min_quality)),
        );
    }
    merged
}

/// `_section_research_needs`: what must be known to write each failing section,
/// as search queries.
///
/// This is the pre-write step a placeholder is asking for: work out what a
/// reader would need (the bid itself, the planning decision it drove, the
/// reaction) and research those, rather than guessing from word overlap with a
/// corpus that may be about something else entirely. Returns
/// `{"queries": [...], "needs": [{"section", "must_establish"}]}`.
pub async fn section_research_needs(
    provider: &ResolvedProvider,
    sections: &[Value],
    concept: &str,
) -> AppResult<Value> {
    if sections.is_empty() {
        return Ok(json!({"queries": [], "needs": []}));
    }
    let listed = sections
        .iter()
        .enumerate()
        .map(|(i, section)| {
            let claim = str_of(section, "claim")
                .filter(|c| !c.is_empty())
                .unwrap_or("(none recorded)");
            format!(
                "{}. TITLE: {}\n   THIS SECTION MUST ESTABLISH: {claim}",
                i + 1,
                str_of(section, "title").unwrap_or_default()
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    let prompt = format!(
        "SUBJECT: {concept}\n\nThese sections of a thesis could not be written from the evidence \
         gathered so far:\n{listed}\n\nFor each, list what a researcher would need to find in \
         order to write it: the specific facts, decisions, dates, actors or arguments that \
         section must establish. Do not write the section.\nRespond with JSON only:\n\
         {{\"needs\": [{{\"section\": \"<title>\", \"must_establish\": [\"<fact>\", \"<fact>\"]}}]}}"
    );
    let reply = personas::model(provider, &prompt, "").await?;
    let parsed = parse_json_like(&reply);
    let mut queries: Vec<String> = Vec::new();
    let mut clean: Vec<Value> = Vec::new();
    for entry in parsed
        .as_ref()
        .and_then(|map| map.get("needs"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|entry| entry.is_object())
    {
        let facts: Vec<String> = entry["must_establish"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|fact| {
                py_strip(
                    &fact
                        .as_str()
                        .map_or_else(|| fact.to_string(), str::to_string),
                )
                .to_string()
            })
            .filter(|fact| !fact.is_empty())
            .collect();
        if facts.is_empty() {
            continue;
        }
        for fact in &facts {
            // A fact plus the subject beats the bare fact, which is often too
            // generic to retrieve anything.
            let query = py_strip(&format!("{fact} {concept}")).to_string();
            if !queries.contains(&query) {
                queries.push(query);
            }
        }
        clean.push(json!({
            "section": entry.get("section").cloned().unwrap_or_else(|| json!("")),
            "must_establish": facts,
        }));
    }
    Ok(json!({"queries": queries, "needs": clean}))
}
