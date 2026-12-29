//! Parity with `components/claimAudit.py` and the sidecar's `_audit` handler:
//! `tests/fixtures/audit/` holds what the real Python made of the inputs listed in
//! `gen_cases.py`, with the MiniLM vectors it embedded them with. The judge's model is a
//! mock OpenAI-compatible server that replays the Python's replies in order.

use std::sync::Mutex;

use serde_json::json;

use super::*;
use crate::concepts::tests::{assert_calls, replay, same, temp_pool, FixtureEmbed};

const VECTORS: &str = include_str!("../../tests/fixtures/audit/vectors.json");

fn fixture(json: &str) -> Value {
    serde_json::from_str(json).expect("a valid fixture")
}

fn parity() -> Value {
    fixture(include_str!("../../tests/fixtures/audit/parity_cases.json"))
}

fn list(value: &Value) -> Vec<Value> {
    value.as_array().expect("a list").clone()
}

#[test]
fn claims_are_extracted_as_the_python_does() {
    let cases = list(&parity()["extract_claims"]);
    assert_eq!(cases.len(), 20);
    for case in cases {
        let min_words = case["min_words"].as_u64().map_or(MIN_WORDS, |n| n as usize);
        let max_claims = case["max_claims"]
            .as_u64()
            .map_or(MAX_CLAIMS, |n| n as usize);
        let got: Vec<Value> =
            extract_claims(case["markdown"].as_str().unwrap(), min_words, max_claims)
                .iter()
                .map(Claim::to_value)
                .collect();
        same(
            &case["markdown"].to_string(),
            &json!(got),
            &case["expect"],
            &[],
        );
    }
}

#[test]
fn verdicts_are_read_as_the_python_reads_them() {
    let cases = list(&parity()["parse_verdict"]);
    assert_eq!(cases.len(), 44);
    for case in cases {
        let reply = case["reply"].as_str().unwrap();
        assert_eq!(parse_verdict(reply), case["expect"].as_str(), "{reply:?}");
    }
}

#[test]
fn judge_prompts_are_the_pythons() {
    let cases = list(&parity()["judge_prompt"]);
    assert_eq!(cases.len(), 28);
    for case in cases {
        let support = list(&case["support"]);
        let got = judge_prompt(
            case["claim"].as_str().unwrap(),
            &support,
            case["max_passages"].as_u64().unwrap() as usize,
        );
        assert_eq!(got, case["expect"].as_str().unwrap(), "{}", case["claim"]);
    }
}

/// Answers each claim with the verdict the Python's callback gave it, and notes what it was shown.
struct MapJudge {
    verdicts: HashMap<String, Option<String>>,
    seen: Mutex<Vec<Value>>,
}

impl Judge for MapJudge {
    fn judge<'a>(
        &'a self,
        claim: &'a Claim,
        support: &'a [Value],
    ) -> Pin<Box<dyn Future<Output = Option<String>> + Send + 'a>> {
        Box::pin(async move {
            self.seen
                .lock()
                .unwrap()
                .push(json!({"claim": claim.id, "support": support}));
            self.verdicts.get(&claim.text).cloned().flatten()
        })
    }
}

fn options_of(options: &Value) -> AuditOptions {
    let mut out = AuditOptions::default();
    if let Some(n) = options["top_k"].as_u64() {
        out.top_k = n as usize;
    }
    if let Some(n) = options["support_threshold"].as_f64() {
        out.support_threshold = n;
    }
    if let Some(n) = options["min_overlap"].as_f64() {
        out.min_overlap = n;
    }
    out
}

fn runs() -> Vec<Value> {
    list(&fixture(include_str!(
        "../../tests/fixtures/audit/runs.json"
    )))
}

#[tokio::test]
async fn audit_scenarios_match_the_python() {
    let embed = FixtureEmbed::new(VECTORS);
    let all = runs();
    assert_eq!(all.len(), 13);
    for run in &all {
        let name = run["name"].as_str().unwrap();
        let markdown = run["markdown"].as_str().unwrap();
        let passages = list(&run["passages"]);
        let options = options_of(&run["options"]);
        let got = match run["kind"].as_str().unwrap() {
            "audit" => match run["judge"].as_object() {
                None => audit(markdown, &passages, &embed, &options, None).await,
                Some(verdicts) => {
                    let judge = MapJudge {
                        verdicts: verdicts
                            .iter()
                            // A callback that raised kept the deterministic verdict, as `None` does.
                            .map(|(text, v)| {
                                (
                                    text.clone(),
                                    v.as_str().filter(|v| *v != "raise").map(str::to_string),
                                )
                            })
                            .collect(),
                        seen: Mutex::default(),
                    };
                    let got = audit(markdown, &passages, &embed, &options, Some(&judge)).await;
                    let seen = Value::Array(judge.seen.lock().unwrap().clone());
                    same(
                        &format!("{name}: what the judge saw"),
                        &seen,
                        &run["judged"],
                        &[],
                    );
                    got
                }
            },
            "agent" => {
                let (provider, requests) = replay(&run["calls"]);
                let judge = AgentJudge::new(provider);
                let got = audit(markdown, &passages, &embed, &options, Some(&judge)).await;
                assert_calls(name, &requests, &run["calls"]);
                got
            }
            other => panic!("unknown scenario kind {other}"),
        };
        same(name, &got, &run["expect"], &[]);
    }
}

#[tokio::test]
async fn documents_are_audited_against_their_stored_passages() {
    let embed = FixtureEmbed::new(VECTORS);
    let cases = list(&fixture(include_str!(
        "../../tests/fixtures/audit/documents.json"
    )));
    assert_eq!(cases.len(), 13);
    for case in cases {
        let name = case["name"].as_str().unwrap();
        let (pool, _dir) = temp_pool().await;
        for (key, record) in case["records"].as_object().unwrap() {
            let (kind, id) = key.split_once(':').unwrap();
            match kind {
                "written" => workspace::save_written(&pool, id, record).await.unwrap(),
                _ => workspace::save_research(&pool, id, record).await.unwrap(),
            }
        }
        let body = &case["body"];
        let got = audit_document(
            &pool,
            body["text"].as_str().unwrap(),
            body["document_id"].as_str().unwrap_or(""),
            &embed,
            None,
        )
        .await;
        if case["status"] == 400 {
            let message = case["expect"]["error"].as_str().unwrap();
            assert!(
                matches!(&got, Err(AppError::Validation(m)) if m == message),
                "{name}: {got:?}"
            );
        } else {
            same(name, &got.unwrap(), &case["expect"], &[]);
        }
    }
}

#[tokio::test]
async fn a_judge_reaches_the_document_audit() {
    let embed = FixtureEmbed::new(VECTORS);
    let all = runs();
    let run = all
        .iter()
        .find(|r| r["name"] == "a judge overrules")
        .unwrap();
    let (pool, _dir) = temp_pool().await;
    let passages = json!({"passages": run["passages"]});
    workspace::save_research(&pool, "doc", &passages)
        .await
        .unwrap();
    let judge = MapJudge {
        verdicts: run["judge"]
            .as_object()
            .unwrap()
            .iter()
            .map(|(text, v)| (text.clone(), v.as_str().map(str::to_string)))
            .collect(),
        seen: Mutex::default(),
    };
    let got = audit_document(
        &pool,
        run["markdown"].as_str().unwrap(),
        "doc",
        &embed,
        Some(&judge),
    )
    .await
    .unwrap();
    same("judged document audit", &got, &run["expect"], &[]);
}
