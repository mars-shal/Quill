//! Token usage: what each provider call spent, per UTC day and model, and the report the
//! Settings dashboard reads (`utilis/model.py` `_record_usage` and the sidecar's `/usage`).
//!
//! [`crate::llm::complete`] reports every call here. The counts are the provider's own when
//! its reply carries them (`prompt_tokens`/`completion_tokens`/`total_tokens` for chat
//! completions, `input_tokens`/`output_tokens`/`total_tokens` for responses) and
//! `chars / 4` estimates otherwise (a CLI agent, a local server that reports nothing), as
//! `_usage_counts` and `_estimated_usage` did. Rows live in `usage_daily`, a table only the
//! native app has (`workspace::ensure_schema` creates it): the Tauri app's sidecar keeps its
//! own store, so it never installs a recorder and nothing is written for it.

use std::collections::BTreeMap;
use std::sync::OnceLock;

use chrono::{Days, NaiveDate, Utc};
use serde_json::{json, Map, Value};
use sqlx::SqlitePool;

use crate::error::{AppError, AppResult};
use crate::verify::py_strip;

/// Where calls are recorded; set once by the app at startup. Without one nothing is
/// recorded (tests, the Tauri app).
static RECORDER: OnceLock<SqlitePool> = OnceLock::new();

/// Records every later provider call in `pool`. The first pool installed stays.
pub fn install(pool: SqlitePool) {
    let _ = RECORDER.set(pool);
}

/// One call's tokens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Counts {
    pub prompt: i64,
    pub completion: i64,
    pub total: i64,
    /// Worked out here rather than reported by the provider.
    pub estimated: bool,
}

/// `estimate_tokens`: characters over four, at least one.
fn estimate_tokens(text: &str) -> i64 {
    (py_strip(text).chars().count() as i64 / 4).max(1)
}

/// `_estimated_usage`: a best-effort split when the provider reports nothing.
pub fn estimated(prompt: &str, instructions: &str, output: &str) -> Counts {
    let prompt = estimate_tokens(prompt) + estimate_tokens(instructions);
    let completion = if output.is_empty() {
        0
    } else {
        estimate_tokens(output)
    };
    Counts {
        prompt,
        completion,
        total: prompt + completion,
        estimated: true,
    }
}

/// Python's `int(value)` for the JSON values a provider sends; `None` when it would raise.
fn as_int(value: &Value) -> Option<i64> {
    match value {
        Value::Number(n) => n
            .as_i64()
            .or_else(|| n.as_f64().filter(|f| f.is_finite()).map(|f| f as i64)),
        Value::String(s) => s.trim().parse().ok(),
        Value::Bool(b) => Some(i64::from(*b)),
        _ => None,
    }
}

/// `_usage_counts`: what the provider reported, or `None` when its reply carries no usage.
/// Providers disagree about names, so the first of each alias that reads as a number wins; a
/// reply with only a prompt or completion count totals the two.
pub fn reported(reply: &Value) -> Option<Counts> {
    let usage = reply.get("usage").filter(|u| u.is_object())?;
    let pick = |names: &[&str]| {
        names
            .iter()
            .find_map(|name| usage.get(*name).and_then(as_int))
    };
    let prompt = pick(&["prompt_tokens", "input_tokens"]);
    let completion = pick(&["completion_tokens", "output_tokens"]);
    let total = match pick(&["total_tokens"]) {
        Some(total) => total,
        None if prompt.is_none() && completion.is_none() => return None,
        None => prompt.unwrap_or(0) + completion.unwrap_or(0),
    };
    Some(Counts {
        prompt: prompt.unwrap_or(0),
        completion: completion.unwrap_or(0),
        total,
        estimated: false,
    })
}

