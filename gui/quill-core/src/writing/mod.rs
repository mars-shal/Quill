//! The long-form writing engine and its pause, resume and cancel control, in Rust:
//! `components/writingEngine.py`, `utilis/generationControl.py`, `utilis/generations.py` and
//! the parts of `Task._write` that drive the engine.
//!
//! | here            | Python                                              |
//! |-----------------|-----------------------------------------------------|
//! | [`Control`]     | `utilis/generationControl.py` `GenerationControl`   |
//! | [`WritingEngine`] | `components/writingEngine.py` `WritingEngine`     |
//! | [`write_document`], [`finalize_document`] | `Task._write` (the writer's slice) |
//! | [`ledger`]      | `utilis/generations.py`, `Task._record_generation`  |
//!
//! A run is: plan the document (the reader's own headings, a template's, or the planner's),
//! then write it section by section against the research corpus, each section with a digest of
//! what the earlier ones said, a word budget, a coherence score and a claim check, then dedupe
//! the whole. Before every model call and every section the run's [`Control`] is checked: a
//! paused run waits, a stopped run returns [`WritingError::Cancelled`], and a failed call holds
//! the run so the reader can retry it without losing the sections already written.
//!
//! Model calls go through [`crate::llm::complete`]; the writing persona is
//! [`crate::prose`]'s `Agent.Quill`. Research and the concept are plain `serde_json::Value`s,
//! shaped as the Python engine receives them.

mod context;
pub mod control;
pub mod engine;
pub mod ledger;
mod model;
pub mod plan;
mod prompts;
pub mod run;
mod section;
mod text;

#[cfg(test)]
mod tests;

use serde_json::Value;

use crate::error::AppError;

pub use self::control::{Cancelled, Control, RunState};
pub use self::engine::{EngineConfig, Outcome, Progress, Status, WritingEngine};
pub use self::ledger::{record_generation, write_record, RunFacts};
/// The writer's rules, which the plagiarism review scores every block against.
pub(crate) use self::prompts::{NATURAL_VOICE_STYLE, RULES_TEXT, TEMPLATE_STYLE_RULES};
pub(crate) use self::run::compose_style;
pub use self::run::{finalize_document, write_document, WriteOptions, WriteOutput, WriteRun};
pub use self::text::{filler_hits, meta_hits};

/// Why a writing call stopped.
#[derive(Debug)]
pub enum WritingError {
    /// The reader stopped the run.
    Cancelled,
    /// A call failed and nobody could retry it (an unattended run, or a failure outside any
    /// model call, such as the embedder).
    Failed(AppError),
}

impl std::fmt::Display for WritingError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            WritingError::Cancelled => f.write_str("generation stopped"),
            WritingError::Failed(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for WritingError {}

impl From<Cancelled> for WritingError {
    fn from(_: Cancelled) -> Self {
        WritingError::Cancelled
    }
}

impl From<AppError> for WritingError {
    fn from(error: AppError) -> Self {
        WritingError::Failed(error)
    }
}

impl From<WritingError> for AppError {
    fn from(error: WritingError) -> Self {
        match error {
            WritingError::Cancelled => AppError::Other("generation stopped".into()),
            WritingError::Failed(error) => error,
        }
    }
}

pub type WritingResult<T> = Result<T, WritingError>;

/// `int(value or 0)` for the numbers a research payload carries.
pub(crate) fn num_int(value: Option<&Value>) -> i64 {
    match value {
        Some(Value::Number(n)) => n
            .as_i64()
            .or_else(|| n.as_f64().map(|f| f as i64))
            .unwrap_or(0),
        Some(Value::Bool(b)) => i64::from(*b),
        Some(Value::String(s)) => s.trim().parse().unwrap_or(0),
        _ => 0,
    }
}

/// `float(value or 0.0)`.
pub(crate) fn num_float(value: Option<&Value>) -> f64 {
    match value {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0),
        Some(Value::Bool(b)) => f64::from(u8::from(*b)),
        Some(Value::String(s)) => s.trim().parse().unwrap_or(0.0),
        _ => 0.0,
    }
}
