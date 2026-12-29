//! Targeted correction for machine-sounding prose (`components/humanizer.py`).
//!
//! Three layers, each cheap enough to run on a real document:
//!
//! 1. **Screen**: [`aidetect::detect`](super::aidetect::detect) scores the document and ranks
//!    its paragraphs. Only blocks above the threshold are considered.
//! 2. **Correct**: flagged paragraphs are rewritten in small batches with the same rules the
//!    natural-voice style asks for. The prompt forbids new facts, and a reply that loses a
//!    marker simply leaves that paragraph alone.
//! 3. **Verify**: the document is scored again. A round that does not lower the risk is
//!    discarded, so the pass can never make the text worse by its own measure.
//!
//! It is bounded: `max_paragraphs` and `rounds` are caps, and every value can be tuned by
//! environment (`QUILL_HUMANIZE_THRESHOLD`, `QUILL_HUMANIZE_PARAGRAPHS`,
//! `QUILL_HUMANIZE_ROUNDS`).

use std::collections::HashMap;

use serde_json::{json, Map, Value};

use super::aidetect::{analyse, blocks, Paragraph};
use super::{collapse, marks, sentence_ends};
use crate::chat::ResolvedProvider;

/// The rewrite prompt, word for word.
pub const PROMPT: &str = r#"You are a line editor. Rewrite each numbered paragraph so it reads
like a careful human academic wrote it, not a model.

Keep every fact, number, citation and claim. Add nothing. Do not summarise and
do not merge paragraphs.

Rules for every paragraph:
- Vary sentence length between 6 and 18 words, and include at least one short
  sentence of 4-7 words.
- Never open a sentence with "This", "These", "It is", "There is" or "We".
- Use one contraction where it sounds natural ("doesn't", "isn't", "can't").
- No stock transitions: Furthermore, Moreover, Additionally, Therefore, Thus.
- No three-item lists joined by commas.
- Lead with a concrete subject and an active verb.
- Keep the meaning and roughly the same length.

Return only the rewritten paragraphs, each prefixed with the same marker and
nothing else:

[[1]] rewritten paragraph
[[2]] rewritten paragraph
"#;

/// `max(0, int(os.environ.get(name, default)))`, falling back to `default` on a bad value.
fn env_int(name: &str, default: usize) -> usize {
    match std::env::var(name) {
        Ok(raw) => raw
            .trim()
            .parse::<i64>()
            .map_or(default, |v| v.max(0) as usize),
        Err(_) => default,
    }
}

/// `float(os.environ.get(name, default))`, falling back to `default` on a bad value.
fn env_float(name: &str, default: f64) -> f64 {
    std::env::var(name)
        .ok()
        .and_then(|raw| raw.trim().parse::<f64>().ok())
        .unwrap_or(default)
}

/// Keyword arguments of `Humanizer(...)`; `None` reads the environment, as Python does.
#[derive(Debug, Clone, Copy)]
pub struct Options {
    pub threshold: Option<f64>,
    pub max_paragraphs: Option<usize>,
    pub rounds: Option<usize>,
    pub batch_size: usize,
    pub temperature: f32,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            threshold: None,
            max_paragraphs: None,
            rounds: None,
            batch_size: 4,
            temperature: 0.75,
        }
    }
}

pub struct Humanizer<'a> {
    provider: &'a ResolvedProvider,
    pub threshold: f64,
    pub max_paragraphs: usize,
    pub rounds: usize,
    pub batch_size: usize,
    pub temperature: f32,
}

impl<'a> Humanizer<'a> {
    pub fn new(provider: &'a ResolvedProvider, options: Options) -> Self {
        Self {
            provider,
            threshold: options
                .threshold
                .unwrap_or_else(|| env_float("QUILL_HUMANIZE_THRESHOLD", 0.5)),
            max_paragraphs: options
                .max_paragraphs
                .unwrap_or_else(|| env_int("QUILL_HUMANIZE_PARAGRAPHS", 12)),
            rounds: options
                .rounds
                .unwrap_or_else(|| env_int("QUILL_HUMANIZE_ROUNDS", 2)),
            batch_size: options.batch_size.max(1),
            temperature: options.temperature,
        }
    }

