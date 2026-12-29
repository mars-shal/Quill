//! Every deterministic part of the writer against the real Python's answers.

use std::collections::HashSet;

use serde_json::{json, Value};

use super::{assert_same, cases, quiet, FakeEmbedder, UNIT};
use crate::llm::tests::provider;
use crate::research::{extract_claims, strip_unverified, verify, Claim, Profile};
use crate::writing::control::Control;
use crate::writing::engine::{EngineConfig, WritingEngine};
use crate::writing::plan::{
    normalise_plan, outline, planning_prompt, salvage_sections, source_plan, template_headings,
    template_outline_lines,
};
use crate::writing::text::{
    clean, digest, drop_repeated_sentences, enforce_length, normalise, strip_heading_echo,
    strip_meta,
};
use crate::writing::{filler_hits, meta_hits};

fn text(value: &Value) -> &str {
    value.as_str().expect("a string")
}

/// Every case of `function`: `check(input, expected_output)`.
fn each(function: &str, mut check: impl FnMut(&Value, &Value)) -> usize {
    let list = cases(function);
    for case in &list {
        check(&case["in"], &case["out"]);
    }
    list.len()
}

fn profile(name: &str) -> Profile {
    match name {
        "historical" => Profile {
            name: "historical".into(),
            decimal_precision_is_signal: true,
            round_specificity_is_signal: true,
            ..Profile::default()
        },
        "engineering" => Profile {
            name: "engineering".into(),
            ..Profile::default()
        },
        _ => Profile::default(),
    }
}

