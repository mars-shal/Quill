//! The local writing profile: Settings' `studyWriting` and `useWritingProfile.js`, which
//! keeps it current without a button. Built in Rust (`quill_core::style`, the statistics the
//! web's pipeline computed) from the library's own documents and stored in settings as
//! the JSON the web stores.

use chrono::{DateTime, SecondsFormat, Utc};
use quill_core::chat;
use quill_core::settings::SettingsPatch;
use serde_json::{Value, json};

use crate::app::App;

const WEEK_MS: i64 = 7 * 24 * 60 * 60 * 1000;
const DAY_MS: i64 = 24 * 60 * 60 * 1000;

#[derive(Clone, Debug, Default, PartialEq)]
pub enum Study {
    #[default]
    Idle,
    Studying,
    Failed(String),
}

/// `profileBuiltAt`: when the stored profile was built, in epoch milliseconds.
fn built_at(value: &str) -> Option<i64> {
    let stored: Value = serde_json::from_str(value).ok()?;
    DateTime::parse_from_rfc3339(stored["builtAt"].as_str()?).ok().map(|at| at.timestamp_millis())
}

/// `profileNeedsRefresh`: a profile a week old is rebuilt, one a day old when the number
/// of documents has changed since it was built.
pub fn needs_refresh(value: &str, documents: usize, now_ms: i64) -> bool {
    let Some(at) = built_at(value) else { return true };
    let stored: Value = serde_json::from_str(value).unwrap_or_default();
    let counted = match &stored["documents"] {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    };
    let changed = counted != Some(documents as f64);
    now_ms - at >= if changed { DAY_MS } else { WEEK_MS }
}

/// `profilePayload`: the profile's fields, its prompt and when it was built.
pub fn payload(result: &Value, now: DateTime<Utc>) -> String {
    let mut out = result["profile"].as_object().cloned().unwrap_or_default();
    out.insert("prompt".into(), json!(result["prompt"].as_str().unwrap_or_default()));
    out.insert("builtAt".into(), json!(now.to_rfc3339_opts(SecondsFormat::Millis, true)));
    Value::Object(out).to_string()
}

fn texts(app: &App) -> Vec<String> {
    app.library.docs.iter().map(|d| d.content.clone()).filter(|t| !t.trim().is_empty()).collect()
}

fn store(app: &mut App, value: String) {
    crate::settings::patch(app, SettingsPatch { writing_profile: Some(value), ..Default::default() });
}

/// "Refresh now".
pub fn study(app: &mut App) {
    let texts = texts(app);
    if texts.is_empty() {
        app.settings.study = Study::Failed("Open or import a few documents first.".into());
        return;
    }
    app.settings.study = Study::Studying;
    app.run(move |ctx| {
        let built = ctx.block(chat::profile(&texts)).map(|r| payload(&r, Utc::now())).map_err(|e| e.to_string());
        Box::new(move |app: &mut App| match built {
            Ok(value) => {
                app.settings.study = Study::Idle;
                store(app, value);
            }
            Err(e) => {
                app.toast(e.clone(), true);
                app.settings.study = Study::Failed(e);
            }
        })
    });
}

/// `useAutomaticWritingProfile`, run at launch and when the number of documents changes,
/// only in the app itself (tests expect no extra work in the background).
pub fn automatic(app: &mut App) {
    if !app.automatic || app.settings.study_running {
        return;
    }
    let texts = texts(app);
    if texts.is_empty() {
        return;
    }
    let count = app.library.docs.len();
    app.settings.study_running = true;
    app.run(move |ctx| {
        let stored = ctx.block(quill_core::settings::load(&ctx.pool)).map(|s| s.writing_profile);
        let due = stored.is_ok_and(|s| needs_refresh(&s, count, Utc::now().timestamp_millis()));
        let built = due.then(|| ctx.block(chat::profile(&texts)).ok().map(|r| payload(&r, Utc::now()))).flatten();
        Box::new(move |app: &mut App| {
            app.settings.study_running = false;
            if let Some(value) = built {
                store(app, value);
            }
        })
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_766_000_000_000;

    fn stored(days_ago: i64, documents: Value) -> String {
        let at = DateTime::from_timestamp_millis(NOW - days_ago * DAY_MS).expect("time");
        json!({"documents": documents, "builtAt": at.to_rfc3339_opts(SecondsFormat::Millis, true)}).to_string()
    }

    #[test]
    fn a_profile_is_rebuilt_weekly_or_daily_once_the_library_changes_as_the_web_decides() {
        assert!(needs_refresh("", 3, NOW), "none yet");
        assert!(needs_refresh("not json", 3, NOW));
        assert!(!needs_refresh(&stored(6, json!(3)), 3, NOW), "under a week, same library");
        assert!(needs_refresh(&stored(7, json!(3)), 3, NOW), "a week old");
        assert!(!needs_refresh(&stored(0, json!(3)), 4, NOW), "changed, but built today");
        assert!(needs_refresh(&stored(1, json!(3)), 4, NOW), "changed and a day old");
        assert!(!needs_refresh(&stored(2, json!("3")), 3, NOW), "Number(\"3\") is 3");
    }

    #[test]
    fn the_stored_profile_carries_its_prompt_and_when_it_was_built() {
        let result = json!({"profile": {"documents": 2, "words": 1200}, "prompt": "Short sentences."});
        let at = DateTime::from_timestamp_millis(NOW).expect("time");
        let stored: Value = serde_json::from_str(&payload(&result, at)).expect("json");
        assert_eq!(
            stored,
            json!({"documents": 2, "words": 1200, "prompt": "Short sentences.", "builtAt": "2025-12-17T19:33:20.000Z"})
        );
        assert_eq!(crate::app::writing_profile_for(&payload(&result, at)), "Short sentences.");
    }
}
