//! Tests for the writing engine.
//!
//! `tests/fixtures/writing/` holds what the real Python produced (`gen_cases.py`): the
//! deterministic functions case by case (`unit.json`), whole runs with their scripted replies
//! (`runs.json`) and the generation ledger (`ledger.json`). Nothing here reaches a real
//! provider: model calls go to a local OpenAI-compatible stand-in.

mod control;
mod ledger;
mod parity;
mod runs;

use std::sync::LazyLock;

use serde_json::Value;

use crate::embed::Embed;

pub(super) static UNIT: LazyLock<Value> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../../../tests/fixtures/writing/unit.json"))
        .expect("unit fixture")
});

pub(super) static RUNS: LazyLock<Vec<Value>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../../../tests/fixtures/writing/runs.json"))
        .expect("runs fixture")
});

pub(super) static LEDGER: LazyLock<Value> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../../../tests/fixtures/writing/ledger.json"))
        .expect("ledger fixture")
});

/// The recorded cases of one Python function.
pub(super) fn cases(function: &str) -> Vec<Value> {
    UNIT[function]
        .as_array()
        .unwrap_or_else(|| panic!("no cases for {function}"))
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
            let keys = |m: &serde_json::Map<String, Value>| {
                let mut k: Vec<String> = m.keys().cloned().collect();
                k.sort();
                k
            };
            assert_eq!(keys(g), keys(w), "{path}: keys\n got {got}\n Python {want}");
            for (key, w) in w {
                assert_same(&format!("{path}.{key}"), &g[key], w);
            }
        }
        _ => assert_eq!(got, want, "{path}"),
    }
}

/// The embedder `gen_cases.py`'s `FakeEmbedder` is: 16 signed bag-of-words buckets.
pub(super) struct FakeEmbedder;

impl Embed for FakeEmbedder {
    fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, String> {
        Ok(texts.iter().map(|t| vector(t)).collect())
    }
}

fn vector(text: &str) -> Vec<f32> {
    let mut out = vec![0.0f32; 16];
    let lower = text.to_lowercase();
    for token in lower
        .split(|c: char| !(c.is_ascii_lowercase() || c.is_ascii_digit()))
        .filter(|t| !t.is_empty())
    {
        let h: u32 = token
            .chars()
            .enumerate()
            .map(|(i, c)| c as u32 * (i as u32 + 1))
            .sum();
        out[(h % 16) as usize] += if (h / 16) % 2 == 0 { 1.0 } else { -1.0 };
    }
    out
}

/// A progress sink that ignores everything.
pub(super) fn quiet() -> impl FnMut(&str, Value) + Send {
    |_, _| {}
}
