//! Parity with the engine's own deterministic helpers: the query builders, the
//! entity and question checks, page extraction, hit filtering, the payload
//! helpers and what a model reply is read as. `parity_cases.json` holds what the
//! real `ResearchEngine` and `Agent` methods return for the inputs in `gen_cases.py`.

use serde_json::{json, Value};

use super::assess::Assessment;
use super::crawl::{source_key, unique_pdf_count, usable_pdf};
use super::entity::{
    attested_entity, entity_confirmed, entity_in_text, entity_tokens, is_proper_name,
    prompt_comparison, shares_subject, usable_entity,
};
use super::fetch::{page_text, MIN_PDF_TEXT};
use super::parity_tests::{rows, same, section, str_of, BagEmbed};
use super::queries::{
    anchor, coverage_queries, dork_queries, gap_queries, looks_like_document, pdf_rescue_queries,
    ranked_terms, usable_query,
};
use super::questions::{
    clean_questions, first_question, is_informative, question_key, research_fact_rule,
};
use super::text::{head, parse_json_like};
use super::types::{OracleDecision, Page, Plan, Scholarly, ScoutReport, SearchHit};
use super::{
    evidence_of, merge_gap_research, research_note, section_research_needs, source_rows,
    ResearchEngine, ResearchOptions,
};
use crate::llm::tests::{chat_reply, provider, provider_server};

fn engine_cases() -> &'static Value {
    section("engine")
}

