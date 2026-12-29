//! Cooperative pause, resume and cancel for a long run: `utilis/generationControl.py`.
//!
//! A model call cannot be paused halfway through its HTTP request, so the engine checks this
//! gate at safe boundaries only: before each model call and before each section. When a
//! model call fails after its own retries the gate announces the error with the run's
//! progress and holds; resuming retries that same call from the stack frame that stopped, so
//! the sections already written are never generated again.
//!
//! [`Control`] is a cloneable handle: the run holds one clone, the pause, play and stop
//! buttons another. Every state change is reported to the listener as the payload of a
//! `control` event, exactly the dict the sidecar's stream carried.

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Arc, Mutex, MutexGuard};

use serde_json::{json, Map, Value};
use tokio::sync::Notify;

/// Where a run stands. `Error` is a model call that failed and waits for the reader.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunState {
    Running,
    Paused,
    Error,
    Cancelled,
}

impl RunState {
    /// The word the `control` event carries.
    pub fn as_str(self) -> &'static str {
        match self {
            RunState::Running => "running",
            RunState::Paused => "paused",
            RunState::Error => "error",
            RunState::Cancelled => "cancelled",
        }
    }
}

/// The reader stopped the run (`GenerationCancelled`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cancelled;

impl std::fmt::Display for Cancelled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("generation stopped")
    }
}

impl std::error::Error for Cancelled {}

/// Receives the payload of every `control` event.
pub type Listener = Arc<dyn Fn(&Value) + Send + Sync>;

struct State {
    run: RunState,
    reason: String,
    progress: Map<String, Value>,
    cancelled: bool,
}

struct Inner {
    state: Mutex<State>,
    changed: Notify,
    listener: Option<Listener>,
    unattended: bool,
}

/// The pause/resume/cancel gate shared by the caller and the engine.
#[derive(Clone)]
pub struct Control {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for Control {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Control")
            .field("state", &self.state())
            .finish()
    }
}

impl Default for Control {
    fn default() -> Self {
        Self::new()
    }
}

impl Control {
    fn build(listener: Option<Listener>, unattended: bool) -> Self {
        Control {
            inner: Arc::new(Inner {
                state: Mutex::new(State {
                    run: RunState::Running,
                    reason: String::new(),
                    progress: Map::new(),
                    cancelled: false,
                }),
                changed: Notify::new(),
                listener,
                unattended,
            }),
        }
    }

    /// A gate nobody listens to.
    pub fn new() -> Self {
        Self::build(None, false)
    }

    /// A gate that reports every change to `listener` (`GenerationControl(on_change)`). The
    /// listener runs on whichever thread changed the state and must not block.
    pub fn with_listener(listener: impl Fn(&Value) + Send + Sync + 'static) -> Self {
        Self::build(Some(Arc::new(listener)), false)
    }

    /// A gate for a run nobody watches: it never holds on a failed call, so the error
    /// reaches the caller as it does in Python when no control is installed. Pause and cancel
    /// still work.
    pub fn unattended() -> Self {
        Self::build(None, true)
    }

    /// Whether `other` is a handle on this same run.
    pub(crate) fn same_run(&self, other: &Control) -> bool {
        Arc::ptr_eq(&self.inner, &other.inner)
    }