/// The counts `Agent._complete` records for one call: the reported ones, else estimates;
/// a reply that gave only a total is split by estimating its prompt.
pub fn counts_for(reply: &Value, prompt: &str, instructions: &str, output: &str) -> Counts {
    let mut counts = reported(reply).unwrap_or_else(|| estimated(prompt, instructions, output));
    if !counts.estimated && counts.prompt == 0 && counts.completion == 0 {
        counts.prompt = estimate_tokens(prompt) + estimate_tokens(instructions);
        counts.completion = (counts.total - counts.prompt).max(0);
        counts.estimated = true;
    }
    counts
}

/// Adds one call to `day`'s row for `model`. A call that spent nothing leaves no row.
pub async fn record_on(pool: &SqlitePool, day: &str, model: &str, counts: Counts) -> AppResult<()> {
    if counts.total <= 0 {
        return Ok(());
    }
    sqlx::query(
        "INSERT INTO usage_daily (day, model, prompt, completion, total, calls, estimated_calls)
         VALUES (?1, ?2, ?3, ?4, ?5, 1, ?6)
         ON CONFLICT(day, model) DO UPDATE SET
            prompt = prompt + excluded.prompt,
            completion = completion + excluded.completion,
            total = total + excluded.total,
            calls = calls + 1,
            estimated_calls = estimated_calls + excluded.estimated_calls",
    )
    .bind(day)
    .bind(model)
    .bind(counts.prompt)
    .bind(counts.completion)
    .bind(counts.total)
    .bind(i64::from(counts.estimated))
    .execute(pool)
    .await?;
    Ok(())
}

fn today() -> NaiveDate {
    Utc::now().date_naive()
}

/// Reports a finished call to the installed recorder. Statistics are never fatal: a failed
/// write is logged and the call goes on.
async fn record(model: &str, counts: impl FnOnce() -> Counts) {
    let Some(pool) = RECORDER.get() else { return };
    let day = today().to_string();
    if let Err(error) = record_on(pool, &day, model, counts()).await {
        tracing::debug!("usage recording failed: {error}");
    }
}

/// A provider's reply to a chat-completions or responses call, with the text it answered.
pub(crate) async fn record_reply(
    model: &str,
    reply: &Value,
    prompt: &str,
    instructions: &str,
    output: &str,
) {
    record(model, || counts_for(reply, prompt, instructions, output)).await;
}

/// A CLI agent's answer: it reports nothing, so the counts are estimates.
pub(crate) async fn record_estimated(model: &str, prompt: &str, instructions: &str, output: &str) {
    record(model, || estimated(prompt, instructions, output)).await;
}

#[derive(Default)]
struct Row {
    prompt: i64,
    completion: i64,
    total: i64,
    calls: i64,
    estimated_calls: i64,
}

impl Row {
    fn add(&mut self, other: &Row) {
        self.prompt += other.prompt;
        self.completion += other.completion;
        self.total += other.total;
        self.calls += other.calls;
        self.estimated_calls += other.estimated_calls;
    }

    fn to_value(&self) -> Value {
        json!({
            "prompt": self.prompt,
            "completion": self.completion,
            "total": self.total,
            "calls": self.calls,
            "estimated_calls": self.estimated_calls,
        })
    }
}

