//! The model calls research makes: Scout (is the research enough?), Oracle
//! (what to search next?) and the plain calls the planner, the entity resolver
//! and the gap-round needs-analysis make through `Agent.model`.
//!
//! Scout and Oracle run on the provider's thinking model, as
//! `_resolve_thinking` picks it; the plain calls use the default model.

use super::prompts::{ORACLE_SYSTEM, SCOUT_SYSTEM};
use super::types::{OracleDecision, ScoutReport};
use crate::chat::ResolvedProvider;
use crate::error::AppResult;
use crate::llm::{complete, Call};

/// `Agent.model(prompt, system_prompt=...)`: the default model.
pub(crate) async fn model(
    provider: &ResolvedProvider,
    prompt: &str,
    system: &str,
) -> AppResult<String> {
    complete(
        provider,
        Call {
            prompt,
            system,
            ..Call::default()
        },
    )
    .await
}

/// A call on the thinking model; an empty slot falls back to the default model.
async fn thinking(provider: &ResolvedProvider, prompt: &str, system: &str) -> AppResult<String> {
    complete(
        provider,
        Call {
            prompt,
            system,
            model: Some(&provider.thinking_model),
            ..Call::default()
        },
    )
    .await
}

/// `Agent.Scout`: whether the gathered research is sufficient, or what to ask
/// the reader.
pub(crate) async fn scout(
    provider: &ResolvedProvider,
    concept: &str,
    research: &str,
) -> AppResult<ScoutReport> {
    let prompt = format!("CONCEPT:\n{concept}\n\nRESEARCH PROVIDED:\n{research}");
    let reply = thinking(provider, &prompt, SCOUT_SYSTEM).await?;
    Ok(ScoutReport::from_reply(&reply))
}

/// `Agent.Oracle`: deliberate reflection between research passes, with the
/// follow-up queries it proposes.
pub(crate) async fn oracle(provider: &ResolvedProvider, prompt: &str) -> AppResult<OracleDecision> {
    let reply = thinking(provider, prompt, ORACLE_SYSTEM).await?;
    Ok(OracleDecision::from_reply(&reply))
}
