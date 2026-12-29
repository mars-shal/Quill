//! Whole writing runs against a local OpenAI-compatible provider, compared with the real
//! Python engine run with its Agent scripted to the same replies (`runs.json`).
//!
//! For each scenario the Python recorded the prompts it sent in order, the drafts it emitted,
//! the stage events the sidecar's chat stream carried, the control events, the document and the
//! run's metadata. The Rust run is given the same replies, in the same order, and must send the
//! same prompts and produce the same everything.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use serde_json::{json, Value};

use super::{assert_same, FakeEmbedder, RUNS};
use crate::llm::tests::{chat_reply, provider, provider_server};
use crate::research::{evidence_of, research_note};
use crate::writing::control::Control;
use crate::writing::run::{finalize_document, write_document};
use crate::writing::{WriteOptions, WritingError};

/// Everything a run did that the Python recorded.
struct Observed {
    requests: Vec<Value>,
    drafts: Vec<String>,
    events: Vec<Value>,
    control: Vec<Value>,
    cancelled: bool,
    result: Value,
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or("").to_string()
}

fn options(scenario: &Value) -> WriteOptions {
    let o = &scenario["options"];
    WriteOptions {
        prompt: text(&o["prompt"]),
        document_type: text(&o["document_type"]),
        template_outline: text(&o["template_outline"]),
        natural_voice: o["natural_voice"].as_bool().unwrap_or(false),
        writing_profile: text(&o["writing_profile"]),
        token_saving: o["token_saving"].as_bool().unwrap_or(false),
        min_section_support: scenario["min_section_support"].as_f64(),
    }
}

/// An event as the sidecar's stream carried it: its name beside its fields, without the
/// timings.
fn flat(event: &str, mut payload: Value) -> Value {
    let map = payload.as_object_mut().expect("an object payload");
    map.remove("took");
    map.insert("event".into(), json!(event));
    payload
}