    /// Returns `(best_text, report)`. A no-op returns the input unchanged.
    pub async fn run(&self, markdown: &str) -> (String, Value) {
        let before = analyse(markdown);
        let mut report = Map::new();
        report.insert("enabled".into(), json!(true));
        report.insert("before".into(), json!(before.risk));
        report.insert("after".into(), json!(before.risk));
        report.insert("threshold".into(), json!(self.threshold));
        report.insert("rounds".into(), json!(0));
        report.insert("rewritten".into(), json!(0));
        report.insert("verdict_before".into(), json!(before.verdict));
        report.insert("verdict_after".into(), json!(before.verdict));
        if self.max_paragraphs == 0 || self.rounds == 0 {
            report.insert("skipped".into(), json!("disabled by configuration"));
            return (markdown.to_string(), Value::Object(report));
        }
        if before.risk < self.threshold {
            report.insert("skipped".into(), json!("below threshold"));
            return (markdown.to_string(), Value::Object(report));
        }

        let mut best = markdown.to_string();
        let mut best_risk = before.risk;
        let mut text = markdown.to_string();
        let mut rounds = 0;
        let mut rewritten = 0;
        for _ in 0..self.rounds {
            let current = analyse(&text);
            let flagged: Vec<Paragraph> = current
                .paragraphs
                .into_iter()
                .filter(|row| row.risk >= self.threshold)
                .take(self.max_paragraphs)
                .collect();
            if flagged.is_empty() {
                break;
            }
            let updated = self.rewrite(&text, &flagged).await;
            if updated == text {
                break;
            }
            rounds += 1;
            rewritten += flagged.len();
            let after = analyse(&updated);
            if after.risk < best_risk {
                best_risk = after.risk;
                best = updated.clone();
                text = updated;
            }
            if best_risk < 0.4 {
                break;
            }
        }

        report.insert("rounds".into(), json!(rounds));
        report.insert("rewritten".into(), json!(rewritten));
        report.insert("after".into(), json!(best_risk));
        report.insert("verdict_after".into(), json!(analyse(&best).verdict));
        tracing::info!(
            "humanizer: {rounds} round(s), {rewritten} paragraph(s), risk {:.2} -> {best_risk:.2}",
            before.risk
        );
        (best, Value::Object(report))
    }

    async fn rewrite(&self, text: &str, flagged: &[Paragraph]) -> String {
        let mut replacements: HashMap<usize, String> = HashMap::new();
        for batch in flagged.chunks(self.batch_size) {
            replacements.extend(self.rewrite_batch(batch).await);
        }
        if replacements.is_empty() {
            return text.to_string();
        }
        let joined = blocks(text)
            .into_iter()
            .map(|block| match replacements.get(&block.index) {
                Some(rewritten) if !rewritten.is_empty() => rewritten.clone(),
                _ => block.text,
            })
            .collect::<Vec<_>>()
            .join("\n\n");
        format!("{}\n", crate::verify::py_strip(&joined))
    }

