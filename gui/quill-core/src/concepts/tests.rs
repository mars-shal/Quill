//! Parity with `components/conceptEngine.py` and the Sage / MergeConcepts personas of
//! `utilis/model.py`: `tests/fixtures/concepts/` holds what the real Python made of the
//! inputs listed in `gen_cases.py`, with the MiniLM vectors it embedded them with. The
//! model is a mock OpenAI-compatible server that replays the Python's replies in order and
//! hands every request back, so prompts are compared as well as results.

use std::collections::HashMap;
use std::sync::mpsc::Receiver;

use serde_json::{json, Value};
use sqlx::SqlitePool;

use super::*;
use crate::llm::tests::{chat_reply, provider, provider_server};

const VECTORS: &str = include_str!("../../tests/fixtures/concepts/vectors.json");

/// An embedder that answers with the vectors the Python embedder gave each text, so no
/// ONNX model is needed. A text it was not given is a failing test.
pub(crate) struct FixtureEmbed(HashMap<String, Vec<f32>>);

impl FixtureEmbed {
    pub(crate) fn new(json: &str) -> Self {
        let vectors: HashMap<String, Vec<f64>> =
            serde_json::from_str(json).expect("vectors.json is valid");
        Self(
            vectors
                .into_iter()
                .map(|(text, v)| (text, v.into_iter().map(|x| x as f32).collect()))
                .collect(),
        )
    }
}

impl FixtureEmbed {
    /// The vector the Python embedder gave `text`.
    pub(crate) fn get(&self, text: &str) -> Option<&Vec<f32>> {
        self.0.get(text)
    }
}

impl Embed for FixtureEmbed {
    fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, String> {
        texts
            .iter()
            .map(|text| {
                self.0
                    .get(text)
                    .cloned()
                    .ok_or_else(|| format!("no fixture vector for {text:?}"))
            })
            .collect()
    }
}

/// A provider with the thinking and writing models the fixtures name.
pub(crate) fn mock_provider(base: &str) -> ResolvedProvider {
    let mut provider = provider(base, "openai_chat");
    provider.thinking_model = "think-model".into();
    provider.writing_model = "write-model".into();
    provider
}

/// A mock provider that answers with the replies the Python's model calls got, in order
/// (a call that raised there is a 400 here).
pub(crate) fn replay(calls: &Value) -> (ResolvedProvider, Receiver<Value>) {
    let replies = calls
        .as_array()
        .expect("calls")
        .iter()
        .map(|call| match call["error"].as_str() {
            Some(message) => (400, json!({"error": {"message": message}}).to_string()),
            None => (200, chat_reply(call["reply"].as_str().expect("a reply"))),
        })
        .collect();
    let (base, requests) = provider_server(replies);
    (mock_provider(&base), requests)
}

/// Every request the engine made equals the call the Python made: same model, system
/// prompt (before the language rule) and prompt, in the same order, and no extra call.
pub(crate) fn assert_calls(label: &str, requests: &Receiver<Value>, calls: &Value) {
    let seen: Vec<Value> = requests.try_iter().collect();
    let calls = calls.as_array().expect("calls");
    assert_eq!(seen.len(), calls.len(), "{label}: number of model calls");
    for (at, (request, call)) in seen.iter().zip(calls).enumerate() {
        let system = request["messages"][0]["content"].as_str().unwrap();
        let want = call["system"].as_str().unwrap();
        assert!(
            system.starts_with(want) && system[want.len()..].starts_with("\n\nLANGUAGE:"),
            "{label}: call {at} system prompt\n  rust:   {system:?}\n  python: {want:?}"
        );
        assert_eq!(
            request["messages"][1]["content"], call["prompt"],
            "{label}: call {at} prompt"
        );
        assert_eq!(request["model"], call["model"], "{label}: call {at} model");
        match call["temperature"].as_f64() {
            Some(want) => assert!(
                (request["temperature"].as_f64().unwrap() - want).abs() < 1e-6,
                "{label}: call {at} temperature"
            ),
            None => assert!(
                request.get("temperature").is_none(),
                "{label}: call {at} temperature"
            ),
        }
    }
}

/// Compares two JSON values, naming where they first differ. Numbers compare by value; a
/// key listed in `tolerant` may differ by that much (a float32 similarity rounds the other
/// way at the last decimal).
pub(crate) fn same(label: &str, got: &Value, want: &Value, tolerant: &[(&str, f64)]) {
    check(label, "", got, want, tolerant);
}