    /// Whether a failed call should fail the run instead of waiting for a reader.
    pub fn is_unattended(&self) -> bool {
        self.inner.unattended
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.inner
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn wake(&self) {
        self.inner.changed.notify_waiters();
    }

    /// A broken listener must never stall the generation.
    fn notify(&self, payload: &Value) {
        if let Some(listener) = &self.inner.listener {
            let _ = catch_unwind(AssertUnwindSafe(|| listener(payload)));
        }
    }

    /// `GenerationControl.state`.
    pub fn state(&self) -> RunState {
        self.lock().run
    }

    /// `GenerationControl.cancelled`.
    pub fn is_cancelled(&self) -> bool {
        self.lock().cancelled
    }

    /// `GenerationControl.snapshot`: the state, the reason of a held error and the progress.
    pub fn snapshot(&self) -> Value {
        let state = self.lock();
        let mut out = Map::new();
        out.insert("state".into(), json!(state.run.as_str()));
        out.insert("reason".into(), json!(state.reason));
        out.extend(state.progress.clone());
        Value::Object(out)
    }

    /// `GenerationControl.set_progress`: replaces the progress every event carries (the
    /// engine reports `section`, `index`, `total`, `completed` and `written`).
    pub fn set_progress(&self, progress: Map<String, Value>) {
        self.lock().progress = progress;
    }

    fn payload(state: &State, name: &str) -> Value {
        let mut out = Map::new();
        out.insert("state".into(), json!(name));
        out.extend(state.progress.clone());
        Value::Object(out)
    }

    /// Holds the run at its next checkpoint. Only a running run can be paused.
    pub fn pause(&self) -> Value {
        let payload = {
            let mut state = self.lock();
            if !state.cancelled && state.run == RunState::Running {
                state.run = RunState::Paused;
                Some(Self::payload(&state, "paused"))
            } else {
                None
            }
        };
        if let Some(payload) = payload {
            self.wake();
            self.notify(&payload);
        }
        self.snapshot()
    }

    /// Lets a paused run continue, or retries the call a held error stopped at.
    pub fn resume(&self) -> Value {
        let payload = {
            let mut state = self.lock();
            if !state.cancelled && matches!(state.run, RunState::Paused | RunState::Error) {
                state.run = RunState::Running;
                state.reason.clear();
                Some(Self::payload(&state, "running"))
            } else {
                None
            }
        };
        if let Some(payload) = payload {
            self.wake();
            self.notify(&payload);
        }
        self.snapshot()
    }

    /// Stops the run: every pending and later checkpoint returns [`Cancelled`]. `notify`
    /// false cancels without the `cancelled` event (the turn already reported its own end).
    pub fn cancel(&self, notify: bool) {
        let (already, payload) = {
            let mut state = self.lock();
            let already = state.cancelled;
            state.cancelled = true;
            state.run = RunState::Cancelled;
            (already, Self::payload(&state, "cancelled"))
        };
        self.wake();
        if notify && !already {
            self.notify(&payload);
        }
    }

    /// Waits until `done` holds of the state, re-checking after every change. The wait is
    /// registered before the check, so a change between the two is never missed.
    async fn wait_until(&self, done: impl Fn(&State) -> bool) {
        loop {
            let changed = self.inner.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            if done(&self.lock()) {
                return;
            }
            changed.await;
        }
    }

    /// Resolves once the reader has stopped the run, wherever the run is: the sidecar ended a
    /// cancelled turn's stream at once, though its worker thread ran on to the next checkpoint.
    pub async fn cancelled(&self) {
        self.wait_until(|s| s.cancelled).await;
    }

    /// Waits while paused; returns [`Cancelled`] once the reader stopped the run.
    pub async fn checkpoint(&self) -> Result<(), Cancelled> {
        self.wait_until(|s| s.run != RunState::Paused || s.cancelled)
            .await;
        if self.is_cancelled() {
            return Err(Cancelled);
        }
        Ok(())
    }

    /// Holds the run after a recoverable failure and waits for the reader to resume it.
    ///
    /// The event carries `reason`, the run's progress, and the `stage` (`model` for a failed
    /// provider call, `write` for a failed section) and, for a model call, the `model`. The
    /// caller's stack frame stays alive, so resuming retries the exact step that failed.
    pub async fn interrupt(
        &self,
        reason: &str,
        stage: &str,
        model: Option<&str>,
    ) -> Result<(), Cancelled> {
        let payload = {
            let mut state = self.lock();
            if state.cancelled {
                return Err(Cancelled);
            }
            state.run = RunState::Error;
            state.reason = if reason.is_empty() {
                "the model call failed".to_string()
            } else {
                reason.to_string()
            };
            let mut out = Map::new();
            out.insert("state".into(), json!("error"));
            out.insert("reason".into(), json!(state.reason));
            out.extend(state.progress.clone());
            out.insert("stage".into(), json!(stage));
            if let Some(model) = model {
                out.insert("model".into(), json!(model));
            }
            Value::Object(out)
        };
        self.wake();
        self.notify(&payload);
        self.wait_until(|s| s.run != RunState::Error || s.cancelled)
            .await;
        if self.is_cancelled() {
            return Err(Cancelled);
        }
        Ok(())
    }
}
