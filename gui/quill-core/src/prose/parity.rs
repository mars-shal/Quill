//! Test support for the prose ports: the Python-generated fixtures and the comparison.
//!
//! `tests/fixtures/prose/<module>.json` maps each Python function to a list of cases, each the
//! arguments and the exact result of the real Python (`tests/fixtures/prose/gen_cases.py`).

use std::collections::HashMap;
use std::sync::mpsc::Receiver;
use std::sync::LazyLock;

use serde_json::{json, Value};

use crate::llm::tests::chat_reply;

static FIXTURES: LazyLock<HashMap<&'static str, Value>> = LazyLock::new(|| {
    let raw: [(&str, &str); 6] = [
        (
            "aidetect",
            include_str!("../../tests/fixtures/prose/aidetect.json"),
        ),
        (
            "coherence",
            include_str!("../../tests/fixtures/prose/coherence.json"),
        ),
        (
            "humanizer",
            include_str!("../../tests/fixtures/prose/humanizer.json"),
        ),
        (
            "readability",
            include_str!("../../tests/fixtures/prose/readability.json"),
        ),
        (
            "references",
            include_str!("../../tests/fixtures/prose/references.json"),
        ),
        (
            "structure",
            include_str!("../../tests/fixtures/prose/structure.json"),
        ),
    ];
    raw.into_iter()
        .map(|(name, text)| (name, serde_json::from_str(text).expect("fixture is JSON")))
        .collect()
});

/// The recorded cases of one Python function.
pub(super) fn cases(module: &str, function: &str) -> Vec<Value> {
    FIXTURES[module][function]
        .as_array()
        .unwrap_or_else(|| panic!("no cases for {module}.{function}"))
        .clone()
}

/// Exact equality, except floats, which need only agree to 1e-9 (and must be floats in both).
pub(super) fn assert_same(path: &str, got: &Value, want: &Value) {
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
                assert_same(&format!("{path}[{i}]"), g, w);
            }
        }
        (Value::Object(g), Value::Object(w)) => {
            assert_eq!(g.len(), w.len(), "{path}: keys\n got {got}\n Python {want}");
            for (key, w) in w {
                let g = g
                    .get(key)
                    .unwrap_or_else(|| panic!("{path}: missing {key}\n got {got}\n Python {want}"));
                assert_same(&format!("{path}.{key}"), g, w);
            }
        }
        _ => assert_eq!(got, want, "{path}"),
    }
}

/// The model calls the real Python made against a scripted agent: what each was asked and
/// what the script answered (`null` where the agent raised).
pub(super) struct Trace {
    calls: Vec<(String, f64, Option<String>)>,
}

impl Trace {
    pub(super) fn of(case: &Value) -> Self {
        let calls = case["trace"]
            .as_array()
            .expect("trace")
            .iter()
            .map(|call| {
                (
                    call["prompt"].as_str().expect("prompt").to_string(),
                    call["temperature"].as_f64().expect("temperature"),
                    call["reply"].as_str().map(str::to_string),
                )
            })
            .collect();
        Self { calls }
    }

    /// The provider's answers: a chat completion, or a 400 where the agent raised.
    pub(super) fn replies(&self) -> Vec<(u16, String)> {
        self.calls
            .iter()
            .map(|(_, _, reply)| match reply {
                Some(text) => (200, chat_reply(text)),
                None => (
                    400,
                    json!({ "error": { "message": "scripted failure" } }).to_string(),
                ),
            })
            .collect()
    }

    /// The requests the mock provider saw are the calls Python made, in order: the same user
    /// prompt, the writing model, the writing agent's system prompt and the same temperature.
    pub(super) fn check(&self, name: &str, seen: &Receiver<Value>, model: &str, system: &str) {
        let requests: Vec<Value> = seen.try_iter().collect();
        assert_eq!(
            requests.len(),
            self.calls.len(),
            "{name}: number of model calls"
        );
        for (n, (request, (prompt, temperature, _))) in requests.iter().zip(&self.calls).enumerate()
        {
            assert_eq!(
                request["messages"][1]["content"], *prompt,
                "{name}: prompt of call {n}"
            );
            assert!(
                request["messages"][0]["content"]
                    .as_str()
                    .unwrap()
                    .starts_with(system),
                "{name}: system prompt of call {n}"
            );
            assert_eq!(request["model"], model, "{name}: model of call {n}");
            let sent = request["temperature"].as_f64().unwrap();
            assert!(
                (sent - temperature).abs() < 1e-6,
                "{name}: temperature {sent} of call {n}"
            );
        }
    }
}

/// Two paragraphs of evenly sized, formulaic sentences: prose the detector scores high.
pub(super) fn robotic_document() -> String {
    let sentence = "The framework provides a stable foundation for the analysis of complex data";
    let paragraph = (0..6)
        .map(|_| format!("{sentence}."))
        .collect::<Vec<_>>()
        .join(" ");
    format!("{paragraph}\n\n{paragraph}\n")
}