fn check(label: &str, path: &str, got: &Value, want: &Value, tolerant: &[(&str, f64)]) {
    let mismatch = |why: &str| {
        panic!("{label} at {path:?}: {why}\n  rust:   {got}\n  python: {want}");
    };
    match (got, want) {
        (Value::Object(g), Value::Object(w)) => {
            if g.keys().ne(w.keys()) {
                mismatch("keys differ");
            }
            for (key, value) in g {
                check(label, &format!("{path}/{key}"), value, &w[key], tolerant);
            }
        }
        (Value::Array(g), Value::Array(w)) => {
            if g.len() != w.len() {
                mismatch("lengths differ");
            }
            for (at, (g, w)) in g.iter().zip(w).enumerate() {
                check(label, &format!("{path}/{at}"), g, w, tolerant);
            }
        }
        (Value::Number(g), Value::Number(w)) => {
            let (g, w) = (g.as_f64().unwrap(), w.as_f64().unwrap());
            let key = path.rsplit('/').next().unwrap_or("");
            let allowed = tolerant
                .iter()
                .find(|(name, _)| *name == key)
                .map_or(0.0, |(_, tol)| *tol);
            if (g - w).abs() > allowed {
                mismatch("numbers differ");
            }
        }
        _ if got == want => {}
        _ => mismatch("values differ"),
    }
}

pub(crate) async fn temp_pool() -> (SqlitePool, tempfile::TempDir) {
    let dir = tempfile::tempdir().expect("temp dir");
    let pool = crate::db::init_pool_at(&dir.path().join("quill.db"))
        .await
        .expect("pool");
    workspace::ensure_schema(&pool).await.expect("schema");
    (pool, dir)
}

fn parity() -> Value {
    serde_json::from_str(include_str!(
        "../../tests/fixtures/concepts/parity_cases.json"
    ))
    .expect("parity_cases.json is valid")
}

fn runs() -> Vec<Value> {
    serde_json::from_str(include_str!("../../tests/fixtures/concepts/runs.json"))
        .expect("runs.json is valid")
}

fn rows(cases: &Value, name: &str) -> Vec<Value> {
    cases[name].as_array().expect("a case list").clone()
}

#[test]
fn placeholders_match_the_python() {
    for case in rows(&parity(), "placeholder") {
        let value = case["value"].as_str().unwrap();
        assert_eq!(
            is_concept_placeholder(value),
            case["expect"].as_bool().unwrap(),
            "{value:?}"
        );
    }
}

#[test]
fn sage_replies_are_read_as_the_python_reads_them() {
    let cases = rows(&parity(), "sage");
    assert_eq!(cases.len(), 31);
    for case in cases {
        let reply = case["reply"].as_str().unwrap();
        let got = sage_concept(
            reply,
            case["fallback"].as_str().unwrap(),
            case["confidence"].as_f64().unwrap(),
        );
        let want = &case["expect"];
        assert_eq!(got.concept, want["concept"].as_str().unwrap(), "{reply:?}");
        assert!(
            (got.confidence - want["confidence"].as_f64().unwrap()).abs() < 1e-12,
            "{reply:?}: confidence {} vs {}",
            got.confidence,
            want["confidence"]
        );
    }
}

#[test]
fn a_fenced_or_repaired_reply_is_read_as_the_json_it_is() {
    // The Python took these as plain text and made the whole reply the concept.
    let fenced = "```json\n{\"concept\": \"Water ice mining\", \"confidence\": 0.7,}\n```";
    let got = sage_concept(fenced, "", 0.0);
    assert_eq!(
        got,
        Sage {
            concept: "Water ice mining".into(),
            confidence: 0.7
        }
    );
}

#[test]
fn trees_flatten_as_the_python_does() {
    for case in rows(&parity(), "flatten") {
        let got: Vec<Value> = flatten(&case["sections"])
            .into_iter()
            .map(|f| json!([f.path, f.no, f.title, f.text]))
            .collect();
        same(
            &case["sections"].to_string(),
            &json!(got),
            &case["expect"],
            &[],
        );
    }
}

fn heading_rows(sections: &Value) -> Vec<Section> {
    sections
        .as_array()
        .unwrap()
        .iter()
        .map(|s| Section {
            path: String::new(),
            no: String::new(),
            title: s["title"].as_str().unwrap_or("").to_string(),
            concept: s["concept"].as_str().unwrap_or("").to_string(),
            confidence: 0.0,
            covered: false,
            seed_similarity: None,
            extracted: false,
            text_chars: 0,
        })
        .collect()
}

#[test]
fn source_headings_are_told_apart_as_the_python_does() {
    for case in rows(&parity(), "source_heading") {
        let concept = case["concept"].as_str().unwrap();
        assert_eq!(
            is_source_heading(concept, &heading_rows(&case["sections"])),
            case["expect"].as_bool().unwrap(),
            "{concept:?} against {}",
            case["sections"]
        );
    }
}