/// Python's `str(value or "")` for a JSON value.
fn text_of(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn hits_of(rows: &Value) -> Vec<SearchHit> {
    rows.as_array()
        .unwrap()
        .iter()
        .map(|hit| SearchHit::from_value(hit).expect("a hit"))
        .collect()
}

fn strings(value: &Value) -> Vec<String> {
    value.as_array().unwrap().iter().map(text_of).collect()
}

/// Python's `int(value)` for the values pages carry as a year; `None` where it raises.
fn year_of(value: &Value) -> Option<i64> {
    match value {
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

/// A fixture page dict as the Rust record: the scholarly fields only when the dict has them.
fn page_of(value: &Value) -> Page {
    let text = |key: &str| value[key].as_str().unwrap_or_default().to_string();
    let scholarly = ["doi", "year", "venue"]
        .iter()
        .any(|key| value.get(key).is_some())
        .then(|| Scholarly {
            doi: text("doi"),
            year: year_of(&value["year"]),
            venue: text("venue"),
        });
    Page {
        level: value["level"].as_i64().unwrap_or(0),
        query: text("query"),
        title: text("title"),
        url: text("url"),
        snippet: text("snippet"),
        text: text("text"),
        is_pdf: value["is_pdf"].as_bool().unwrap_or(false),
        ocr: value["ocr"].as_bool().unwrap_or(false),
        ocr_error: text("ocr_error"),
        content_type: text("content_type"),
        scholarly,
    }
}

#[test]
fn query_building_matches_python() {
    let cases = engine_cases();
    for case in rows(&cases["usable_query"]) {
        same(
            &format!("usable_query {case}"),
            &json!(usable_query(&text_of(&case["query"]))),
            &case["result"],
        );
    }
    for case in rows(&cases["anchor"]) {
        let got = anchor(str_of(&case["query"]), str_of(&case["entity"]));
        same(&format!("anchor {case}"), &json!(got), &case["result"]);
    }
    for case in rows(&cases["coverage_queries"]["cases"]) {
        let pages: Vec<Page> = cases["coverage_queries"]["pages"][str_of(&case["pages"])]
            .as_array()
            .unwrap()
            .iter()
            .map(page_of)
            .collect();
        let got = coverage_queries(
            str_of(&case["concept"]),
            &pages,
            str_of(&case["prompt"]),
            str_of(&case["entity"]),
            case["limit"].as_u64().unwrap() as usize,
        );
        same(
            &format!("coverage_queries {case}"),
            &json!(got),
            &case["result"],
        );
    }
    for case in rows(&cases["dork"]) {
        let got = dork_queries(
            &strings(&case["queries"]),
            str_of(&case["concept"]),
            case["enabled"].as_bool().unwrap(),
            case["cap"].as_u64().unwrap() as usize,
        );
        same(
            &format!("dork_queries {case}"),
            &json!(got),
            &case["result"],
        );
    }
    for case in rows(&cases["pdf_rescue"]) {
        let got = pdf_rescue_queries(
            &strings(&case["plan"]),
            str_of(&case["entity"]),
            str_of(&case["concept"]),
            case["attempt"].as_u64().unwrap() as usize,
        );
        same(
            &format!("pdf_rescue_queries {case}"),
            &json!(got),
            &case["result"],
        );
    }
    for case in rows(&cases["gap"]["ranked"]) {
        same(
            &format!("ranked_terms {case}"),
            &json!(ranked_terms(&strings(&case["terms"]))),
            &case["result"],
        );
    }
    for case in rows(&cases["gap"]["queries"]) {
        let got = gap_queries(
            &strings(&case["terms"]),
            str_of(&case["entity"]),
            case["limit"].as_u64().unwrap() as usize,
            case["per"].as_u64().map(|n| n as usize),
        );
        same(&format!("gap_queries {case}"), &json!(got), &case["result"]);
    }
    for case in rows(&cases["documents"]) {
        let hit = SearchHit {
            title: text_of(&case["hit"]["title"]),
            url: text_of(&case["hit"]["url"]),
            snippet: text_of(&case["hit"]["snippet"]),
        };
        same(
            &format!("looks_like_document {case}"),
            &json!(looks_like_document(&hit)),
            &case["result"],
        );
    }
}

#[test]
fn entity_checks_match_python() {
    let entity = &engine_cases()["entity"];
    for case in rows(&entity["tokens"]) {
        same(
            &format!("entity_tokens {case}"),
            &json!(entity_tokens(str_of(&case["entity"]))),
            &case["result"],
        );
    }
    for case in rows(&entity["confirmed"]) {
        let hits = hits_of(&case["hit_rows"]);
        same(
            &format!("entity_confirmed {} / {}", case["entity"], case["hits"]),
            &json!(entity_confirmed(str_of(&case["entity"]), &hits)),
            &case["result"],
        );
    }
    for case in rows(&entity["attested"]) {
        same(
            &format!("attested_entity {}", case["hits"]),
            &json!(attested_entity(&hits_of(&case["hit_rows"]))),
            &case["result"],
        );
    }
    for case in rows(&entity["proper_name"]) {
        same(
            &format!("is_proper_name {case}"),
            &json!(is_proper_name(str_of(&case["entity"]))),
            &case["result"],
        );
    }
    for case in rows(&entity["usable"]) {
        same(
            &format!("usable_entity {case}"),
            &json!(usable_entity(str_of(&case["text"]))),
            &case["result"],
        );
    }
    for case in rows(&entity["in_text"]) {
        same(
            &format!("entity_in_text {case}"),
            &json!(entity_in_text(
                str_of(&case["entity"]),
                str_of(&case["text"])
            )),
            &case["result"],
        );
    }
    for case in rows(&entity["shares"]) {
        let texts = strings(&case["texts"]);
        let refs: Vec<&str> = texts.iter().map(String::as_str).collect();
        same(
            &format!("shares_subject {case}"),
            &json!(shares_subject(str_of(&case["phrase"]), &refs)),
            &case["result"],
        );
    }
    for case in rows(&entity["comparison"]) {
        let got = prompt_comparison(
            str_of(&case["entity"]),
            str_of(&case["concept"]),
            str_of(&case["prompt"]),
        );
        same(&format!("prompt_comparison {case}"), &got, &case["result"]);
    }
}

#[test]
fn question_checks_match_python() {
    let questions = &engine_cases()["questions"];
    for case in rows(&questions["rule"]) {
        same(
            &format!("question rule {case}"),
            &json!(research_fact_rule(str_of(&case["question"]))),
            &case["result"],
        );
    }
    for case in rows(&questions["informative"]) {
        same(
            &format!("is_informative {case}"),
            &json!(is_informative(&text_of(&case["value"]))),
            &case["result"],
        );
    }
    for case in rows(&questions["first"]) {
        same(
            &format!("first_question {case}"),
            &json!(first_question(str_of(&case["text"]))),
            &case["result"],
        );
    }
    for case in rows(&questions["key"]) {
        same(
            &format!("question_key {case}"),
            &json!(question_key(str_of(&case["question"]))),
            &case["result"],
        );
    }
    for case in rows(&questions["clean"]) {
        same(
            &format!("clean_questions {case}"),
            &json!(clean_questions(&strings(&case["questions"]), 3)),
            &case["result"],
        );
    }
}

#[test]
fn page_extraction_matches_python() {
    for case in rows(&engine_cases()["page_text"]) {
        let got = head(&page_text(str_of(&case["html"])), 8000);
        same(
            &format!(
                "page text of {:?} at {}",
                head(str_of(&case["html"]), 80),
                case["path"]
            ),
            &json!(got),
            &case["text"],
        );
        assert_eq!(case["fetch"]["is_pdf"], false);
    }
}

#[test]
fn hit_filtering_matches_python() {
    let provider = provider("http://127.0.0.1:1", "openai_chat");
    let embedder = BagEmbed;
    for case in rows(&engine_cases()["filter"]) {
        let options = ResearchOptions {
            min_pdf_sources: Some(0),
            ..ResearchOptions::default()
        };
        let mut engine = ResearchEngine::new(&provider, Some(&embedder), options);
        engine.min_hit_relevance = case["relevance"].as_f64().unwrap();
        let kept = engine.filter_hits(str_of(&case["query"]), hits_of(&case["hit_rows"]));
        let got: Vec<Value> = kept.iter().map(SearchHit::to_value).collect();
        same(
            &format!(
                "filter_hits {} / {} / {}",
                case["query"], case["hits"], case["relevance"]
            ),
            &json!(got),
            &case["result"],
        );
    }
}

#[test]
fn source_rows_and_pdf_counts_match_python() {
    let case = &section("passages")["source_rows"];
    let pages: Vec<Page> = case["pages"]
        .as_array()
        .unwrap()
        .iter()
        .map(page_of)
        .collect();
    let (sources, passages) = source_rows(&pages);
    same("source rows", &json!(sources), &case["sources"]);
    same("passage rows", &json!(passages), &case["passages"]);
    same(
        "source keys",
        &json!(pages.iter().map(source_key).collect::<Vec<_>>()),
        &case["keys"],
    );
    same(
        "usable pdfs",
        &json!(pages
            .iter()
            .map(|p| usable_pdf(p, MIN_PDF_TEXT))
            .collect::<Vec<_>>()),
        &case["usable_pdf"],
    );
    same(
        "unique pdfs",
        &json!(unique_pdf_count(&pages)),
        &case["unique_pdfs"],
    );
}

fn assessment_of(value: &Value) -> Assessment {
    Assessment {
        quality: value["quality"].as_f64().unwrap(),
        relevant_pages: value["relevant_pages"].as_u64().unwrap() as usize,
        scored: value["scored"].as_u64().unwrap() as usize,
        ..Assessment::default()
    }
}

#[test]
fn the_payload_helpers_match_python() {
    let cases = engine_cases();
    for case in rows(&cases["needs_rescue"]) {
        same(
            &format!("needs_rescue {case}"),
            &json!(assessment_of(&case["assessment"])
                .needs_rescue(case["min_quality"].as_f64().unwrap())),
            &case["result"],
        );
    }
    let merge = &cases["merge"];
    let pages: Vec<Page> = merge["pages"]
        .as_array()
        .unwrap()
        .iter()
        .map(page_of)
        .collect();
    let merged = merge_gap_research(
        &merge["research"],
        &pages,
        "the corpus",
        &assessment_of(&merge["assessment"]),
        0.35,
        6,
    );
    same("merge_gap_research", &merged, &merge["merged"]);
    same("evidence_of", &evidence_of(&merged), &merge["evidence"]);
    same(
        "evidence_of {}",
        &evidence_of(&json!({})),
        &merge["evidence_empty"],
    );
    for case in rows(&merge["notes"]) {
        same(
            &format!("research_note {case}"),
            &json!(research_note(&case["research"])),
            &case["result"],
        );
    }
    for case in rows(&merge["effort"]) {
        let got = ResearchOptions::for_variant(&text_of(&case["variant"]));
        let defaults = ResearchOptions::default();
        let python = case["result"].as_object().unwrap();
        for (key, rust, default) in [
            (
                "max_iterations",
                got.max_iterations,
                defaults.max_iterations,
            ),
            (
                "pages_per_query",
                got.pages_per_query,
                defaults.pages_per_query,
            ),
            (
                "max_pages_total",
                got.max_pages_total,
                defaults.max_pages_total,
            ),
            (
                "max_question_rounds",
                got.max_question_rounds,
                defaults.max_question_rounds,
            ),
        ] {
            let want = python
                .get(key)
                .and_then(Value::as_u64)
                .map_or(default, |n| n as usize);
            assert_eq!(rust, want, "effort {case}: {key}");
        }
    }
}

#[test]
fn model_replies_are_read_like_python_reads_them() {
    let cases = engine_cases();
    for case in rows(&cases["plans"]) {
        let got = parse_json_like(str_of(&case["reply"]))
            .and_then(|map| Plan::from_reply(&map))
            .map(|plan| plan.to_value());
        same(&format!("plan {case}"), &json!(got), &case["result"]);
    }
    for case in rows(&cases["scout"]) {
        let got = ScoutReport::from_reply(str_of(&case["reply"]));
        let want = &case["result"];
        let label = format!("scout {case}");
        same(&label, &json!(got.status), &want["status"]);
        same(&label, &json!(got.summary), &want["summary"]);
        same(&label, &json!(got.questionnaire), &want["questionnaire"]);
    }
    for case in rows(&cases["oracle"]) {
        same(
            &format!("oracle {case}"),
            &json!(OracleDecision::from_reply(str_of(&case["reply"])).next_queries),
            &case["result"]["next_queries"],
        );
    }
}

#[test]
fn the_persona_prompts_are_the_pythons_word_for_word() {
    let prompts =
        serde_json::from_str::<Value>(include_str!("../../tests/fixtures/research/prompts.json"))
            .unwrap();
    assert_eq!(
        super::prompts::PLAN_SYSTEM,
        prompts["plan"].as_str().unwrap()
    );
    assert_eq!(
        super::prompts::ENTITY_SYSTEM,
        prompts["entity"].as_str().unwrap()
    );
    assert_eq!(
        super::prompts::SCOUT_SYSTEM,
        prompts["scout"].as_str().unwrap()
    );
    assert_eq!(
        super::prompts::ORACLE_SYSTEM,
        prompts["oracle"].as_str().unwrap()
    );
}

#[tokio::test]
async fn section_needs_match_python() {
    for case in rows(&engine_cases()["needs"]) {
        let (base, seen) = provider_server(vec![(200, chat_reply(str_of(&case["reply"])))]);
        let provider = provider(&base, "openai_chat");
        let sections = case["sections"].as_array().unwrap();
        let got = section_research_needs(&provider, sections, "Rome 1962")
            .await
            .expect("needs");
        let label = format!("{} / {}", case["sections"], case["reply"]);
        same(&format!("needs {label}"), &got, &case["result"]);
        let prompts: Vec<Value> = seen
            .try_iter()
            .map(|body| body["messages"][1]["content"].clone())
            .collect();
        same(
            &format!("needs prompt {label}"),
            &json!(prompts),
            &case["prompts"],
        );
    }
}