    async fn rewrite_batch(&self, batch: &[Paragraph]) -> HashMap<usize, String> {
        let numbered = batch
            .iter()
            .enumerate()
            .map(|(position, row)| format!("[[{}]] {}", position + 1, row.text))
            .collect::<Vec<_>>()
            .join("\n\n");
        let prompt = format!("{PROMPT}\n{numbered}");
        let reply = match super::quill(self.provider, &prompt, self.temperature).await {
            Ok(reply) => reply,
            Err(error) => {
                // A failed batch must not fail the run.
                tracing::warn!("humanizer: batch failed: {error}");
                return HashMap::new();
            }
        };

        let mut parsed = HashMap::new();
        for (number, body) in marks(&reply) {
            let Some(row) = number
                .checked_sub(1)
                .and_then(|position| batch.get(usize::try_from(position).ok()?))
            else {
                continue;
            };
            let cleaned = collapse(&body);
            if cleaned.chars().count() < 40 {
                continue;
            }
            // A rewrite that compresses the paragraph is not an edit; it is a summary. Keep
            // the original unless the rewrite stays close in length and sentence count.
            let (before, after) = (
                row.text.split_whitespace().count(),
                cleaned.split_whitespace().count(),
            );
            if (after as f64) < 0.6 * before.max(1) as f64 {
                tracing::info!(
                    "humanizer: rejected compressed rewrite ({before} -> {after} words)"
                );
                continue;
            }
            if sentence_ends(&row.text) >= 3 && sentence_ends(&cleaned) < 2 {
                tracing::info!("humanizer: rejected rewrite that collapsed sentences");
                continue;
            }
            parsed.insert(row.index, cleaned);
        }
        parsed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::tests::{chat_reply, provider, provider_server};
    use crate::prose::parity::{assert_same, cases, Trace};

    fn options_of(args: &Value) -> Options {
        Options {
            threshold: args["threshold"].as_f64(),
            max_paragraphs: args["max_paragraphs"].as_u64().map(|v| v as usize),
            rounds: args["rounds"].as_u64().map(|v| v as usize),
            batch_size: args["batch_size"].as_u64().unwrap() as usize,
            temperature: args["temperature"].as_f64().unwrap() as f32,
        }
    }

    /// The real Python `Humanizer.run` with a scripted agent: the same prompts, batching,
    /// kept rewrites, final text and report, for every recorded scenario.
    #[tokio::test]
    async fn run_matches_python_end_to_end() {
        let all = cases("humanizer", "run");
        assert!(all.len() >= 8);
        for case in all {
            let name = case["name"].as_str().unwrap();
            let trace = Trace::of(&case);
            let (base, seen) = provider_server(trace.replies());
            let mut p = provider(&base, "openai_chat");
            p.writing_model = "writer-model".into();
            let args = &case["args"];
            let humanizer = Humanizer::new(&p, options_of(args));
            let (text, report) = humanizer.run(args["markdown"].as_str().unwrap()).await;
            assert_eq!(text, case["out"]["text"].as_str().unwrap(), "{name}: text");
            assert_same(name, &report, &case["out"]["report"]);
            trace.check(name, &seen, "writer-model", super::super::QUILL_SYSTEM);
        }
    }

    #[tokio::test]
    async fn an_empty_writing_slot_falls_back_to_the_provider_model() {
        let robotic = crate::prose::parity::robotic_document();
        let (base, seen) = provider_server(vec![(200, chat_reply("[[1]] short"))]);
        let p = provider(&base, "openai_chat");
        let humanizer = Humanizer::new(
            &p,
            Options {
                threshold: Some(0.0),
                max_paragraphs: Some(1),
                rounds: Some(1),
                ..Options::default()
            },
        );
        let (text, report) = humanizer.run(&robotic).await;
        assert_eq!(text, robotic, "a rewrite under 40 characters is dropped");
        assert_eq!(report["rounds"], 0);
        let request = seen.recv().expect("one request");
        assert_eq!(request["model"], "test-model");
        assert!((request["temperature"].as_f64().unwrap() - 0.75).abs() < 1e-6);
        assert!(request["messages"][1]["content"]
            .as_str()
            .unwrap()
            .starts_with(PROMPT));
    }

    #[tokio::test]
    async fn a_failed_batch_keeps_the_original_text() {
        let robotic = crate::prose::parity::robotic_document();
        let (base, seen) = provider_server(vec![(400, r#"{"error":{"message":"nope"}}"#.into())]);
        let p = provider(&base, "openai_chat");
        let humanizer = Humanizer::new(
            &p,
            Options {
                threshold: Some(0.0),
                max_paragraphs: Some(1),
                rounds: Some(2),
                ..Options::default()
            },
        );
        let (text, report) = humanizer.run(&robotic).await;
        assert_eq!(text, robotic);
        assert_eq!(report["rounds"], 0);
        assert_eq!(report["after"], report["before"]);
        assert!(seen.recv().is_ok());
        assert!(
            seen.try_recv().is_err(),
            "an unchanged text ends the rounds"
        );
    }
}
