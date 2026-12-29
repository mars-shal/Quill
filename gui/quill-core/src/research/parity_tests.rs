//! Parity with the Python helpers: `tests/fixtures/research/parity_cases.json`
//! holds what the real functions in `components/researchEngine.py` and
//! `utilis/{passages,coverage,drift,grounding}.py` return for the inputs listed
//! in `gen_cases.py`. A failing case names the section, the case and the field.

use std::sync::OnceLock;

use serde_json::{json, Value};

use super::coverage::{self, UBIQUITY_FRACTION};
use super::drift::detect_drift;
use super::grounding::{extract_claims, strip_unverified, verify, Claim, Profile};
use super::passages::{build_passages, chunk_text, source_id, Passage, Source};
use super::text::content_tokens;
use crate::embed::Embed;

pub(super) fn cases() -> &'static Value {
    static CASES: OnceLock<Value> = OnceLock::new();
    CASES.get_or_init(|| {
        serde_json::from_str(include_str!(
            "../../tests/fixtures/research/parity_cases.json"
        ))
        .expect("parity_cases.json is valid JSON")
    })
}

pub(super) fn section(name: &str) -> &'static Value {
    cases()
        .get(name)
        .unwrap_or_else(|| panic!("parity_cases.json has no section {name}"))
}

pub(super) fn rows(value: &'static Value) -> &'static Vec<Value> {
    value.as_array().expect("an array")
}

/// Compares two JSON values, naming where they first differ.
pub(super) fn same(label: &str, got: &Value, want: &Value) {
    assert!(
        got == want,
        "{label}\n  rust:   {}\n  python: {}",
        short(got),
        short(want)
    );
}

fn short(value: &Value) -> String {
    let text = value.to_string();
    if text.chars().count() > 1500 {
        format!("{}...", text.chars().take(1500).collect::<String>())
    } else {
        text
    }
}

pub(super) fn str_of(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}

/// The embedder both languages use: counts of FNV-1a hashed words in 512 buckets.
pub(super) struct BagEmbed;

impl Embed for BagEmbed {
    fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, String> {
        Ok(texts
            .iter()
            .map(|text| {
                let mut vector = vec![0.0f32; 512];
                for token in super::text::re!(r"[a-z0-9]+").find_iter(&text.to_lowercase()) {
                    let hash = token.as_str().bytes().fold(2_166_136_261u32, |h, b| {
                        (h ^ u32::from(b)).wrapping_mul(16_777_619)
                    });
                    vector[hash as usize % 512] += 1.0;
                }
                vector
            })
            .collect())
    }
}

// ---------------------------------------------------------------------------
// passages
// ---------------------------------------------------------------------------

#[test]
fn source_ids_match_python() {
    for case in rows(&section("passages")["source_ids"]) {
        let got = match source_id(str_of(&case["url"]), str_of(&case["doi"])) {
            Ok(id) => json!({ "ok": id }),
            Err(_) => json!({ "error": "ValueError" }),
        };
        same(&format!("source_id {case}"), &got, &case["result"]);
    }
}

#[test]
fn chunks_match_python() {
    for case in rows(&section("passages")["chunks"]) {
        let max = case["max_chars"].as_u64().unwrap() as usize;
        let got = json!(chunk_text(str_of(&case["text"]), max));
        same(
            &format!("chunk_text {} max {max}", case["name"]),
            &got,
            &case["chunks"],
        );
    }
}

#[test]
fn sources_and_passages_match_python() {
    for case in rows(&section("passages")["built"]) {
        let want = &case["source"];
        let source = Source::build(
            str_of(&case["url"]),
            str_of(&case["doi"]),
            str_of(&want["title"]),
            "web",
            false,
            false,
            "V",
            Some(2020),
            str_of(&case["text"]),
        )
        .expect("a source");
        let label = format!("{} max {}", case["name"], case["max_chars"]);
        same(&format!("source {label}"), &source.to_value(true), want);
        let max = case["max_chars"].as_u64().unwrap() as usize;
        let got: Vec<Value> = build_passages(&source, max)
            .iter()
            .map(Passage::to_value)
            .collect();
        same(&format!("passages {label}"), &json!(got), &case["passages"]);
    }
}

// ---------------------------------------------------------------------------
// coverage
// ---------------------------------------------------------------------------

#[test]
fn missing_terms_match_python() {
    let coverage_cases = section("coverage");
    for case in rows(&coverage_cases["ranked"]) {
        let corpus = str_of(&coverage_cases["corpora"][str_of(&case["corpus"])]);
        let limit = case["limit"].as_u64().map(|n| n as usize);
        let section_text = str_of(&case["section"]);
        let label = format!("{} / {section_text:?} / {limit:?}", case["corpus"]);
        same(
            &format!("missing_terms {label}"),
            &json!(coverage::missing_terms(section_text, corpus, limit)),
            &case["terms"],
        );
        let plain = coverage::ranked_missing_terms(
            section_text,
            &coverage::page_blocks(corpus),
            None,
            UBIQUITY_FRACTION,
            coverage::MIN_TERM_LEN,
            limit,
        );
        same(
            &format!("plain tokens {label}"),
            &json!(plain),
            &case["plain"],
        );
    }
    // The tokeniser the engine passes in is the engine's own.
    assert!(content_tokens("The arena and the new stadium").contains("arena"));
}

#[test]
fn page_blocks_and_coverage_match_python() {
    let coverage_cases = section("coverage");
    for case in rows(&coverage_cases["blocks"]) {
        same(
            "page_blocks",
            &json!(coverage::page_blocks(str_of(&case["corpus"]))),
            &case["blocks"],
        );
    }
    for case in rows(&coverage_cases["coverage"]) {
        let corpus = str_of(&coverage_cases["corpora"][str_of(&case["corpus"])]);
        let terms: Vec<String> = case["terms"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| str_of(t).to_string())
            .collect();
        same(
            &format!("coverage {}", case["corpus"]),
            &coverage::coverage(corpus, &terms),
            &case["result"],
        );
    }
}

#[test]
fn budgets_and_flags_match_python() {
    for case in rows(&section("coverage")["budgets"]) {
        let raw = case["raw"].as_str();
        for (name, default, max) in [
            ("queries", 4, 5),
            ("pages", 10, 12),
            ("sections", 5, 8),
            ("rounds", 2, 3),
        ] {
            same(
                &format!("budget {name} {raw:?}"),
                &json!(coverage::budget_of(raw, default, max)),
                &case[name],
            );
        }
    }
    for case in rows(&section("coverage")["flags"]) {
        same(
            &format!("flag {case}"),
            &json!(coverage::enabled_of(case["raw"].as_str())),
            &case["enabled"],
        );
    }
}

// ---------------------------------------------------------------------------
// drift
// ---------------------------------------------------------------------------

#[test]
fn drift_matches_python() {
    for case in rows(section("drift")) {
        let pages: Option<Vec<Value>> = case["pages"].as_array().cloned();
        let got = detect_drift(
            str_of(&case["concept"]),
            str_of(&case["prompt"]),
            str_of(&case["corpus"]),
            pages.as_deref(),
        );
        same(&format!("drift {}", case["name"]), &got, &case["result"]);
    }
}

// ---------------------------------------------------------------------------
// grounding
// ---------------------------------------------------------------------------

fn profile(name: &str) -> Profile {
    match name {
        "historical" => Profile::detect("the Roman colosseum", ""),
        "engineering" => Profile::detect("a firmware sensor", ""),
        _ => Profile::default(),
    }
}

fn profile_row(profile: &Profile) -> Value {
    json!({
        "name": profile.name,
        "decimal_precision_is_signal": profile.decimal_precision_is_signal,
        "round_specificity_is_signal": profile.round_specificity_is_signal,
        "authority_clusters_are_signal": profile.authority_clusters_are_signal,
        "external_search_cap": profile.external_search_cap,
        "max_rewrite_attempts": profile.max_rewrite_attempts,
    })
}

#[test]
fn grounding_profiles_match_python() {
    let grounding = section("grounding");
    for case in rows(&grounding["detect"]) {
        let got = Profile::detect(str_of(&case["concept"]), str_of(&case["prompt"]));
        same("Profile.detect", &profile_row(&got), &case["profile"]);
    }
    for case in rows(&grounding["forced"]) {
        let fallback = Profile {
            name: "fallback".into(),
            ..Profile::default()
        };
        let got = Profile::forced(str_of(&case["raw"]), Some(fallback));
        same(
            &format!("from_env {}", case["raw"]),
            &profile_row(&got),
            &case["profile"],
        );
    }
    assert_eq!(
        super::grounding::GROUNDING_RULES,
        grounding["rules"].as_str().unwrap()
    );
}

#[test]
fn extracted_claims_match_python() {
    for case in rows(&section("grounding")["extract"]) {
        let claims = extract_claims(str_of(&case["text"]), &profile(str_of(&case["profile"])));
        let got: Vec<Value> = claims.iter().map(Claim::to_value).collect();
        same(
            &format!("extract_claims {} {:?}", case["profile"], case["text"]),
            &json!(got),
            &case["claims"],
        );
    }
}

#[test]
fn verification_matches_python() {
    let grounding = section("grounding");
    for case in rows(&grounding["verify"]) {
        let profile = profile(str_of(&case["profile"]));
        let corpus = str_of(&grounding["corpora"][str_of(&case["corpus"])]);
        let text = str_of(&case["text"]);
        let mut claims = extract_claims(text, &profile);
        let report = verify(&mut claims, corpus, &profile);
        let label = format!("{} {} {text:?}", case["profile"], case["corpus"]);
        same(&format!("verify {label}"), &report, &case["report"]);
        let (stripped, dropped) = strip_unverified(text, &claims);
        same(
            &format!("strip {label}"),
            &json!(stripped),
            &case["stripped"],
        );
        same(
            &format!("dropped {label}"),
            &json!(dropped),
            &case["dropped"],
        );
    }
}
