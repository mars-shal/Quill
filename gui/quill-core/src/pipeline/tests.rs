//! The chat pipeline against the sidecar's own answers.
//!
//! The fixtures under `tests/fixtures/pipeline/` were produced by running the real Python
//! functions (`components/orchestrator.py`, `utilis/attachments.py`,
//! `components/documentSearch.py`) and, for the routed turns, the real
//! `api._route_chat_turn` with only the provider call replaced by a script. Nothing here
//! reaches a real provider or the network.

use serde_json::{json, Value};

use super::attachments::{extract_attachment_outline, is_template_request, split_attachments};
use super::intent::{
    format_chunks, has_substantive_draft, is_document_edit_request, is_document_question,
    is_document_transform_request, is_format_request, is_new_work_request, looks_like_question,
    normalize_task_type, strip_generated_noise,
};
use super::search::{
    audit_document, is_structural_question, is_yes_no_question, render_audit, render_no_hits,
    render_presence, search_document, search_terms, Audit, Found,
};
use super::{route_turn, route_turn_tagged, Turn};
use crate::chat::{ChatOptions, ChatTurn};
use crate::doctype::strip_attachments;
use crate::llm::tests::{chat_reply, provider, provider_server};

fn fixture(name: &str) -> Value {
    let path = format!(
        "{}/tests/fixtures/pipeline/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    serde_json::from_str(&std::fs::read_to_string(&path).expect("fixture file"))
        .expect("fixture JSON")
}

fn s(value: &Value) -> &str {
    value.as_str().expect("a string")
}

fn b(value: &Value) -> bool {
    value.as_bool().expect("a bool")
}

#[test]
fn every_intent_predicate_agrees_with_the_sidecar() {
    let cases = fixture("intent_cases.json");
    let intents = cases["intent"].as_array().unwrap();
    assert!(intents.len() >= 150);
    for case in intents {
        let text = s(&case["text"]);
        let got = json!({
            "new_work": is_new_work_request(text),
            "format": is_format_request(text),
            "edit": is_document_edit_request(text),
            "transform": is_document_transform_request(text),
            "question": looks_like_question(text),
            "document_question": is_document_question(text),
        });
        for key in [
            "new_work",
            "format",
            "edit",
            "transform",
            "question",
            "document_question",
        ] {
            assert_eq!(got[key], case[key], "{key} of {text:?}");
        }
    }
}

#[test]
fn a_draft_is_substantive_only_when_it_has_words() {
    let cases = fixture("intent_cases.json");
    let drafts = cases["substantive"].as_array().unwrap();
    assert!(drafts.len() >= 30);
    for case in drafts {
        let draft = s(&case["draft"]);
        assert_eq!(has_substantive_draft(draft), b(&case["out"]), "{draft:?}");
    }
}

#[test]
fn classifier_labels_normalise_as_they_do_in_the_sidecar() {
    let cases = fixture("intent_cases.json");
    let labels = cases["normalize"].as_array().unwrap();
    assert!(labels.len() >= 300);
    for case in labels {
        let got = normalize_task_type(
            s(&case["value"]),
            s(&case["task"]),
            b(&case["has_draft"]),
            b(&case["allow_search"]),
        );
        assert_eq!(got, s(&case["out"]), "{case}");
    }
}

#[test]
fn attachments_are_read_as_the_sidecar_reads_them() {
    let cases = fixture("intent_cases.json");
    let attachments = cases["attachments"].as_array().unwrap();
    assert!(attachments.len() >= 150);
    for case in attachments {
        let text = s(&case["text"]);
        assert_eq!(strip_attachments(text), s(&case["stripped"]), "{text:?}");
        assert_eq!(
            extract_attachment_outline(text),
            s(&case["outline"]),
            "{text:?}"
        );
        assert_eq!(is_template_request(text), b(&case["template"]), "{text:?}");
        let blocks: Vec<Vec<String>> = split_attachments(text)
            .into_iter()
            .map(|(header, body)| vec![header, body])
            .collect();
        assert_eq!(json!(blocks), case["blocks"], "{text:?}");
    }
}

#[test]
fn generated_noise_and_chunks_match_the_formatter_inputs() {
    let cases = fixture("intent_cases.json");
    for case in cases["noise"].as_array().unwrap() {
        let text = s(&case["text"]);
        assert_eq!(strip_generated_noise(text), s(&case["out"]), "{text:?}");
    }
    let chunks = cases["chunks"].as_array().unwrap();
    assert!(chunks.len() >= 10);
    for case in chunks {
        let limit = case["limit"].as_u64().unwrap() as usize;
        assert_eq!(
            json!(format_chunks(s(&case["text"]), limit)),
            case["out"],
            "{case}"
        );
    }
}

fn found_json(found: &Found) -> Value {
    json!({
        "terms": found.terms,
        "counts": found.counts.iter().cloned().collect::<std::collections::BTreeMap<_, _>>(),
        "missing": found.missing,
        "matches": found.matches,
        "hits": found.hits.iter().map(|h| json!({
            "heading": h.heading, "line": h.line, "score": h.score,
            "terms": h.terms, "text": h.text,
        })).collect::<Vec<_>>(),
        "has_evidence": found.has_evidence,
    })
}

fn audit_json(audit: &Audit) -> Value {
    json!({
        "words": audit.words,
        "headings": audit.headings.iter().map(|h| json!({
            "line": h.line, "level": h.level, "title": h.title,
        })).collect::<Vec<_>>(),
        "issues": audit.issues.iter().map(|i| json!({
            "line": i.line, "kind": i.kind, "detail": i.detail,
        })).collect::<Vec<_>>(),
        "gate": audit.gate.as_ref().map_or(json!({}), |g| json!({
            "corpus": g.corpus, "corpus_min": g.corpus_min, "pages": g.pages,
            "pages_min": g.pages_min, "quality": g.quality, "quality_min": g.quality_min,
        })),
        "skipped_outline": audit.skipped_outline,
        "duplicate_headings": audit.duplicate_headings,
        "halted": audit.halted,
    })
}

#[test]
fn document_search_matches_the_sidecar_case_for_case() {
    let fixtures = fixture("search_cases.json");
    let docs: std::collections::HashMap<&str, &str> = fixtures["docs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| (s(&d["name"]), s(&d["text"])))
        .collect();
    let cases = fixtures["cases"].as_array().unwrap();
    assert!(cases.len() >= 80);
    for case in cases {
        let (doc, question) = (docs[s(&case["doc"])], s(&case["question"]));
        let label = format!("{} / {question:?}", case["doc"]);
        assert_eq!(json!(search_terms(question)), case["terms"], "{label}");
        assert_eq!(
            is_structural_question(question),
            b(&case["structural"]),
            "{label}"
        );
        assert_eq!(is_yes_no_question(question), b(&case["yes_no"]), "{label}");
        let found = search_document(doc, question, 5);
        assert_eq!(found_json(&found), case["found"], "{label}");
        let audit = audit_document(doc);
        assert_eq!(audit_json(&audit), case["audit"], "{label}");
        assert_eq!(
            render_audit(&audit, Some(&found)),
            s(&case["render_audit"]),
            "{label}"
        );
        assert_eq!(
            render_audit(&audit, None),
            s(&case["render_audit_plain"]),
            "{label}"
        );
        assert_eq!(render_presence(&found), s(&case["presence"]), "{label}");
        assert_eq!(
            render_no_hits(&found, &audit),
            s(&case["no_hits"]),
            "{label}"
        );
    }
}

fn options_of(case: &Value) -> ChatOptions {
    let options = &case["options"];
    let text = |key: &str| options[key].as_str().map(str::to_string);
    ChatOptions {
        concept_mode: text("concept_mode"),
        variant: text("variant"),
        token_saving: options["token_saving"].as_bool(),
        natural_voice: options["natural_voice"].as_bool(),
        writing_profile: text("writing_profile"),
        task: text("task"),
        document_type: text("document_type"),
        ..Default::default()
    }
}

fn messages_of(case: &Value) -> Vec<ChatTurn> {
    case["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| ChatTurn {
            role: s(&m["role"]).to_string(),
            content: s(&m["content"]).to_string(),
        })
        .collect()
}

/// The sidecar's `thinking_model` and `writing_model` slots, so a call that lands on the
/// wrong one shows in the request's `model`.
fn slotted_provider(base: &str) -> crate::chat::ResolvedProvider {
    let mut p = provider(base, "openai_chat");
    p.thinking_model = "think-model".into();
    p.writing_model = "write-model".into();
    p
}

/// An emitted event in the shape the sidecar's `ChatTurn.events` recorded it.
fn event_of(channel: &str, payload: &Value) -> Value {
    match channel {
        "quill://chat-stage" => json!({
            "event": "stage", "step": payload["step"], "source": payload["source"],
        }),
        "quill://chat-draft" => json!({
            "event": "draft", "markdown": payload["markdown"], "task": payload["task"],
        }),
        other => panic!("an unexpected channel {other}"),
    }
}

#[tokio::test]
async fn routed_turns_match_the_sidecar_prompt_for_prompt() {
    let fixtures = fixture("route_cases.json");
    let cases = fixtures["cases"].as_array().unwrap();
    assert!(cases.len() >= 55);
    for case in cases {
        let name = s(&case["name"]);
        let replies = case["replies"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| (200, chat_reply(s(r))))
            .collect();
        let (base, seen) = provider_server(replies);
        let mut events: Vec<(String, Value)> = Vec::new();
        let outcome = route_turn_tagged(
            "turn-1",
            &slotted_provider(&base),
            &messages_of(case),
            s(&case["draft"]),
            &options_of(case),
            &mut |channel: &str, payload: Value| events.push((channel.to_string(), payload)),
        )
        .await;

        let result = &case["result"];
        match (&outcome, result) {
            (Ok(Turn::Answered(got)), result) if result.get("reply").is_some() => {
                let want = &result["reply"];
                assert_eq!(got.reply, s(&want["reply"]), "{name}");
                assert_eq!(got.task, s(&want["task"]), "{name}");
                assert_eq!(got.transport, "native", "{name}");
                assert!(got.sources.is_empty() && got.questions.is_empty(), "{name}");
                assert_eq!(
                    got.wrote_document,
                    want["wrote_document"].as_bool().unwrap_or(false),
                    "{name}"
                );
            }
            (Ok(Turn::HandOff { task }), result) if result.get("handoff").is_some() => {
                assert_eq!(task, s(&result["handoff"]), "{name}");
            }
            (Err(error), result) if result.get("error").is_some() => {
                assert_eq!(error.to_string(), s(&result["error"]), "{name}");
            }
            (Ok(Turn::Answered(got)), _) => panic!("{name}: answered {:?}", got.reply),
            (Ok(Turn::HandOff { task }), _) => panic!("{name}: handed off {task}"),
            (Err(error), _) => panic!("{name}: failed with {error}"),
        }

        let bodies: Vec<Value> = seen.try_iter().collect();
        let calls = case["calls"].as_array().unwrap();
        assert_eq!(bodies.len(), calls.len(), "{name}: provider calls");
        for (body, call) in bodies.iter().zip(calls) {
            assert_eq!(body["model"], call["model"], "{name}: model");
            assert_eq!(
                body["messages"][0]["content"], call["instructions"],
                "{name}: system prompt"
            );
            assert_eq!(
                body["messages"][1]["content"], call["prompt"],
                "{name}: user prompt"
            );
            assert_eq!(
                body.get("max_tokens").cloned().unwrap_or(Value::Null),
                call["max_tokens"],
                "{name}: output ceiling"
            );
        }

        let got: Vec<Value> = events.iter().map(|(c, p)| event_of(c, p)).collect();
        assert_eq!(json!(got), case["events"], "{name}: events");
        for (channel, payload) in &events {
            assert_eq!(payload["turnId"], "turn-1", "{name}: {channel}");
            if channel == "quill://chat-stage" {
                assert!(payload["took"].as_f64().is_some_and(|t| t >= 0.0), "{name}");
                assert!(payload["t"].as_f64().is_some(), "{name}");
                assert!(payload["data"].is_null(), "{name}");
            }
        }
    }
}

#[tokio::test]
async fn untagged_events_carry_no_turn_id() {
    let (base, _seen) = provider_server(vec![
        (200, chat_reply(r#"{"task":"SMALLTALK"}"#)),
        (200, chat_reply("Hi!")),
    ]);
    let mut events: Vec<(String, Value)> = Vec::new();
    let messages = [ChatTurn {
        role: "user".into(),
        content: "hi".into(),
    }];
    let turn = route_turn(
        &provider(&base, "openai_chat"),
        &messages,
        "",
        &ChatOptions::default(),
        &mut |channel: &str, payload: Value| events.push((channel.to_string(), payload)),
    )
    .await
    .expect("answered");
    assert!(matches!(turn, Turn::Answered(r) if r.reply == "Hi!"));
    assert_eq!(events.len(), 1);
    assert!(events[0].1.get("turnId").is_none());
}

#[tokio::test]
async fn a_classifier_reply_without_a_task_fails_the_turn_and_leaves_no_stage() {
    for reply in [r#"{"confidence":0.4}"#, r#"["WRITE"]"#, r#"{"task":7}"#] {
        let (base, _seen) = provider_server(vec![(200, chat_reply(reply))]);
        let mut events: Vec<(String, Value)> = Vec::new();
        let messages = [ChatTurn {
            role: "user".into(),
            content: "hello".into(),
        }];
        let outcome = route_turn(
            &provider(&base, "openai_chat"),
            &messages,
            "",
            &ChatOptions::default(),
            &mut |channel: &str, payload: Value| events.push((channel.to_string(), payload)),
        )
        .await;
        let error = outcome.err().expect("a failed turn");
        assert!(
            error.to_string().contains("no task type"),
            "{reply}: {error}"
        );
        assert!(events.is_empty(), "{reply}");
    }
}

#[tokio::test]
async fn a_provider_failure_is_the_turns_failure() {
    let refused = json!({ "error": { "message": "model not found" } }).to_string();
    let (base, _seen) = provider_server(vec![(404, refused)]);
    let mut events: Vec<(String, Value)> = Vec::new();
    let messages = [ChatTurn {
        role: "user".into(),
        content: "hello".into(),
    }];
    let outcome = route_turn(
        &provider(&base, "openai_chat"),
        &messages,
        "",
        &ChatOptions::default(),
        &mut |channel: &str, payload: Value| events.push((channel.to_string(), payload)),
    )
    .await;
    let error = outcome.err().expect("a failed turn");
    assert!(error.to_string().contains("model not found"), "{error}");
    assert!(events.is_empty());
}

#[tokio::test]
async fn a_turn_with_no_messages_is_refused_before_any_call() {
    let messages: [ChatTurn; 0] = [];
    let outcome = route_turn(
        &provider("http://127.0.0.1:9", "openai_chat"),
        &messages,
        "",
        &ChatOptions::default(),
        &mut |_: &str, _: Value| {},
    )
    .await;
    let error = outcome.err().expect("refused");
    assert_eq!(error.to_string(), "messages must be a non-empty list");
}