async fn run(entry: &Value) -> Observed {
    let scenario = &entry["scenario"];
    let replies: Vec<(u16, String)> = entry["expected"]["replies"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| match r["text"].as_str() {
            Some(reply) => (200, chat_reply(reply)),
            None => (
                400,
                json!({"error": {"message": text(&r["error"])}}).to_string(),
            ),
        })
        .collect();
    let (base, seen) = provider_server(replies);
    let provider = provider(&base, "openai_chat");

    // A held error is resumed by the reader at once, as the Python run's listener does.
    let control_events = Arc::new(Mutex::new(Vec::<Value>::new()));
    let slot: Arc<OnceLock<Control>> = Arc::default();
    let control = {
        let (sink, slot) = (control_events.clone(), slot.clone());
        Control::with_listener(move |payload| {
            sink.lock().unwrap().push(payload.clone());
            if payload["state"] == "error" {
                slot.get().expect("the control").resume();
            }
        })
    };
    slot.set(control.clone()).expect("set once");

    let cancel_after = scenario["cancel_after_drafts"].as_u64().map(|n| n as usize);
    let mut drafts: Vec<String> = Vec::new();
    let mut events: Vec<Value> = Vec::new();
    let mut on_draft = |draft: &str| {
        drafts.push(draft.to_string());
        if cancel_after.is_some_and(|n| drafts.len() >= n) {
            control.cancel(true);
        }
    };
    let mut progress = |event: &str, payload: Value| events.push(flat(event, payload));

    let written = write_document(
        &provider,
        &control,
        &FakeEmbedder,
        &scenario["document"],
        &scenario["concept"],
        &scenario["research"],
        &options(scenario),
        Some(&mut on_draft),
        &mut progress,
    )
    .await;

    let mut cancelled = false;
    let mut result = json!(null);
    match written {
        Err(WritingError::Cancelled) => cancelled = true,
        Err(other) => panic!("{}: the run failed: {other}", scenario["name"]),
        Ok(mut run) => {
            let mut markdown = run.output.markdown.clone();
            let mut gap = Value::Null;
            if let Some(second) = scenario.get("gap") {
                let research = &second["research"];
                let targets: Vec<Value> = run
                    .output
                    .sections
                    .iter()
                    .filter(|s| s["status"] != "written")
                    .cloned()
                    .collect();
                let context = format!(
                    "{}\n\nRESEARCH:\n{}",
                    text(&scenario["concept"]["concept"]),
                    text(&research["corpus"])
                );
                let rewritten = run
                    .engine
                    .rewrite_sections(
                        &context,
                        &targets,
                        &research_note(research),
                        &evidence_of(research),
                        &mut progress,
                    )
                    .await
                    .expect("the gap pass");
                let replacements: HashMap<String, String> = rewritten["outcomes"]
                    .as_object()
                    .unwrap()
                    .iter()
                    .filter(|(_, o)| o["status"] == "written")
                    .map(|(k, o)| (k.clone(), text(&o["block"])))
                    .collect();
                markdown = run
                    .engine
                    .splice_document(&replacements, &mut progress)
                    .expect("the splice");
                gap = json!({"rewritten": rewritten, "document": markdown});
            }
            let sources: Vec<Value> = scenario["research"]["sources"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            let (finalized, references, structure) =
                finalize_document(&mut run.output, &markdown, &sources);
            let output = &run.output;
            result = json!({
                "markdown": markdown,
                "plan": output.plan,
                "resolved_type": output.document_type,
                "write_gate": output.write_gate,
                "sections": output.sections,
                "entries": output.reference_entries,
                "evidence": output.evidence,
                "note": output.research_note,
                "finalized": finalized,
                "references": references,
                "structure": structure,
                "gap": gap,
                "source_structure": output.source_structure,
            });
        }
    }
    drop(on_draft);
    let control_log = control_events.lock().unwrap().clone();
    Observed {
        requests: seen.try_iter().collect(),
        drafts,
        events,
        control: control_log,
        cancelled,
        result,
    }
}

/// A held error's reason names the provider's own text, which differs between the languages;
/// everything else about the event must match.
fn without_reason(events: &[Value]) -> Vec<Value> {
    events
        .iter()
        .map(|e| {
            let mut e = e.clone();
            if e["state"] == "error" {
                assert!(
                    e["reason"].as_str().unwrap().contains("boom"),
                    "the reason names the failure: {e}"
                );
                e.as_object_mut().unwrap().remove("reason");
            }
            e
        })
        .collect()
}

async fn matches_python(name: &str) {
    let entry = RUNS
        .iter()
        .find(|r| r["scenario"]["name"] == name)
        .unwrap_or_else(|| panic!("no scenario {name}"));
    let expected = &entry["expected"];
    let seen = run(entry).await;

    // The prompts sent, in order.
    let calls = expected["calls"].as_array().unwrap();
    assert_eq!(seen.requests.len(), calls.len(), "{name}: model calls");
    let token_saving = entry["scenario"]["options"]["token_saving"]
        .as_bool()
        .unwrap_or(false);
    for (i, (request, call)) in seen.requests.iter().zip(calls).enumerate() {
        let at = format!("{name}, call {i}");
        assert_eq!(
            request["messages"][1]["content"], call["prompt"],
            "{at}: the prompt"
        );
        let persona = if call["kind"] == "atlas" {
            "You are a planning agent"
        } else {
            "You are a writing agent"
        };
        let system = request["messages"][0]["content"].as_str().unwrap();
        assert!(system.starts_with(persona), "{at}: system prompt {system}");
        assert_eq!(request["model"], "test-model", "{at}");
        match call["temperature"].as_f64() {
            Some(t) => assert!(
                (request["temperature"].as_f64().unwrap() - t).abs() < 1e-6,
                "{at}"
            ),
            None => assert!(request.get("temperature").is_none(), "{at}: temperature"),
        }
        match token_saving {
            true => assert_eq!(
                request["max_tokens"], 900,
                "{at}: token saving caps the answer"
            ),
            false => assert!(request.get("max_tokens").is_none(), "{at}"),
        }
    }

    assert_eq!(json!(seen.drafts), expected["drafts"], "{name}: drafts");
    assert_same(
        &format!("{name} events"),
        &Value::Array(seen.events),
        &expected["events"],
    );
    assert_same(
        &format!("{name} control"),
        &Value::Array(without_reason(&seen.control)),
        &Value::Array(without_reason(expected["control"].as_array().unwrap())),
    );
    assert_eq!(seen.cancelled, expected["cancelled"], "{name}: cancelled");
    if !seen.cancelled {
        let want = &expected["result"];
        for key in [
            "markdown",
            "plan",
            "resolved_type",
            "write_gate",
            "sections",
            "entries",
            "evidence",
            "note",
            "finalized",
            "references",
            "structure",
            "gap",
            "source_structure",
        ] {
            assert_same(&format!("{name} {key}"), &seen.result[key], &want[key]);
        }
    }
}

macro_rules! scenario {
    ($test:ident, $name:literal) => {
        #[tokio::test]
        async fn $test() {
            matches_python($name).await;
        }
    };
}

scenario!(
    a_report_retries_a_short_section_and_stands_in_for_a_refused_one,
    "report_with_retry_and_placeholder"
);
scenario!(
    a_paper_cites_the_numbered_references_it_was_given,
    "paper_cites_references"
);
scenario!(
    a_template_outline_is_the_plan_and_token_saving_caps_the_answers,
    "template_outline_token_saving"
);
scenario!(
    thin_evidence_halts_the_run_with_a_labelled_stub,
    "thin_evidence_halts"
);
scenario!(
    the_readers_own_headings_replace_the_planners,
    "readers_own_headings_win"
);
scenario!(
    a_markdown_plan_is_outlined_and_the_relevance_floor_holds,
    "planner_markdown_and_relevance_gate"
);
scenario!(
    cancelling_after_the_first_draft_stops_the_run,
    "cancel_after_first_draft"
);
scenario!(
    a_held_error_resumes_the_same_call,
    "held_error_resumes_same_call"
);
scenario!(
    the_gap_pass_rewrites_only_the_placeholders,
    "gap_pass_rewrites_placeholders"
);

#[test]
fn the_scenarios_cover_the_run_outcomes() {
    let names: Vec<String> = RUNS.iter().map(|r| text(&r["scenario"]["name"])).collect();
    assert_eq!(names.len(), 9);
    let status = |entry: &Value, status: &str| {
        entry["expected"]["result"]["sections"]
            .as_array()
            .map_or(false, |s| s.iter().any(|s| s["status"] == status))
    };
    assert!(RUNS.iter().any(|r| status(r, "written")));
    assert!(RUNS.iter().any(|r| status(r, "placeholder")));
    assert!(RUNS.iter().any(|r| r["expected"]["cancelled"] == true));
    assert!(RUNS
        .iter()
        .any(|r| !r["expected"]["control"].as_array().unwrap().is_empty()));
}
