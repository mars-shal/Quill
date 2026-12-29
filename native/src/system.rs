//! Settings, System: what this installation depends on, checked from Rust.
//!
//! The report is the JSON the System panel reads, built when the reader opens the panel or
//! presses Check again and never at startup:
//!
//! ```text
//! { "app":    { "version", "platform", "workspace" },
//!   "search": { "query", "results", "ok", "detail" },
//!   "models": { "embedding": { "ready", "detail" }, "ocr": { "ready", "detail" } },
//!   "ledger": { "path", "table" } }
//! ```
//!
//! `search` is a real query through `quill_core::websearch`, the search research uses;
//! `models` loads the bundled embedding and OCR models; `ledger` is where the generation
//! records `quill_core::pipeline` writes are kept.

use quill_core::embed::Embed;
use serde_json::{Value, json};

use crate::backend::Ctx;

/// The query the search check sends.
const PROBE: &str = "quill health";

/// The table the generation ledger lives in (`generation:{run}` rows of `kind = 'generation'`).
const LEDGER_TABLE: &str = "workspace_research";

/// Tests reach neither the web nor the real models: a check runs only when the test has
/// pointed it at a stand-in with `var`.
fn allowed(var: &str) -> Result<(), String> {
    if cfg!(test) && std::env::var_os(var).is_none_or(|v| v.is_empty()) {
        return Err(format!("not checked: tests only check against a stand-in set in {var}"));
    }
    Ok(())
}

fn search(ctx: &Ctx) -> Value {
    let hits = allowed("QUILL_WEBSEARCH_BASE").map(|()| ctx.block(quill_core::websearch::search(PROBE, 5)));
    let (results, detail) = match &hits {
        Ok(hits) if hits.is_empty() => (0, "No provider returned a result for the test query.".to_string()),
        Ok(hits) => (hits.len(), String::new()),
        Err(reason) => (0, reason.clone()),
    };
    json!({"query": PROBE, "results": results, "ok": results > 0, "detail": detail})
}

fn model(loaded: Result<(), String>) -> Value {
    json!({"ready": loaded.is_ok(), "detail": loaded.err().unwrap_or_default()})
}

fn embedding() -> Value {
    model(
        allowed(crate::embed::MODEL_DIR_ENV).and_then(|()| crate::embed::local().embed(&[PROBE.to_string()]).map(drop)),
    )
}

fn ocr() -> Value {
    model(allowed(crate::ocr::MODEL_DIR_ENV).and_then(|()| crate::ocr::ready()))
}

pub fn report(ctx: &Ctx) -> Value {
    json!({
        "app": {
            "version": env!("CARGO_PKG_VERSION"),
            "platform": std::env::consts::OS,
            "workspace": ctx.data_dir.display().to_string(),
        },
        "search": search(ctx),
        "models": {"embedding": embedding(), "ocr": ocr()},
        "ledger": {"path": ctx.data_dir.join("quill.db").display().to_string(), "table": LEDGER_TABLE},
    })
}