/// An engine over the fake embedder; the provider is never called.
fn with_engine<R>(config: EngineConfig, run: impl FnOnce(&mut WritingEngine<'_>) -> R) -> R {
    let provider = provider("http://127.0.0.1:1", "openai_chat");
    let control = Control::unattended();
    let embedder = FakeEmbedder;
    let mut engine = WritingEngine::new(&provider, &control, &embedder, config);
    run(&mut engine)
}

#[test]
fn the_prompt_constants_are_the_pythons() {
    let constants = &UNIT["constants"];
    use crate::writing::prompts as p;
    assert_eq!(p::PLANNING_PROMPT, text(&constants["planning_prompt"]));
    assert_eq!(p::RULES_TEXT, text(&constants["rules_text"]));
    assert_eq!(p::NATURAL_VOICE_STYLE, text(&constants["natural_voice"]));
    assert_eq!(
        crate::research::GROUNDING_RULES,
        text(&constants["grounding_rules"])
    );
    assert_eq!(
        p::TEMPLATE_STYLE_RULES,
        text(&constants["template_style_rules"])
    );
}

#[test]
fn plans_are_normalised_and_salvaged_as_python_does() {
    let n = each("normalise_plan", |input, want| {
        assert_same("plan", &normalise_plan(input.clone()), want);
    });
    assert!(n >= 15);
    let n = each("salvage_sections", |input, want| {
        assert_same(
            "salvage",
            &Value::Array(salvage_sections(text(input))),
            want,
        );
    });
    assert!(n >= 10);
}

#[test]
fn outlines_follow_python() {
    let n = each("outline", |input, want| {
        let nodes = outline(&input["sections"], text(&input["topic"]));
        let got: Vec<Value> = nodes
            .iter()
            .map(|n| json!([n.level, n.title, n.claim]))
            .collect();
        assert_same("outline", &Value::Array(got), want);
    });
    assert!(n >= 8);
}

#[test]
fn the_planning_prompt_carries_the_topic_and_the_required_structure() {
    let n = each("planning_prompt", |input, want| {
        let got = planning_prompt(text(&input["topic"]), text(&input["requirements"]));
        assert_eq!(got, text(want));
    });
    assert_eq!(n, 2);
}

#[test]
fn string_handling_matches_python() {
    let mut total = 0;
    total += each("clean", |input, want| {
        assert_eq!(clean(text(input)), text(want), "{input}")
    });
    total += each("normalise", |input, want| {
        assert_eq!(normalise(text(input)), text(want), "{input}")
    });
    total += each("strip_heading_echo", |input, want| {
        assert_eq!(strip_heading_echo(text(input)), text(want), "{input}")
    });
    total += each("enforce_length", |input, want| {
        let got = enforce_length(
            text(&input["body"]),
            input["ceiling"].as_u64().unwrap() as usize,
        );
        assert_eq!(got, text(want), "{input}");
    });
    total += each("digest", |input, want| {
        let got = digest(
            text(&input["title"]),
            text(&input["claim"]),
            text(&input["body"]),
        );
        assert_eq!(got, text(want), "{input}");
    });
    total += each("strip_meta", |input, want| {
        assert_eq!(strip_meta(text(input)), text(want), "{input}")
    });
    total += each("meta_hits", |input, want| {
        assert_eq!(json!(meta_hits(text(input))), *want, "{input}")
    });
    total += each("filler_hits", |input, want| {
        assert_eq!(json!(filler_hits(text(input))), *want, "{input}")
    });
    total += each("drop_repeated_sentences", |input, want| {
        let mut seen = HashSet::new();
        let got: Vec<String> = input
            .as_array()
            .unwrap()
            .iter()
            .map(|b| drop_repeated_sentences(text(b), &mut seen))
            .collect();
        assert_eq!(json!(got), *want);
    });
    assert!(total >= 320, "only {total} cases");
}

#[test]
fn dedupe_matches_python() {
    let mut total = 0;
    for (function, threshold) in [("dedupe", 0.94), ("dedupe_low_threshold", 0.5)] {
        total += each(function, |input, want| {
            let config = EngineConfig {
                dedup_threshold: threshold,
                ..Default::default()
            };
            let got = with_engine(config, |e| e.dedupe(text(input), &mut quiet()).unwrap());
            assert_eq!(got, text(want), "{input}");
        });
    }
    assert_eq!(total, 13);
}

#[test]
fn section_prompts_match_python() {
    let n = each("build_body_prompt", |input, want| {
        let int = |key: &str, default: u64| input[key].as_u64().unwrap_or(default) as usize;
        let config = EngineConfig {
            words_per_section: int("words", 220),
            max_words_per_section: int("maxw", 320),
            style: text(&input["style"]).to_string(),
            ..Default::default()
        };
        let digests: Vec<String> = input["digests"]
            .as_array()
            .unwrap()
            .iter()
            .map(|d| text(d).to_string())
            .collect();
        let got = with_engine(config, |e| {
            e.passages = input["passages"].as_array().unwrap().clone();
            e.citations = text(&input["citations"]).to_string();
            e.build_body_prompt(
                text(&input["context"]),
                text(&input["title"]),
                text(&input["claim"]),
                &digests,
                text(&input["note"]),
            )
        });
        assert_eq!(got, text(want));
    });
    assert_eq!(n, 8);
}

#[test]
fn section_support_matches_python() {
    let n = each("section_support", |input, want| {
        let got = with_engine(EngineConfig::default(), |e| {
            e.section_support(
                text(&input["title"]),
                text(&input["claim"]),
                text(&input["context"]),
            )
        });
        match want {
            Value::Null => assert_eq!(got, None, "{input}"),
            want => assert!(
                (got.expect("a score") - want.as_f64().unwrap()).abs() < 1e-9,
                "{input}: {got:?} vs {want}"
            ),
        }
    });
    assert_eq!(n, 6);
}

fn claims_of(claims: &[Claim]) -> Value {
    Value::Array(claims.iter().map(Claim::to_value).collect())
}

#[test]
fn claims_are_extracted_as_python_extracts_them() {
    let n = each("extract_claims", |input, want| {
        let claims = extract_claims(text(&input["text"]), &profile(text(&input["profile"])));
        assert_same(&format!("claims of {input}"), &claims_of(&claims), want);
    });
    assert!(n >= 150, "only {n} cases");
}

#[test]
fn claims_are_verified_against_the_corpus_as_python_does() {
    let n = each("verify", |input, want| {
        let profile = profile(text(&input["profile"]));
        let mut claims = extract_claims(text(&input["text"]), &profile);
        let got = verify(&mut claims, text(&input["corpus"]), &profile);
        assert_same(&format!("verify of {input}"), &got, want);
    });
    assert!(n >= 60, "only {n} cases");
}

#[test]
fn unverified_sentences_are_stripped_as_python_strips_them() {
    let n = each("strip_unverified", |input, want| {
        let profile = profile(text(&input["profile"]));
        let body = text(&input["text"]);
        let mut claims = extract_claims(body, &profile);
        if !claims.is_empty() {
            verify(&mut claims, text(&input["corpus"]), &profile);
        }
        let unverified: Vec<Claim> = claims
            .iter()
            .filter(|c| c.signal != "corroborated")
            .cloned()
            .collect();
        let (a, dropped_a) = strip_unverified(body, &unverified);
        let (b, dropped_b) = strip_unverified(body, &claims);
        let got = json!({ "unverified": [a, dropped_a], "all": [b, dropped_b] });
        assert_eq!(got, *want, "{input}");
    });
    assert!(n >= 100, "only {n} cases");
}

#[test]
fn the_profile_is_detected_as_python_detects_it() {
    let n = each("profile_detect", |input, want| {
        let p = Profile::detect(text(&input["concept"]), text(&input["prompt"]));
        let got = json!([
            p.name,
            p.decimal_precision_is_signal,
            p.round_specificity_is_signal
        ]);
        assert_eq!(got, *want, "{input}");
    });
    assert_eq!(n, 7);
}

#[test]
fn the_readers_headings_and_a_template_become_the_plan_as_in_python() {
    let n = each("source_plan", |input, want| {
        assert_same(
            "source_plan",
            &source_plan(&input["document"], text(&input["prompt"])),
            want,
        );
    });
    assert_eq!(n, 5);
    each("template_outline_lines", |input, want| {
        assert_eq!(json!(template_outline_lines(text(input))), *want, "{input}");
    });
    each("template_headings", |input, want| {
        assert_eq!(json!(template_headings(text(input))), *want, "{input}");
    });
}