/// The sidecar's `GET /usage` for `today`: that day's rows per model with their totals, the
/// daily token limit (`QUILL_TPD`, 200 000) and the fourteen days up to and including today,
/// oldest first, so the chart shows a trend.
pub async fn stats_on(pool: &SqlitePool, today: NaiveDate) -> AppResult<Value> {
    let first = today.checked_sub_days(Days::new(13)).ok_or_else(|| {
        AppError::Other("the usage window starts before the calendar does".into())
    })?;
    let stored: Vec<(String, String, i64, i64, i64, i64, i64)> = sqlx::query_as(
        "SELECT day, model, prompt, completion, total, calls, estimated_calls
         FROM usage_daily WHERE day BETWEEN ?1 AND ?2",
    )
    .bind(first.to_string())
    .bind(today.to_string())
    .fetch_all(pool)
    .await?;
    let mut days: BTreeMap<String, BTreeMap<String, Row>> = BTreeMap::new();
    for (day, model, prompt, completion, total, calls, estimated_calls) in stored {
        let row = Row {
            prompt,
            completion,
            total,
            calls,
            estimated_calls,
        };
        days.entry(day).or_default().insert(model, row);
    }
    let mut models = Map::new();
    let mut totals = Row::default();
    for (model, row) in days.get(&today.to_string()).into_iter().flatten() {
        totals.add(row);
        models.insert(model.clone(), row.to_value());
    }
    let history: Vec<Value> = first
        .iter_days()
        .take(14)
        .map(|day| {
            let mut sum = Row::default();
            days.get(&day.to_string())
                .into_iter()
                .flatten()
                .for_each(|(_, row)| sum.add(row));
            let mut entry = sum.to_value();
            entry["date"] = json!(day.to_string());
            entry
        })
        .collect();
    let limit = std::env::var("QUILL_TPD")
        .ok()
        .and_then(|v| v.trim().parse::<i64>().ok())
        .unwrap_or(200_000);
    Ok(json!({
        "date": today.to_string(),
        "limit": limit,
        "models": models,
        "totals": totals.to_value(),
        "history": history,
    }))
}

