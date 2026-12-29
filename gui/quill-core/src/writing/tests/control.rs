//! Pause, resume, cancel and the held error (`utilis/generationControl.py`), alone and through
//! the engine.
//!
//! Nothing here sleeps: a future is polled once with a waker that does nothing, which is
//! enough to see it wait, and the state change that releases it is then made by the test.

use std::future::Future;
use std::pin::{pin, Pin};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};

use serde_json::{json, Value};

use super::{quiet, FakeEmbedder};
use crate::llm::tests::{chat_reply, provider, provider_server};
use crate::writing::control::{Cancelled, Control, RunState};
use crate::writing::engine::{EngineConfig, WritingEngine};
use crate::writing::WritingError;

fn poll_once<F: Future>(future: &mut Pin<&mut F>) -> Poll<F::Output> {
    future
        .as_mut()
        .poll(&mut Context::from_waker(Waker::noop()))
}

/// A control that records every event it reports.
fn recording() -> (Control, Arc<Mutex<Vec<Value>>>) {
    let events = Arc::new(Mutex::new(Vec::new()));
    let sink = events.clone();
    let control = Control::with_listener(move |payload| sink.lock().unwrap().push(payload.clone()));
    (control, events)
}

fn states(events: &Arc<Mutex<Vec<Value>>>) -> Vec<String> {
    events
        .lock()
        .unwrap()
        .iter()
        .map(|e| e["state"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn a_paused_checkpoint_waits_until_the_run_is_resumed() {
    let control = Control::new();
    control.pause();
    let mut checkpoint = pin!(control.checkpoint());
    assert!(poll_once(&mut checkpoint).is_pending());
    control.resume();
    assert_eq!(poll_once(&mut checkpoint), Poll::Ready(Ok(())));
}

#[test]
fn a_running_checkpoint_passes_at_once() {
    let control = Control::new();
    let mut checkpoint = pin!(control.checkpoint());
    assert_eq!(poll_once(&mut checkpoint), Poll::Ready(Ok(())));
}

#[test]
fn cancelling_releases_a_paused_checkpoint_with_a_cancelled_error() {
    let control = Control::new();
    control.pause();
    let mut checkpoint = pin!(control.checkpoint());
    assert!(poll_once(&mut checkpoint).is_pending());
    control.cancel(true);
    assert_eq!(poll_once(&mut checkpoint), Poll::Ready(Err(Cancelled)));
    // A stopped run cannot be revived.
    control.resume();
    assert_eq!(control.state(), RunState::Cancelled);
    let mut later = pin!(control.checkpoint());
    assert_eq!(poll_once(&mut later), Poll::Ready(Err(Cancelled)));
}

#[test]
fn state_changes_are_reported_once_each_with_the_runs_progress() {
    let (control, events) = recording();
    control.set_progress(
        json!({"section": "Intro", "index": 2, "total": 5, "completed": 1, "written": 1})
            .as_object()
            .unwrap()
            .clone(),
    );
    control.pause();
    control.pause();
    assert_eq!(control.state(), RunState::Paused);
    control.resume();
    control.resume();
    control.cancel(true);
    control.cancel(true);
    assert_eq!(states(&events), ["paused", "running", "cancelled"]);
    assert_eq!(
        events.lock().unwrap()[0],
        json!({"state": "paused", "section": "Intro", "index": 2, "total": 5, "completed": 1, "written": 1})
    );
    // Cancelling without notice (the turn already told the reader) reports nothing.
    let (quiet_control, quiet_events) = recording();
    quiet_control.cancel(false);
    assert!(quiet_events.lock().unwrap().is_empty());
    assert!(quiet_control.is_cancelled());
}

#[test]
fn the_snapshot_carries_the_state_the_reason_and_the_progress() {
    let control = Control::new();
    control.set_progress(json!({"index": 1}).as_object().unwrap().clone());
    assert_eq!(
        control.snapshot(),
        json!({"state": "running", "reason": "", "index": 1})
    );
    assert_eq!(control.pause()["state"], "paused");
}

#[test]
fn a_held_error_waits_for_resume_and_cannot_be_paused_over() {
    let (control, events) = recording();
    control.set_progress(json!({"section": "Two"}).as_object().unwrap().clone());
    let mut held =
        pin!(control.interrupt("the model call failed: boom", "model", Some("test-model")));
    assert!(poll_once(&mut held).is_pending());
    assert_eq!(control.state(), RunState::Error);
    // Pause does nothing to a run that already waits for the reader.
    control.pause();
    assert_eq!(control.state(), RunState::Error);
    assert_eq!(control.snapshot()["reason"], "the model call failed: boom");
    control.resume();
    assert_eq!(poll_once(&mut held), Poll::Ready(Ok(())));
    assert_eq!(
        events.lock().unwrap()[0],
        json!({"state": "error", "reason": "the model call failed: boom", "section": "Two",
               "stage": "model", "model": "test-model"})
    );
    assert_eq!(states(&events), ["error", "running"]);
    assert_eq!(control.snapshot()["reason"], "");
}

#[test]
fn cancelling_a_held_error_stops_the_run() {
    let control = Control::new();
    let mut held = pin!(control.interrupt("boom", "write", None));
    assert!(poll_once(&mut held).is_pending());
    control.cancel(true);
    assert_eq!(poll_once(&mut held), Poll::Ready(Err(Cancelled)));
    let mut again = pin!(control.interrupt("boom", "write", None));
    assert_eq!(poll_once(&mut again), Poll::Ready(Err(Cancelled)));
}

#[test]
fn a_listener_that_panics_never_stalls_the_run() {
    let control = Control::with_listener(|_| panic!("a broken progress listener"));
    control.pause();
    control.resume();
    assert_eq!(control.state(), RunState::Running);
}

// --- through the engine ----------------------------------------------------

const BODIES: [&str; 3] = [
    "Toronto plants street trees to cool pavement and shade walkers during summer heat. City foresters surveyed mature canopy and recorded lower surface temperatures than open asphalt. Residents on shaded blocks reported fewer heat complaints, and nearby shops kept their doors closed longer.",
    "Young trees need regular watering for three summers before roots reach deeper soil. Crews check each planting monthly, prune damaged limbs, and replace failures within a year. Maintenance budgets therefore drive survival more than the original planting does.",
    "Shade changes how people use public space. Benches under canopy fill first on hot afternoons, while bare plazas stand empty until evening. Retail owners notice longer visits and calmer crowds along busy streets.",
];

fn plan() -> Value {
    json!({"sections": [
        {"title": "One", "claim": "First claim about trees."},
        {"title": "Two", "claim": "Second claim about roots."},
        {"title": "Three", "claim": "Third claim about shade."},
    ]})
}

fn context() -> String {
    format!(
        "Street trees\n\nRESEARCH:\n{}",
        BODIES.join("\n\n").repeat(2)
    )
}

fn evidence() -> Value {
    json!({"corpus_chars": 2000, "relevant_pages": 3, "quality": 0.6})
}

/// No relevance floor: these tests are about the control, not the corpus.
fn config() -> EngineConfig {
    EngineConfig {
        min_section_support: Some(0.0),
        ..Default::default()
    }
}

#[tokio::test]
async fn a_paused_run_holds_its_next_model_call_until_resumed() {
    let (base, seen) = provider_server(vec![(200, chat_reply("{\"sections\": []}"))]);
    let provider = provider(&base, "openai_chat");
    let control = Control::new();
    let mut engine = WritingEngine::new(&provider, &control, &FakeEmbedder, config());
    control.pause();
    let mut progress = quiet();
    let mut planning = pin!(engine.planner("Street trees", &mut progress));
    assert!(poll_once(&mut planning).is_pending());
    assert!(
        seen.try_recv().is_err(),
        "a paused run must not reach the provider"
    );
    control.resume();
    let plan = planning.as_mut().await.expect("the plan");
    assert_eq!(plan, json!({"sections": []}));
    assert_eq!(seen.try_iter().count(), 1);
}

#[tokio::test]
async fn cancelling_stops_the_run_between_sections() {
    let replies = BODIES.iter().map(|b| (200, chat_reply(b))).collect();
    let (base, seen) = provider_server(replies);
    let provider = provider(&base, "openai_chat");
    let control = Control::new();
    let mut engine = WritingEngine::new(&provider, &control, &FakeEmbedder, config());
    let mut drafts: Vec<String> = Vec::new();
    let mut on_draft = |draft: &str| {
        drafts.push(draft.to_string());
        control.cancel(true);
    };
    let result = engine
        .writer(
            &plan(),
            &context(),
            "",
            &evidence(),
            Some(&mut on_draft),
            &[],
            &mut quiet(),
        )
        .await;
    assert!(matches!(result, Err(WritingError::Cancelled)));
    assert_eq!(drafts.len(), 1, "only the first section was written");
    assert!(drafts[0].starts_with("# One\n\n"));
    assert_eq!(seen.try_iter().count(), 1, "no model call after the stop");
    assert_eq!(control.state(), RunState::Cancelled);
}

#[tokio::test]
async fn an_interrupted_call_resumes_as_the_same_call() {
    let failure = json!({"error": {"message": "boom"}}).to_string();
    let (base, seen) = provider_server(vec![
        (400, failure),
        (200, chat_reply("{\"sections\": [{\"title\": \"A\"}]}")),
    ]);
    let provider = provider(&base, "openai_chat");
    let (tx, mut events) = tokio::sync::mpsc::unbounded_channel();
    let control = Control::with_listener(move |payload| {
        let _ = tx.send(payload.clone());
    });
    let mut engine = WritingEngine::new(&provider, &control, &FakeEmbedder, config());
    let mut progress = quiet();
    let planning = engine.planner("Street trees", &mut progress);
    let reader = async {
        let held = events.recv().await.expect("the held error");
        assert_eq!(held["state"], "error");
        assert_eq!(held["stage"], "model");
        assert_eq!(held["model"], "test-model");
        assert!(held["reason"].as_str().unwrap().contains("boom"), "{held}");
        control.resume();
        let resumed = events.recv().await.expect("the resumption");
        assert_eq!(resumed["state"], "running");
    };
    let (plan, ()) = tokio::join!(planning, reader);
    assert_eq!(
        plan.expect("the plan after the retry")["sections"][0]["title"],
        "A"
    );
    let requests: Vec<Value> = seen.try_iter().collect();
    assert_eq!(requests.len(), 2);
    assert_eq!(
        requests[0]["messages"][1]["content"], requests[1]["messages"][1]["content"],
        "the retry is the same call"
    );
}

#[tokio::test]
async fn an_unattended_run_fails_instead_of_holding() {
    let failure = json!({"error": {"message": "boom"}}).to_string();
    let (base, _seen) = provider_server(vec![(400, failure)]);
    let provider = provider(&base, "openai_chat");
    let control = Control::unattended();
    let mut engine = WritingEngine::new(&provider, &control, &FakeEmbedder, config());
    let result = engine.planner("Street trees", &mut quiet()).await;
    match result {
        Err(WritingError::Failed(error)) => assert!(error.to_string().contains("boom")),
        other => panic!("expected the provider's error, got {other:?}"),
    }
}
