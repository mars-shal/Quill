//! `parse_text` against what the real `utilis/documentparser.py` makes of the same texts
//! (`tests/fixtures/docparse/gen_cases.py`): the tree, the markdown and the heading candidates
//! case for case, and for the model's restructuring the same prompts and the same grouping.
//! Nothing here reaches a real provider.

use serde_json::{json, Value};

use super::*;
use crate::llm::tests::{chat_reply, provider, provider_server};

fn cases() -> Vec<Value> {
    serde_json::from_str(include_str!("../../tests/fixtures/docparse/cases.json"))
        .expect("docparse fixture")
}

/// The entry without its random id, as the fixture holds it.
fn comparable(mut entry: Value) -> Value {
    entry.as_object_mut().expect("an entry").remove("unique_id");
    entry
}

#[test]
fn the_deterministic_tree_matches_the_python_parser() {
    let all = cases();
    assert!(all.iter().filter(|c| c["replies"].is_null()).count() >= 5);
    for case in all.iter().filter(|c| c["replies"].is_null()) {
        let name = case["name"].as_str().unwrap();
        let got = comparable(parse_text_deterministic(
            case["text"].as_str().unwrap(),
            "chat-draft.md",
        ));
        assert_eq!(got, case["entry"], "{name}");
    }
}

#[tokio::test]
async fn restructuring_sends_the_python_prompt_and_groups_the_blocks_as_it_does() {
    let all = cases();
    let restructured: Vec<&Value> = all.iter().filter(|c| !c["replies"].is_null()).collect();
    assert_eq!(restructured.len(), 3);
    for case in restructured {
        let name = case["name"].as_str().unwrap();
        let replies: Vec<(u16, String)> = case["replies"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| (200, chat_reply(r.as_str().unwrap())))
            .collect();
        let (base, seen) = provider_server(replies);
        let got = parse_text(
            &provider(&base, "openai_chat"),
            case["text"].as_str().unwrap(),
            "chat-draft.md",
        )
        .await
        .expect("a parse");
        assert_eq!(comparable(got), case["entry"], "{name}");

        let asked: Vec<Value> = seen.try_iter().collect();
        let python = case["sent"].as_array().unwrap();
        assert_eq!(asked.len(), python.len(), "{name}: calls");
        // The first try is the Python prompt word for word, at temperature zero; a retry
        // carries the reply and the correction in its one prompt instead of extra messages.
        let system = asked[0]["messages"][0]["content"].as_str().unwrap();
        let want = python[0]["messages"][0]["content"].as_str().unwrap();
        assert!(system.starts_with(want), "{name}: system");
        assert!(
            system[want.len()..].starts_with("\n\nLANGUAGE:"),
            "{name}: the provider layer's language rule"
        );
        assert_eq!(
            asked[0]["messages"][1], python[0]["messages"][1],
            "{name}: prompt"
        );
        assert_eq!(asked[0]["temperature"], json!(0.0), "{name}");
        for (try_number, call) in asked.iter().enumerate().skip(1) {
            let prompt = call["messages"][1]["content"].as_str().unwrap();
            assert!(
                prompt.starts_with(python[0]["messages"][1]["content"].as_str().unwrap()),
                "{name}: retry {try_number}"
            );
            assert!(
                prompt.contains("Your previous response was not valid JSON."),
                "{name}"
            );
        }
    }
}

#[tokio::test]
async fn a_failed_call_keeps_the_sections_flat_blocks() {
    let (base, seen) = provider_server(vec![
        (500, "{\"error\": {\"message\": \"down\"}}".into());
        6
    ]);
    let case = cases()
        .into_iter()
        .find(|c| c["name"] == "restructure flat section")
        .unwrap();
    let flat = parse_text_deterministic(case["text"].as_str().unwrap(), "chat-draft.md");
    let got = parse_text(
        &provider(&base, "openai_chat"),
        case["text"].as_str().unwrap(),
        "chat-draft.md",
    )
    .await
    .expect("a parse");
    assert_eq!(comparable(got), comparable(flat));
    drop(seen);
}
