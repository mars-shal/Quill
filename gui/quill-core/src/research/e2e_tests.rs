//! A research run against local stand-ins: the search providers, the fetched
//! pages and PDFs, and an OpenAI-compatible model, all on 127.0.0.1.
//!
//! `tests/fixtures/research/e2e.json` holds what the real Python
//! `ResearchEngine.run` made of the same scripted run (see `gen_e2e.py`): the
//! prompts it sent, the queries it searched, the pages it fetched, the payload it
//! returned and the pages it kept. The Rust engine is driven through the same
//! data and must make the same calls in the same order and return the same payload.

use serde_json::{json, Value};

use super::mock::*;
use super::parity_tests::{same, BagEmbed};
use super::*;

// ---------------------------------------------------------------------------
// The same run as Python
// ---------------------------------------------------------------------------

#[tokio::test]
async fn runs_match_python_call_for_call_and_payload_for_payload() {
    for case in fixture() {
        let name = case["name"].as_str().unwrap();
        let python = &case["python"];
        let mock = site(case);
        let llm = python["llm"].as_array().unwrap();
        let replies: Vec<&str> = llm.iter().map(|c| c["reply"].as_str().unwrap()).collect();
        let (provider, requests) = model(&replies);
        let mut seen: Seen = Vec::new();
        let mut progress = |event: &str, data: Value| seen.push((event.to_string(), data));
        let embedder = BagEmbed;
        let mut engine =
            ResearchEngine::new(&provider, Some(&embedder), options_of(case, &mock.base))
                .with_progress(&mut progress);
        let payload = engine
            .run(
                case["concept"].as_str().unwrap(),
                "doc-1",
                case["prompt"].as_str().unwrap(),
            )
            .await
            .unwrap_or_else(|err| panic!("{name}: {err}"));
        let kept: Vec<Value> = engine.last_pages.iter().map(Page::to_value).collect();
        drop(engine);

        // The same calls in the same order: searches, fetches and prompts.
        same(
            &format!("{name}: requests"),
            &json!(events(&mock)),
            &python["events"],
        );
        let sent: Vec<Value> = requests.try_iter().collect();
        assert_eq!(sent.len(), llm.len(), "{name}: model calls");
        for (i, (got, want)) in sent.iter().zip(llm).enumerate() {
            let kind = want["kind"].as_str().unwrap();
            let label = format!("{name}: call {i} ({kind})");
            let thinking = matches!(kind, "scout" | "oracle");
            assert_eq!(
                got["model"],
                if thinking {
                    "think-model"
                } else {
                    "test-model"
                },
                "{label} model"
            );
            let want_prompt = json!(want["prompt"]
                .as_str()
                .unwrap()
                .replace("http://mock.test", &mock.base));
            same(
                &format!("{label} prompt"),
                &got["messages"][1]["content"],
                &want_prompt,
            );
            let system = got["messages"][0]["content"].as_str().unwrap();
            let want_system = want["system"].as_str().unwrap();
            assert!(system.starts_with(want_system), "{label} system prompt");
            assert!(
                system[want_system.len()..].starts_with("\n\nLANGUAGE:"),
                "{label} language rule"
            );
        }

        // The same result.
        let want = retarget(&python["payload"], &mock.base);
        for key in want.as_object().unwrap().keys() {
            same(&format!("{name}: payload.{key}"), &payload[key], &want[key]);
        }
        assert_eq!(
            payload.as_object().unwrap().len(),
            want.as_object().unwrap().len(),
            "{name}: payload keys"
        );
        same(
            &format!("{name}: last_pages"),
            &json!(kept),
            &retarget(&json!({"pages": python["last_pages"]}), &mock.base)["pages"],
        );
        assert!(!seen.is_empty(), "{name}: progress");
    }
}

#[tokio::test]
async fn progress_reports_stages_entity_decisions_and_drift() {
    let case = fixture().iter().find(|c| c["name"] == "drifting").unwrap();
    let mock = site(case);
    let llm = case["python"]["llm"].as_array().unwrap();
    let replies: Vec<&str> = llm.iter().map(|c| c["reply"].as_str().unwrap()).collect();
    let (provider, _requests) = model(&replies);
    let mut seen: Seen = Vec::new();
    let mut progress = |event: &str, data: Value| seen.push((event.to_string(), data));
    let embedder = BagEmbed;
    let payload = ResearchEngine::new(&provider, Some(&embedder), options_of(case, &mock.base))
        .with_progress(&mut progress)
        .run(
            case["concept"].as_str().unwrap(),
            "",
            case["prompt"].as_str().unwrap(),
        )
        .await
        .expect("a run");
    let steps = |event: &str| -> Vec<String> {
        seen.iter()
            .filter(|(name, _)| name == event)
            .map(|(_, data)| data["step"].as_str().unwrap_or_default().to_string())
            .collect()
    };
    let stages = steps("stage");
    assert_eq!(
        stages.first().map(String::as_str),
        Some("Searching the web")
    );
    assert!(
        stages.contains(&"Reading a source".to_string()),
        "{stages:?}"
    );
    assert!(
        stages.windows(2).all(|pair| pair[0] != pair[1]),
        "a label repeats only when something came between: {stages:?}"
    );
    let entity = steps("entity");
    assert!(
        entity[0].starts_with(
            "Resolved the demolition of the old stadium -> FALLBACK (no search results"
        ),
        "{entity:?}"
    );
    assert_eq!(
        steps("drift"),
        if payload["drift"]["drift_detected"] == json!(true) {
            vec![format!(
                "Research drift: {}",
                payload["drift"]["signal"].as_str().unwrap()
            )]
        } else {
            Vec::new()
        }
    );
    assert_eq!(payload["low_research"], true);
    assert_eq!(payload["rescue_rounds"], 2);
}
