//! The review against what the real `components/PlagiarismEngine.py` makes of the same
//! documents (`tests/fixtures/plagiarism/gen_cases.py`): the whole report case for case, and the
//! prompts the Oracle and the writing persona were sent. Nothing here reaches a real provider.

use serde_json::{json, Value};

use super::*;
use crate::embed::Embed;
use crate::llm::tests::{chat_reply, provider, provider_server};

fn cases() -> Vec<Value> {
    serde_json::from_str(include_str!("../../tests/fixtures/plagiarism/cases.json"))
        .expect("plagiarism fixture")
}

/// `gen_cases.py`'s embedder: counts of hashed words, integers in both languages.
struct Count;

impl Embed for Count {
    fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, String> {
        Ok(texts
            .iter()
            .map(|text| {
                let mut v = vec![0.0f32; 64];
                for token in text
                    .to_lowercase()
                    .split(|c: char| !(c.is_ascii_lowercase() || c.is_ascii_digit()))
                    .filter(|t| t.len() > 2)
                {
                    let h = token
                        .bytes()
                        .fold(7u32, |h, b| h.wrapping_mul(31).wrapping_add(u32::from(b)));
                    v[(h % 64) as usize] += 1.0;
                }
                v
            })
            .collect())
    }
}

/// Exact equality, except floats, which need only agree to 1e-9 (and must be floats in both).
fn same(path: &str, got: &Value, want: &Value) {
    match (got, want) {
        (Value::Number(g), Value::Number(w)) if w.is_f64() => {
            assert!(g.is_f64(), "{path}: Python has a float, got {g}");
            let (g, w) = (g.as_f64().unwrap(), w.as_f64().unwrap());
            assert!((g - w).abs() < 1e-9, "{path}: got {g}, Python {w}");
        }
        (Value::Array(g), Value::Array(w)) => {
            assert_eq!(
                g.len(),
                w.len(),
                "{path}: length\n got {got}\n Python {want}"
            );
            for (i, (g, w)) in g.iter().zip(w).enumerate() {
                same(&format!("{path}[{i}]"), g, w);
            }
        }
        (Value::Object(g), Value::Object(w)) => {
            let keys = |m: &serde_json::Map<String, Value>| {
                let mut k: Vec<String> = m.keys().cloned().collect();
                k.sort();
                k
            };
            assert_eq!(keys(g), keys(w), "{path}: keys\n got {got}\n Python {want}");
            for (key, w) in w {
                same(&format!("{path}.{key}"), &g[key], w);
            }
        }
        _ => assert_eq!(got, want, "{path}"),
    }
}

#[tokio::test]
async fn reports_match_the_python_engine_call_for_call_and_field_for_field() {
    let all = cases();
    assert_eq!(all.len(), 4);
    for case in all {
        let name = case["name"].as_str().unwrap();
        let served: Vec<(u16, String)> = case["served"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| (200, chat_reply(r.as_str().unwrap())))
            .collect();
        let (base, seen) = provider_server(served);
        let sources: Vec<String> = case["sources"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s.as_str().unwrap().to_string())
            .collect();
        let mut stages: Vec<Value> = Vec::new();
        let control = Control::new();
        let mut progress = |event: &str, data: Value| stages.push(json!([event, data]));
        let report = Plagiarism::new(&provider(&base, "openai_chat"), &Count, &control)
            .run(case["document"].as_str().unwrap(), &sources, &mut progress)
            .await
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        same(name, &report, &case["report"]);

        // One stage row, after the check.
        assert_eq!(stages.len(), 1, "{name}");
        assert_eq!(stages[0][0], "stage");
        assert_eq!(stages[0][1]["step"], STAGE);

        // The same calls in the same order, with the same prompts.
        let asked: Vec<Value> = seen.try_iter().collect();
        let python = case["calls"].as_array().unwrap();
        assert_eq!(asked.len(), python.len(), "{name}: model calls");
        for (i, (got, want)) in asked.iter().zip(python).enumerate() {
            let label = format!("{name}: call {i}");
            assert_eq!(got["messages"][1]["content"], want["prompt"], "{label}");
            let system = got["messages"][0]["content"].as_str().unwrap();
            if want["persona"] == "oracle" {
                assert!(
                    system.starts_with("You are a reasoning agent (Oracle)"),
                    "{label}"
                );
                assert_eq!(
                    got["model"], "test-model",
                    "{label}: the thinking slot falls back"
                );
            } else {
                assert!(system.starts_with("You are a writing agent."), "{label}");
                assert!(
                    system.contains("Paraphrase: keep every fact and number intact."),
                    "{label}"
                );
            }
        }
    }
}

#[tokio::test]
async fn a_stopped_run_ends_before_its_next_model_call() {
    let (base, seen) = provider_server(Vec::new());
    let control = Control::new();
    control.cancel(false);
    let document = "The harbour cranes of Port Verdana were first raised along the eastern quay in 1931, when the Harbour Authority ordered four steam jib cranes from a Clyde shipyard.";
    let sources = vec![document.to_string()];
    let error = Plagiarism::new(&provider(&base, "openai_chat"), &Count, &control)
        .run(document, &sources, &mut |_: &str, _: Value| {})
        .await
        .err()
        .expect("stopped");
    assert!(matches!(error, WritingError::Cancelled));
    assert!(seen.try_recv().is_err(), "no call after the stop");
}
