//! The writer's model calls: `Agent.model` with its hold-for-resume loop, and the two personas
//! the engine speaks through, `Agent.atlas` (the planner) and `Agent.Quill` (the section
//! writer).
//!
//! The provider call itself (`llm::complete`) retries and recovers on its own. What this layer
//! adds is the part of `Agent.model` that belongs to a long run: a checkpoint before every
//! attempt, and, when the attempt still fails, a hold on the [`Control`] so the reader can
//! press play and retry that same call instead of losing the run.

use super::control::Control;
use super::{WritingError, WritingResult};
use crate::chat::ResolvedProvider;
use crate::error::AppError;
use crate::llm::{self, Call};
use crate::prose::{collapse, QUILL_SYSTEM};

/// `Agent.atlas`'s system prompt, word for word.
const ATLAS_SYSTEM: &str = super::prompts::ATLAS_SYSTEM;

/// What a token-saving run caps every answer at (`api.py`'s `max_output_tokens`).
pub const TOKEN_SAVING_MAX_TOKENS: u32 = 900;

/// `_model_error_text` and `_control_error_text`: a concise, reader-readable reason for a
/// failed call. White space collapses and the text stops at 400 characters. (The Python
/// versions prefix the exception class name; a Rust error carries its message only.)
pub(super) fn error_text(error: &AppError) -> String {
    let message = collapse(&error.to_string());
    if message.chars().count() > 400 {
        let cut: String = message.chars().take(397).collect();
        format!("{}...", cut.trim_end())
    } else if message.is_empty() {
        "Error".to_string()
    } else {
        message
    }
}

/// One provider and the gate its calls pass through.
pub(super) struct Model<'a> {
    pub provider: &'a ResolvedProvider,
    pub control: &'a Control,
    /// The output ceiling of a token-saving run.
    pub max_tokens: Option<u32>,
}

impl Model<'_> {
    /// `Agent.model`: one call, held for the reader when the provider fails it.
    ///
    /// `model` is a slot's model (the writing slot's, or `None` for the default). Resuming
    /// retries this exact call. An unattended run has nobody to resume it, so the error
    /// goes to the caller instead.
    pub async fn call(
        &self,
        prompt: &str,
        system: &str,
        model: Option<&str>,
        temperature: Option<f32>,
    ) -> WritingResult<String> {
        let name = model
            .filter(|m| !m.trim().is_empty())
            .unwrap_or(&self.provider.model)
            .trim()
            .to_string();
        loop {
            self.control.checkpoint().await?;
            let call = Call {
                prompt,
                system,
                model,
                temperature,
                max_tokens: self.max_tokens,
            };
            match llm::complete(self.provider, call).await {
                Ok(text) => return Ok(text),
                Err(error) => {
                    if self.control.is_unattended() {
                        return Err(WritingError::Failed(error));
                    }
                    tracing::warn!("[model] {name} failed: {error}; holding for resume");
                    self.control
                        .interrupt(&error_text(&error), "model", Some(&name))
                        .await?;
                }
            }
        }
    }

    /// `Agent.atlas`: the planner's call, on the provider's default model.
    pub async fn atlas(&self, prompt: &str) -> WritingResult<String> {
        self.call(prompt, ATLAS_SYSTEM, None, None).await
    }

    /// `Agent.Quill(prompt, temperature=...)`: the writing persona on the writing slot's
    /// model. The persona's system prompt is `prose::quill`'s; this differs from it only in
    /// taking no temperature on a first attempt and the token-saving ceiling.
    pub async fn quill(&self, prompt: &str, temperature: Option<f32>) -> WritingResult<String> {
        self.call(
            prompt,
            QUILL_SYSTEM,
            Some(&self.provider.writing_model),
            temperature,
        )
        .await
    }
}