/// [`stats_on`] for today, UTC.
pub async fn stats(pool: &SqlitePool) -> AppResult<Value> {
    stats_on(pool, today()).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db;
    use crate::llm::tests::{chat_reply, provider, provider_server};
    use crate::llm::{complete, Call};
    use crate::workspace::ensure_schema;

    /// The sidecar's `GET /usage` for 2026-12-26, produced by running `utilis.model._record_usage`
    /// for the calls in `the_report_is_what_the_sidecar_returned_for_the_same_calls` (each on its
    /// own UTC day, against a store held in memory) and then `api.Handler.do_GET` for `/usage`.
    const SIDECAR_USAGE: &str = r#"{"date": "2026-12-26", "history": [{"calls": 1, "completion": 5, "date": "2026-12-13", "estimated_calls": 0, "prompt": 10, "total": 15}, {"calls": 0, "completion": 0, "date": "2026-12-14", "estimated_calls": 0, "prompt": 0, "total": 0}, {"calls": 0, "completion": 0, "date": "2026-12-15", "estimated_calls": 0, "prompt": 0, "total": 0}, {"calls": 0, "completion": 0, "date": "2026-12-16", "estimated_calls": 0, "prompt": 0, "total": 0}, {"calls": 0, "completion": 0, "date": "2026-12-17", "estimated_calls": 0, "prompt": 0, "total": 0}, {"calls": 0, "completion": 0, "date": "2026-12-18", "estimated_calls": 0, "prompt": 0, "total": 0}, {"calls": 0, "completion": 0, "date": "2026-12-19", "estimated_calls": 0, "prompt": 0, "total": 0}, {"calls": 1, "completion": 3, "date": "2026-12-20", "estimated_calls": 1, "prompt": 7, "total": 10}, {"calls": 0, "completion": 0, "date": "2026-12-21", "estimated_calls": 0, "prompt": 0, "total": 0}, {"calls": 0, "completion": 0, "date": "2026-12-22", "estimated_calls": 0, "prompt": 0, "total": 0}, {"calls": 0, "completion": 0, "date": "2026-12-23", "estimated_calls": 0, "prompt": 0, "total": 0}, {"calls": 0, "completion": 0, "date": "2026-12-24", "estimated_calls": 0, "prompt": 0, "total": 0}, {"calls": 1, "completion": 100, "date": "2026-12-25", "estimated_calls": 0, "prompt": 500, "total": 600}, {"calls": 3, "completion": 110, "date": "2026-12-26", "estimated_calls": 1, "prompt": 330, "total": 440}], "limit": 200000, "models": {"gpt-4o": {"calls": 2, "completion": 100, "estimated_calls": 0, "prompt": 300, "total": 400}, "local-llama": {"calls": 1, "completion": 10, "estimated_calls": 1, "prompt": 30, "total": 40}}, "totals": {"calls": 3, "completion": 110, "estimated_calls": 1, "prompt": 330, "total": 440}}"#;

    async fn pool() -> SqlitePool {
        let dir = tempfile::tempdir().expect("temp dir");
        let pool = db::init_pool_at(&dir.path().join("quill.db"))
            .await
            .expect("pool");
        ensure_schema(&pool).await.expect("schema");
        // The database file goes with the directory once the pool is dropped; keep it for the test.
        std::mem::forget(dir);
        pool
    }

    fn counts(prompt: i64, completion: i64, total: i64, estimated: bool) -> Counts {
        Counts {
            prompt,
            completion,
            total,
            estimated,
        }
    }

    #[tokio::test]
    async fn the_report_is_what_the_sidecar_returned_for_the_same_calls() {
        let pool = pool().await;
        let calls = [
            ("2026-12-26", "gpt-4o", counts(100, 40, 140, false)),
            ("2026-12-26", "gpt-4o", counts(200, 60, 260, false)),
            ("2026-12-26", "local-llama", counts(30, 10, 40, true)),
            ("2026-12-26", "silent", counts(0, 0, 0, false)),
            ("2026-12-25", "gpt-4o", counts(500, 100, 600, false)),
            ("2026-12-20", "local-llama", counts(7, 3, 10, true)),
            ("2026-12-13", "groq", counts(10, 5, 15, false)),
            ("2026-12-12", "gpt-4o", counts(999, 1, 1000, false)),
        ];
        for (day, model, counts) in calls {
            record_on(&pool, day, model, counts)
                .await
                .expect("recorded");
        }
        let today = NaiveDate::from_ymd_opt(2026, 12, 26).expect("a date");
        let report = stats_on(&pool, today).await.expect("report");
        let expected: Value = serde_json::from_str(SIDECAR_USAGE).expect("the sidecar's JSON");
        assert_eq!(report, expected);
        assert_eq!(
            report["history"].as_array().map(Vec::len),
            Some(14),
            "a fortnight, oldest first"
        );
    }

    #[tokio::test]
    async fn an_empty_day_reports_no_models_and_a_zero_history() {
        let pool = pool().await;
        let today = NaiveDate::from_ymd_opt(2026, 1, 3).expect("a date");
        let report = stats_on(&pool, today).await.expect("report");
        assert_eq!(report["models"], json!({}));
        assert_eq!(report["totals"]["total"], 0);
        assert_eq!(
            report["history"][0]["date"], "2025-12-21",
            "the window crosses the year"
        );
        assert_eq!(report["history"][13]["date"], "2026-01-03");
    }

    #[test]
    fn reported_counts_read_each_providers_names_as_the_sidecar_does() {
        let reply = |usage: Value| json!({ "usage": usage });
        let cases = [
            (
                reply(json!({"prompt_tokens": 10, "completion_tokens": 5, "total_tokens": 15})),
                Some((10, 5, 15)),
            ),
            (
                reply(json!({"input_tokens": 7, "output_tokens": 3})),
                Some((7, 3, 10)),
            ),
            (reply(json!({"total_tokens": 9})), Some((0, 0, 9))),
            (
                reply(
                    json!({"prompt_tokens": null, "input_tokens": 4, "output_tokens": 2, "total_tokens": null}),
                ),
                Some((4, 2, 6)),
            ),
            (reply(json!({})), None),
            (reply(Value::Null), None),
            (json!({}), None),
            (
                reply(json!({"prompt_tokens": "12", "completion_tokens": 3.9})),
                Some((12, 3, 15)),
            ),
            (
                reply(json!({"prompt_tokens": "abc", "input_tokens": 5})),
                Some((5, 0, 5)),
            ),
        ];
        for (reply, expected) in cases {
            let got = reported(&reply).map(|c| (c.prompt, c.completion, c.total));
            assert_eq!(got, expected, "{reply}");
        }
    }

    #[test]
    fn estimates_are_characters_over_four_as_the_sidecar_counts_them() {
        let cases = [
            (
                ("hello world!!", "be brief", "an answer of some length"),
                (5, 6, 11),
            ),
            (("", "", ""), (2, 0, 2)),
            (
                (
                    "h\u{e9}llo w\u{f6}rld \u{fc}n\u{ef}code \u{2713}\u{2713}\u{2713}\u{2713}",
                    " pad ",
                    "x",
                ),
                (7, 1, 8),
            ),
            (("  \u{2003} text \u{1c}", "abcdefgh", ""), (3, 0, 3)),
        ];
        for ((prompt, instructions, output), (p, c, t)) in cases {
            assert_eq!(
                estimated(prompt, instructions, output),
                counts(p, c, t, true),
                "{prompt:?}"
            );
        }
    }

    #[test]
    fn a_reply_without_usage_is_estimated_and_one_with_only_a_total_is_split() {
        let none = counts_for(&json!({"choices": []}), "abcdefgh", "ij", "abcdefghijkl");
        assert_eq!(none, counts(3, 3, 6, true));
        let only_total = counts_for(
            &json!({"usage": {"total_tokens": 9}}),
            "abcdefgh",
            "ij",
            "out",
        );
        assert_eq!(
            only_total,
            counts(3, 6, 9, true),
            "the prompt is estimated, the rest is the answer"
        );
        let split = counts_for(
            &json!({"usage": {"input_tokens": 8, "output_tokens": 2}}),
            "p",
            "i",
            "o",
        );
        assert_eq!(
            split,
            counts(8, 2, 10, false),
            "a provider's own split is kept"
        );
    }

    #[tokio::test]
    async fn calls_are_recorded_once_a_recorder_is_installed() {
        let pool = pool().await;
        install(pool.clone());
        let usage = json!({"prompt_tokens": 11, "completion_tokens": 4, "total_tokens": 15});
        let reply =
            json!({ "choices": [{ "message": { "content": "Hello there" } }], "usage": usage })
                .to_string();
        let (base, _seen) = provider_server(vec![(200, reply), (200, chat_reply("no usage"))]);
        let call = |model| Call {
            prompt: "Say hi",
            system: "Be brief.",
            model: Some(model),
            ..Default::default()
        };
        let p = provider(&base, "openai_chat");
        complete(&p, call("usage-hook-reported"))
            .await
            .expect("an answer");
        complete(&p, call("usage-hook-estimated"))
            .await
            .expect("an answer");

        let row = |model: &'static str| {
            let pool = pool.clone();
            async move {
                sqlx::query_as::<_, (i64, i64, i64, i64, i64)>(
                    "SELECT prompt, completion, total, calls, estimated_calls FROM usage_daily WHERE model = ?",
                )
                .bind(model)
                .fetch_one(&pool)
                .await
                .expect("a row for the model")
            }
        };
        assert_eq!(row("usage-hook-reported").await, (11, 4, 15, 1, 0));
        let estimated = row("usage-hook-estimated").await;
        assert_eq!(
            (estimated.3, estimated.4),
            (1, 1),
            "a reply with no usage is an estimated call"
        );
        assert!(estimated.2 > 0);

        #[cfg(unix)]
        {
            // `echo` stands in for a CLI agent: it reports nothing, so its call is an estimate.
            let mut cli = provider("", "cli");
            cli.base_url = "echo".into();
            cli.model = "usage-hook-cli".into();
            complete(
                &cli,
                Call {
                    prompt: "the prompt",
                    ..Default::default()
                },
            )
            .await
            .expect("an answer");
            let cli = row("usage-hook-cli").await;
            assert_eq!((cli.3, cli.4), (1, 1));
        }
    }
}
