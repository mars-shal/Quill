//! The generation ledger against `Task._record_generation` and `record_generation`.

use serde_json::Value;

use super::{assert_same, LEDGER};
use crate::writing::ledger::{record_generation, write_record, RunFacts};

/// The record without the fields that depend on the clock or on chance.
fn stable(mut record: Value, python_ran_with_a_random_id: bool) -> Value {
    let map = record.as_object_mut().unwrap();
    map.remove("createdAt");
    if python_ran_with_a_random_id {
        map.insert("runId".into(), "<random>".into());
    }
    record
}

#[test]
fn a_write_is_recorded_as_task_record_generation_records_it() {
    let cases = LEDGER["write"].as_array().unwrap();
    assert!(cases.len() >= 8);
    for case in cases {
        let facts = RunFacts {
            prompt: "the reader's prompt".into(),
            document_id: "doc-1".into(),
            provider: "openai_chat".into(),
            model: "test-model".into(),
            total_ms: 0,
            // The day's usage grew from 1 + 2 to 11 + 7 tokens during the run.
            prompt_tokens: 10,
            completion_tokens: 5,
        };
        let payload = (!case["payload"].is_null()).then_some(&case["payload"]);
        let error = case["error"].as_str();
        let got = write_record(&facts, payload, error);
        let random_id = payload.map_or(true, |p| p["session_id"].is_null());
        assert_same(
            &format!("ledger case {}", case["name"]),
            &stable(got, random_id),
            &case["record"],
        );
    }
}

#[test]
fn a_record_hashes_the_prompt_and_translates_the_metric_names() {
    for case in LEDGER["record"].as_array().unwrap() {
        let mut metrics: Vec<(&str, Option<Value>)> = Vec::new();
        let mut run_id = None;
        for (key, value) in case["metrics"].as_object().unwrap() {
            if key == "run_id" {
                run_id = value.as_str();
            } else {
                metrics.push((key, (!value.is_null()).then(|| value.clone())));
            }
        }
        let got = record_generation(case["prompt"].as_str().unwrap(), run_id, metrics);
        assert_same(
            &format!("record {}", case["metrics"]),
            &stable(got, run_id.is_none()),
            &case["record"],
        );
    }
}

#[test]
fn a_record_never_carries_the_prompt_text() {
    let record = record_generation("a secret prompt about trees", None, Vec::new());
    assert!(!record.to_string().contains("secret prompt"));
    assert_eq!(record["promptChars"], 27);
    assert_eq!(record["promptSha256"].as_str().unwrap().len(), 64);
}