#[test]
fn modes_other_than_survey_are_reference() {
    assert_eq!(ConceptMode::parse(" Survey "), ConceptMode::Survey);
    assert_eq!(ConceptMode::parse("reference"), ConceptMode::Reference);
    assert_eq!(ConceptMode::parse("anything"), ConceptMode::Reference);
}

fn section_from(value: &Value) -> Section {
    Section {
        path: value["path"].as_str().unwrap().into(),
        no: value["no"].as_str().unwrap().into(),
        title: value["title"].as_str().unwrap().into(),
        concept: value["concept"].as_str().unwrap().into(),
        confidence: value["confidence"].as_f64().unwrap(),
        covered: value["covered"].as_bool().unwrap(),
        seed_similarity: value["seed_similarity"].as_f64(),
        extracted: value["extracted"].as_bool().unwrap(),
        text_chars: value["text_chars"].as_u64().unwrap() as usize,
    }
}

fn configure<'a>(engine: &mut ConceptEngine<'a>, options: &Value) {
    if let Some(mode) = options["concept_mode"].as_str() {
        engine.concept_mode = ConceptMode::parse(mode);
    }
    if let Some(n) = options["concept_top_n"].as_u64() {
        engine.concept_top_n = n as usize;
    }
    if let Some(n) = options["rank_top_k"].as_u64() {
        engine.rank_top_k = n as usize;
    }
    if let Some(floor) = options["relevance_floor"].as_f64() {
        engine.relevance_floor = floor;
    }
}

#[tokio::test]
async fn engine_scenarios_match_the_python() {
    let embed = FixtureEmbed::new(VECTORS);
    let (pool, _dir) = temp_pool().await;
    let all = runs();
    let kinds = |kind: &str| all.iter().filter(|r| r["kind"] == kind).count();
    assert_eq!(
        (kinds("run"), kinds("synthesize"), kinds("merge_tree")),
        (12, 6, 13)
    );
    for run in &all {
        let name = run["name"].as_str().unwrap();
        let (provider, requests) = replay(&run["calls"]);
        let mut engine = ConceptEngine::new(&provider, &embed).with_store(&pool);
        configure(&mut engine, &run["options"]);
        match run["kind"].as_str().unwrap() {
            "run" => {
                let got = engine
                    .run(&run["parsed"], run["hint"].as_str().unwrap())
                    .await
                    .unwrap();
                same(name, &got, &run["expect"], &[("seed_similarity", 1.1e-4)]);
                let id = run["parsed"]["unique_id"].as_str().unwrap();
                let kept = load_concept(&pool, id).await.unwrap();
                assert_eq!(
                    kept.is_some(),
                    !run["stored"].as_array().unwrap().is_empty(),
                    "{name}: stored"
                );
                if let Some(kept) = kept {
                    assert_eq!(kept, got, "{name}: what was kept is what was returned");
                }
            }
            "synthesize" => {
                let sections: Vec<Section> = run["sections"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(section_from)
                    .collect();
                let got = engine
                    .synthesize(
                        run["title"].as_str().unwrap(),
                        &sections,
                        run["seed"].as_str().unwrap(),
                    )
                    .await
                    .unwrap();
                let got = json!({
                    "concept": got.concept,
                    "unique_concepts": got.unique_concepts,
                    "confidence": got.confidence,
                    "covered_sections": got.covered_sections,
                    "off_topic_sections": got.off_topic_sections,
                    "merged_concepts": got.merged_concepts,
                    "merge_calls": got.merge_calls,
                });
                same(name, &got, &run["expect"], &[]);
            }
            "merge_tree" => {
                let concepts: Vec<String> = run["concepts"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|c| c.as_str().unwrap().to_string())
                    .collect();
                let (master, confidences) = engine
                    .merge_tree(
                        run["seed"].as_str().unwrap(),
                        &concepts,
                        run["title"].as_str().unwrap(),
                    )
                    .await
                    .unwrap();
                same(
                    name,
                    &json!({"master": master, "confidences": confidences}),
                    &run["expect"],
                    &[],
                );
            }
            other => panic!("unknown scenario kind {other}"),
        }
        assert_calls(name, &requests, &run["calls"]);
    }
}

#[tokio::test]
async fn a_failing_seed_call_fails_the_run() {
    let embed = FixtureEmbed::new(VECTORS);
    let (base, _requests) =
        provider_server(vec![(400, json!({"error": {"message": "no"}}).to_string())]);
    let provider = mock_provider(&base);
    let engine = ConceptEngine::new(&provider, &embed);
    let tree = json!({"title": "T", "sections": []});
    let error = engine.run(&tree, "a request").await.unwrap_err();
    assert!(error.to_string().contains("no"), "{error}");
}
